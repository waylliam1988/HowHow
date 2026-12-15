//! Pure, bounded text matching. Coordinates map back to untouched original UTF-8 bytes.
use crate::errors::ErrorCode;

use serde::{Deserialize, Serialize};
use std::ops::Range;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub old_string: String,
    pub new_string: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EditMatchKind {
    Exact,
    LineEndWhitespace,
    UniformSpaceIndent { delta: i32 },
}

#[derive(Clone, Debug, Serialize)]
pub struct AppliedMatch {
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_line: usize,
    pub end_line: usize,
    #[serde(flatten)]
    pub kind: EditMatchKind,
}

#[derive(Debug)]
pub struct PreparedEdit {
    pub bytes: Vec<u8>,
    pub matches: Vec<AppliedMatch>,
    pub replacements: Vec<AppliedReplacement>,
}

#[derive(Debug)]
pub struct AppliedReplacement {
    pub range: Range<usize>,
    pub inserted_bytes: usize,
}

#[derive(Debug, Serialize)]
pub struct EditError {
    pub code: ErrorCode,
    pub message: String,
    pub candidate_offsets: Vec<usize>,
    pub replacement_index: Option<usize>,
    #[serde(skip)]
    pub(crate) matched_span: Option<Range<usize>>,
}

impl std::fmt::Display for EditError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for EditError {}

fn error(code: ErrorCode, message: &str) -> EditError {
    EditError {
        code,
        message: message.into(),
        candidate_offsets: Vec::new(),
        replacement_index: None,
        matched_span: None,
    }
}

struct NormalizedView {
    text: String,
    raw_offsets: Vec<usize>,
}

impl NormalizedView {
    fn for_matching(raw: &[u8]) -> Result<Self, EditError> {
        let prefix = if raw.starts_with(b"\xef\xbb\xbf") {
            3
        } else {
            0
        };
        let mut view = Self::new(&raw[prefix..])?;
        for offset in &mut view.raw_offsets {
            *offset += prefix;
        }
        Ok(view)
    }

    fn new(raw: &[u8]) -> Result<Self, EditError> {
        std::str::from_utf8(raw)
            .map_err(|_| error(ErrorCode::UnsupportedEncoding, "只编辑有效 UTF-8 文件"))?;
        let mut text = Vec::with_capacity(raw.len());
        let mut raw_offsets = Vec::with_capacity(raw.len() + 1);
        let mut offset = 0;
        while offset < raw.len() {
            raw_offsets.push(offset);
            if raw[offset] == b'\r' {
                text.push(b'\n');
                offset += if raw.get(offset + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
            } else {
                text.push(raw[offset]);
                offset += 1;
            }
        }
        raw_offsets.push(raw.len());
        let text = String::from_utf8(text)
            .map_err(|_| error(ErrorCode::UnsupportedEncoding, "UTF-8 视图无效"))?;
        Ok(Self { text, raw_offsets })
    }
}

struct MatchSpan {
    start: usize,
    end: usize,
    kind: EditMatchKind,
}

struct Line<'a> {
    start: usize,
    end: usize,
    body: &'a str,
    newline: bool,
}

fn lines(text: &str) -> Vec<Line<'_>> {
    let mut offset = 0;
    text.split_inclusive('\n')
        .map(|line| {
            let start = offset;
            offset += line.len();
            Line {
                start,
                end: offset,
                body: line.strip_suffix('\n').unwrap_or(line),
                newline: line.ends_with('\n'),
            }
        })
        .collect()
}

fn unique(candidates: Vec<(usize, usize)>) -> Result<Option<(usize, usize)>, EditError> {
    match candidates.len() {
        0 => Ok(None),
        1 => Ok(candidates.into_iter().next()),
        _ => Err(EditError {
            code: ErrorCode::Ambiguous,
            message: "当前完整文件中存在多个候选；请重新读取更明确的完整片段。".into(),
            candidate_offsets: candidates
                .into_iter()
                .take(8)
                .map(|(start, _)| start)
                .collect(),
            replacement_index: None,
            matched_span: None,
        }),
    }
}

