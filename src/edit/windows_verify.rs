use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(crate::windows_verify::config(1024))]
    #[test]
    fn edit_preserves_all_unselected_gaps(
        prefix in prop_oneof![Just(""), Just("p"), Just("前🙂")],
        middle in prop_oneof![Just(""), Just("保留"), Just("\r\n🙂\r")],
        suffix in prop_oneof![Just(""), Just("after"), Just("后🙂")],
        eol in prop_oneof![Just("\r"), Just("\r\n"), Just("\n")],
        first in prop_oneof![Just(""), Just("新"), Just("a\n🙂")],
        second in prop_oneof![Just(""), Just("替换"), Just("b\n中")],
        bom in any::<bool>(),
        reverse in any::<bool>(),
    ) {
        let bom = if bom { "\u{feff}" } else { "" };
        let source = format!("{bom}{prefix}LEFT{eol}{middle}RIGHT{eol}{suffix}");
        let left = source.find("LEFT").expect("generated left match");
        let right = source.find("RIGHT").expect("generated right match");
        let mut edits = [
            Replacement { old_string: "LEFT\n".into(), new_string: first.into() },
            Replacement { old_string: "RIGHT\n".into(), new_string: second.into() },
        ];
        if reverse { edits.reverse(); }
        let authorized = [left..left + 4 + eol.len(), right..right + 5 + eol.len()];
        let prepared = prepare(source.as_bytes(), &edits, &authorized).map_err(|error| TestCaseError::fail(error.to_string()))?;
        let expected = format!("{bom}{prefix}{}{middle}{}{suffix}", first.replace('\n', eol), second.replace('\n', eol));
        prop_assert_eq!(prepared.bytes, expected.as_bytes());
        prop_assert_eq!(prepared.replacements.iter().map(|edit| edit.range.clone()).collect::<Vec<_>>(), authorized);
    }

    #[test]
    fn edit_does_not_disambiguate_with_the_read_window(pad in "[a-z]{0,12}", ending in prop_oneof![Just("\r"), Just("\r\n"), Just("\n")]) {
        let text = format!("{pad}目标{ending}目标");
        let first = pad.len();
        let authorized = first..first + "目标".len();
        let result = prepare(text.as_bytes(), &[Replacement { old_string: "目标".into(), new_string: "new".into() }], std::slice::from_ref(&authorized));
        prop_assert_eq!(result.expect_err("both occurrences must count").code, ErrorCode::Ambiguous);
    }

    #[test]
    fn edit_whitespace_fallbacks_keep_source_indentation(
        indent in 1usize..9,
        extra in 1usize..5,
        eol in prop_oneof![Just("\r"), Just("\r\n"), Just("\n")],
        text in prop_oneof![Just("中文"), Just("🙂"), Just("updated")],
    ) {
        let pad = " ".repeat(indent);
        let trailing = " ".repeat(extra);
        let source = format!("unchanged{eol}{pad}VALUE{trailing}{eol}tail");
        let start = "unchanged".len() + eol.len();
        let end = source.len() - "tail".len();
        for (old, new) in [
            (format!("{pad}VALUE\n"), format!("{pad}{text}\n")),
            ("VALUE\n".into(), format!("{text}\n")),
        ] {
            let read = start..end;
            let result = prepare(source.as_bytes(), &[Replacement {old_string: old, new_string: new}], std::slice::from_ref(&read)).map_err(|error| TestCaseError::fail(error.to_string()))?;
            let actual = String::from_utf8(result.bytes).expect("valid UTF-8");
            prop_assert_eq!(actual, format!("unchanged{eol}{pad}{text}{eol}tail"));
        }
    }
}

#[test]
fn bounded_normalized_view_origins() {
    let atoms = ["a", "\r", "\n", "中", "🙂", "\u{feff}"];
    for a in atoms {
        for b in atoms {
            for c in atoms {
                for bom in ["", "\u{feff}"] {
                    let input = format!("{bom}{a}{b}{c}");
                    let normalized =
                        NormalizedView::for_matching(input.as_bytes()).expect("valid UTF-8");
                    let content = input.strip_prefix('\u{feff}').unwrap_or(&input);
                    assert_eq!(
                        normalized.text,
                        content.replace("\r\n", "\n").replace('\r', "\n")
                    );
                    assert_eq!(normalized.raw_offsets.len(), normalized.text.len() + 1);
                    assert_eq!(normalized.raw_offsets.last(), Some(&input.len()));
                    assert_eq!(normalized.raw_offsets[0], input.len() - content.len());
                    assert!(
                        normalized
                            .raw_offsets
                            .windows(2)
                            .all(|pair| pair[0] < pair[1])
                    );
                    for (offset, ch) in normalized.text.char_indices() {
                        let start = normalized.raw_offsets[offset];
                        let end = normalized.raw_offsets[offset + ch.len_utf8()];
                        assert!(input.is_char_boundary(start) && input.is_char_boundary(end));
                        let raw = &input[start..end];
                        assert_eq!(
                            raw.replace("\r\n", "\n").replace('\r', "\n"),
                            ch.to_string()
                        );
                    }
                }
            }
        }
    }
}