fn whitespace_candidates(source: &str, old: &str, trim_start: bool) -> Vec<(usize, usize)> {
    let haystack = lines(source);
    let needle = lines(old);
    if needle.is_empty() || needle.len() > haystack.len() {
        return Vec::new();
    }
    let trim = |line: &str| -> String {
        if trim_start {
            line.trim_matches([' ', '\t']).to_owned()
        } else {
            line.trim_end_matches([' ', '\t']).to_owned()
        }
    };
    haystack
        .windows(needle.len())
        .filter(|window| {
            window.iter().zip(&needle).all(|(actual, wanted)| {
                actual.newline == wanted.newline && trim(actual.body) == trim(wanted.body)
            })
        })
        .map(|window| (window[0].start, window[window.len() - 1].end))
        .collect()
}

fn space_indent(line: &str) -> Result<usize, EditError> {
    let leading = line.len() - line.trim_start_matches([' ', '\t']).len();
    if line[..leading].contains('\t') {
        return Err(error(
            ErrorCode::UnsupportedIndent,
            "行首 Tab 或混合缩进不能进行空格偏移兜底；请按当前原文精确编辑。",
        ));
    }
    Ok(leading)
}

fn uniform_delta(actual: &str, old: &str) -> Result<i32, EditError> {
    let mut delta = None;
    for (actual, old) in lines(actual).iter().zip(lines(old)) {
        if old.body.trim_matches([' ', '\t']).is_empty() {
            continue;
        }
        let current = space_indent(actual.body)? as i32 - space_indent(old.body)? as i32;
        if delta.is_some_and(|delta| delta != current) {
            return Err(error(
                ErrorCode::UnsupportedIndent,
                "各非空行的空格缩进偏移不一致；请重新读取原文。",
            ));
        }
        delta = Some(current);
    }
    delta.ok_or_else(|| error(ErrorCode::InvalidOldText, "old_string 不能全为空白"))
}

fn find_unique_match(source: &str, old: &str) -> Result<MatchSpan, EditError> {
    if old.is_empty() || old.chars().all(char::is_whitespace) {
        return Err(error(
            ErrorCode::InvalidOldText,
            "old_string 不能为空或全为空白",
        ));
    }
    let mut candidates = Vec::new();
    let mut offset = 0;
    while let Some(found) = source[offset..].find(old) {
        let start = offset + found;
        candidates.push((start, start + old.len()));
        offset = start + source[start..].chars().next().map_or(1, char::len_utf8);
    }
    if let Some((start, end)) = unique(candidates)? {
        return Ok(MatchSpan {
            start,
            end,
            kind: EditMatchKind::Exact,
        });
    }
    if let Some((start, end)) = unique(whitespace_candidates(source, old, false))? {
        return Ok(MatchSpan {
            start,
            end,
            kind: EditMatchKind::LineEndWhitespace,
        });
    }
    if let Some((start, end)) = unique(whitespace_candidates(source, old, true))? {
        let delta = uniform_delta(&source[start..end], old)?;
        return Ok(MatchSpan {
            start,
            end,
            kind: EditMatchKind::UniformSpaceIndent { delta },
        });
    }
    Err(error(
        ErrorCode::NotFound,
        "old_string 未命中；未猜测标点、Unicode、行内空白或换行。请重新读取。",
    ))
}

fn align_indent(new: &str, delta: i32) -> Result<String, EditError> {
    let mut result = String::new();
    for line in new.split_inclusive('\n') {
        if line.trim_matches([' ', '\t', '\n']).is_empty() {
            result.push_str(line);
            continue;
        }
        let indent = space_indent(line)?;
        let shifted = indent as i32 + delta;
        if shifted < 0 {
            return Err(error(
                ErrorCode::UnsupportedIndent,
                "new_string 的空格不足以应用负缩进偏移",
            ));
        }
        result.push_str(&" ".repeat(shifted as usize));
        result.push_str(&line[indent..]);
    }
    Ok(result)
}

fn endings(raw: &[u8]) -> Vec<&[u8]> {
    let mut result = Vec::new();
    let mut offset = 0;
    while offset < raw.len() {
        if raw[offset] == b'\r' {
            let length = if raw.get(offset + 1) == Some(&b'\n') {
                2
            } else {
                1
            };
            result.push(&raw[offset..offset + length]);
            offset += length;
        } else if raw[offset] == b'\n' {
            result.push(&raw[offset..offset + 1]);
            offset += 1;
        } else {
            offset += 1;
        }
    }
    result
}

fn encode_replacement(new: &str, region: &[u8], source: &[u8]) -> Vec<u8> {
    let existing = endings(region);
    let all = endings(source);
    let fallback = existing
        .first()
        .or_else(|| all.first())
        .copied()
        .unwrap_or(b"\n");
    let mut result = Vec::new();
    for (index, line) in new.split_inclusive('\n').enumerate() {
        result.extend_from_slice(line.trim_end_matches('\n').as_bytes());
        if line.ends_with('\n') {
            result.extend_from_slice(existing.get(index).copied().unwrap_or(fallback));
        }
    }
    result
}

pub fn preserve_bom(source: &[u8], mut after: Vec<u8>) -> Vec<u8> {
    if source.starts_with(b"\xef\xbb\xbf") && !after.starts_with(b"\xef\xbb\xbf") {
        let mut with_bom = b"\xef\xbb\xbf".to_vec();
        with_bom.append(&mut after);
        return with_bom;
    }
    after
}

pub fn replace_content(source: &[u8], content: &str) -> Result<Vec<u8>, EditError> {
    let normalized = NormalizedView::new(content.as_bytes())?;
    Ok(preserve_bom(
        source,
        encode_replacement(&normalized.text, source, source),
    ))
}

pub fn prepare(
    source: &[u8],
    replacements: &[Replacement],
    authorized: &[Range<usize>],
) -> Result<PreparedEdit, EditError> {
    if replacements.is_empty() || replacements.len() > 100 {
        return Err(error(
            ErrorCode::InvalidReplacements,
            "replacements 数量必须为 1..100",
        ));
    }
    let view = NormalizedView::for_matching(source)?;
    let mut planned = Vec::new();
    let mut matches = Vec::new();
    for (index, replacement) in replacements.iter().enumerate() {
        let old = NormalizedView::for_matching(replacement.old_string.as_bytes())?;
        let new = NormalizedView::new(replacement.new_string.as_bytes())?;
        let identical = || {
            let mut problem = error(
                ErrorCode::IdenticalReplacement,
                "old_string 与 new_string 规范化后完全相同。请提供有差异的替换或移除此项，整次编辑未写入。",
            );
            problem.replacement_index = Some(index);
            problem
        };
        if old.text == new.text || replacement.old_string == replacement.new_string {
            return Err(identical());
        }
        let span = find_unique_match(&view.text, &old.text).map_err(|mut error| {
            error.replacement_index = Some(index);
            for offset in &mut error.candidate_offsets {
                *offset = view.raw_offsets[*offset];
            }
            error
        })?;
        let start = view.raw_offsets[span.start];
        let end = view.raw_offsets[span.end];
        if !authorized
            .iter()
            .any(|range| start >= range.start && end <= range.end)
        {
            return Err(EditError {
                code: ErrorCode::OutOfReadRange,
                message: "唯一命中超出已读范围，请读取目标位置后再修改。".into(),
                candidate_offsets: Vec::new(),
                replacement_index: Some(index),
                matched_span: Some(start..end),
            });
        }
        let mut new = new.text;
        if start == 3 && source.starts_with(b"\xef\xbb\xbf") && new.starts_with('\u{feff}') {
            new.remove(0);
            if old.text == new {
                return Err(identical());
            }
        }
        let new = match span.kind {
            EditMatchKind::UniformSpaceIndent { delta } => align_indent(&new, delta)?,
            _ => new,
        };
        planned.push((
            start,
            end,
            encode_replacement(&new, &source[start..end], source),
        ));
        matches.push(AppliedMatch {
            start_byte: start,
            end_byte: end,
            start_line: view.text[..span.start]
                .bytes()
                .filter(|byte| *byte == b'\n')
                .count()
                + 1,
            end_line: view.text[..span.end]
                .strip_suffix('\n')
                .unwrap_or(&view.text[..span.end])
                .bytes()
                .filter(|byte| *byte == b'\n')
                .count()
                + 1,
            kind: span.kind,
        });
    }
    planned.sort_by_key(|(start, _, _)| *start);
    if planned.windows(2).any(|pair| pair[1].0 < pair[0].1) {
        return Err(error(
            ErrorCode::OverlappingEdits,
            "替换范围重叠，整次编辑未写入。",
        ));
    }
    let mut after = source.to_vec();
    let replacements = planned
        .iter()
        .map(|(start, end, bytes)| AppliedReplacement {
            range: *start..*end,
            inserted_bytes: bytes.len(),
        })
        .collect();
    for (start, end, replacement) in planned.into_iter().rev() {
        after.splice(start..end, replacement);
    }
    Ok(PreparedEdit {
        bytes: preserve_bom(source, after),
        matches,
        replacements,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replacement(old: &str, new: &str) -> Replacement {
        Replacement {
            old_string: old.into(),
            new_string: new.into(),
        }
    }

    #[test]
    fn identical_replacement_reports_index_and_newline_normalization() {
        let source = b"a\nb\n";
        let err = prepare(
            source,
            &[replacement("a", "x"), replacement("b\n", "b\r\n")],
            std::slice::from_ref(&(0..source.len())),
        )
        .expect_err("identical normalized replacement");
        assert_eq!(err.code, ErrorCode::IdenticalReplacement);
        assert_eq!(err.replacement_index, Some(1));
        for old in ["a", "missing"] {
            let err =
                prepare(source, &[replacement(old, old)], &[]).expect_err("no-op before matching");
            assert_eq!(err.code, ErrorCode::IdenticalReplacement);
        }
    }

    #[test]
    fn exact_is_first_and_overlapping_candidates_are_ambiguous() {
        let source = b"one\ntwo  \n";
        let edit = prepare(
            source,
            &[replacement("one", "ONE")],
            std::slice::from_ref(&(0..source.len())),
        )
        .expect("exact");
        assert_eq!(edit.bytes, b"ONE\ntwo  \n");
        assert_eq!(edit.matches[0].kind, EditMatchKind::Exact);
        let error = prepare(
            b"aaaa",
            &[replacement("aa", "b")],
            std::slice::from_ref(&(0..4)),
        )
        .expect_err("overlapping matches");
        assert_eq!(error.code, ErrorCode::Ambiguous);
    }

    #[test]
    fn trailing_whitespace_and_uniform_indent_have_distinct_kinds() {
        let source = b"\talpha  \n\tbeta\t\n";
        let edit = prepare(
            source,
            &[replacement("\talpha\n\tbeta\n", "\tALPHA\n\tBETA\n")],
            std::slice::from_ref(&(0..source.len())),
        )
        .expect("tail");
        assert_eq!(edit.matches[0].kind, EditMatchKind::LineEndWhitespace);
        let source = b"    alpha\n        beta\n";
        let edit = prepare(
            source,
            &[replacement(
                "  alpha\n      beta\n",
                "  ALPHA\n      BETA\n  gamma\n",
            )],
            std::slice::from_ref(&(0..source.len())),
        )
        .expect("uniform indent");
        assert_eq!(
            edit.matches[0].kind,
            EditMatchKind::UniformSpaceIndent { delta: 2 }
        );
        assert_eq!(edit.bytes, b"    ALPHA\n        BETA\n    gamma\n");
    }

    #[test]
    fn fallback_counts_global_candidates_before_range_or_indent_validation() {
        let source = b"    alpha\n        beta\n\talpha\n\tbeta\n";
        let error = prepare(
            source,
            &[replacement("  alpha\n      beta\n", "changed\n")],
            std::slice::from_ref(&(0..24)),
        )
        .expect_err("must not disambiguate by indentation");
        assert_eq!(error.code, ErrorCode::Ambiguous);
        let source = b"    alpha\n       beta\n";
        assert_eq!(
            prepare(
                source,
                &[replacement("  alpha\n      beta\n", "x\n")],
                std::slice::from_ref(&(0..source.len()))
            )
            .expect_err("inconsistent")
            .code,
            ErrorCode::UnsupportedIndent
        );
        let source = b"\talpha\n\t\tbeta\n";
        assert_eq!(
            prepare(
                source,
                &[replacement("alpha\n  beta\n", "x\n")],
                std::slice::from_ref(&(0..source.len()))
            )
            .expect_err("tabs")
            .code,
            ErrorCode::UnsupportedIndent
        );
    }

    #[test]
    fn newline_blank_line_and_negative_indent_constraints_are_not_guessed() {
        let source = b"    alpha\n\n        beta\n";
        assert!(
            prepare(
                source,
                &[replacement("  alpha\n      beta\n", "x\n")],
                std::slice::from_ref(&(0..source.len()))
            )
            .is_err()
        );
        let source = b" alpha\n   beta\n";
        assert_eq!(
            prepare(
                source,
                &[replacement("   alpha\n     beta\n", "x\n")],
                std::slice::from_ref(&(0..source.len()))
            )
            .expect_err("negative new indent")
            .code,
            ErrorCode::UnsupportedIndent
        );
        assert!(
            prepare(
                b"alpha \n",
                &[replacement(" alpha", "x")],
                std::slice::from_ref(&(0..7))
            )
            .is_err()
        );
        assert!(
            prepare(
                b"x\n",
                &[replacement(" \n", "x")],
                std::slice::from_ref(&(0..2))
            )
            .is_err()
        );
    }

    #[test]
    fn replacements_share_original_coordinates_and_reject_overlap_or_unread_spans() {
        let source = b"first second third";
        let edit = prepare(
            source,
            &[
                replacement("first", "second"),
                replacement("second", "done"),
            ],
            std::slice::from_ref(&(0..source.len())),
        )
        .expect("same base");
        assert_eq!(edit.bytes, b"second done third");
        assert_eq!(
            prepare(
                source,
                &[replacement("first second", "x"), replacement("second", "y")],
                std::slice::from_ref(&(0..source.len()))
            )
            .expect_err("overlap")
            .code,
            ErrorCode::OverlappingEdits
        );
        assert_eq!(
            prepare(
                source,
                &[replacement("third", "x")],
                std::slice::from_ref(&(0..5))
            )
            .expect_err("unread")
            .code,
            ErrorCode::OutOfReadRange
        );
    }

    #[test]
    fn chinese_bom_crlf_and_untouched_mixed_endings_remain_exact_bytes() {
        let source = "\u{feff}标题\r\n    alpha  \r\n        beta\r\n末行\n".as_bytes();
        let edit = prepare(
            source,
            &[replacement(
                "  alpha\n      beta\n",
                "  ALPHA\n      BETA\n  新行\n",
            )],
            std::slice::from_ref(&(0..source.len())),
        )
        .expect("raw bytes");
        assert_eq!(
            edit.bytes,
            "\u{feff}标题\r\n    ALPHA\r\n        BETA\r\n    新行\r\n末行\n".as_bytes()
        );
        let edit = prepare(
            b"a\r\nb",
            &[replacement("b", "B")],
            std::slice::from_ref(&(0..4)),
        )
        .expect("no extra ending");
        assert_eq!(edit.bytes, b"a\r\nB");
    }

    #[test]
    fn first_line_bom_is_preserved_for_whitespace_fallback_and_full_content() {
        let source = "\u{feff}    alpha  \r\n        beta\r\n".as_bytes();
        for old in ["  alpha\n      beta\n", "\u{feff}  alpha\n      beta\n"] {
            let edit = prepare(
                source,
                &[replacement(old, "  ALPHA\n      BETA\n")],
                std::slice::from_ref(&(0..source.len())),
            )
            .expect("BOM is encoding metadata, not first-line indentation");
            assert_eq!(
                edit.bytes,
                "\u{feff}    ALPHA\r\n        BETA\r\n".as_bytes()
            );
            assert_eq!(edit.matches[0].start_byte, 3);
            assert_eq!(
                edit.matches[0].kind,
                EditMatchKind::UniformSpaceIndent { delta: 2 }
            );
        }
        assert_eq!(
            replace_content(source, "replaced\n").expect("full"),
            "\u{feff}replaced\r\n".as_bytes()
        );
    }
}
