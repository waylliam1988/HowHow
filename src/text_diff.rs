use imara_diff::{
    Algorithm, Diff, InternedInput, Interner, Token, UnifiedDiffConfig, UnifiedDiffPrinter,
};
use std::fmt::{self, Write};

pub struct Patch {
    pub added: usize,
    pub removed: usize,
    pub text: String,
}

pub fn compare(path: &str, before: Option<&str>, after: Option<&str>) -> Patch {
    let input = InternedInput::new(before.unwrap_or_default(), after.unwrap_or_default());
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    let added = diff.count_additions() as usize;
    let removed = diff.count_removals() as usize;
    let mut text = String::new();

    if before != after {
        let old = git_path('a', path);
        let new = git_path('b', path);
        if before.is_none() {
            text = format!("diff --git {old} {new}\nnew file mode 100644\n");
        } else if after.is_none() {
            text = format!("diff --git {old} {new}\ndeleted file mode 100644\n");
        }
        if added + removed > 0 {
            let old = if before.is_some() {
                old.as_str()
            } else {
                "/dev/null"
            };
            let new = if after.is_some() {
                new.as_str()
            } else {
                "/dev/null"
            };
            text.push_str(&format!("--- {old}\n+++ {new}\n"));
            text.push_str(
                &diff
                    .unified_diff(
                        &GitLines(&input.interner),
                        UnifiedDiffConfig::default(),
                        &input,
                    )
                    .to_string(),
            );
        }
    }
    Patch {
        added,
        removed,
        text,
    }
}

fn git_path(prefix: char, path: &str) -> String {
    if path
        .bytes()
        .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'\\' | b'"'))
    {
        return format!("{prefix}/{path}");
    }
    let mut label = format!("\"{prefix}/");
    for byte in path.bytes() {
        match byte {
            b'\\' => label.push_str("\\\\"),
            b'"' => label.push_str("\\\""),
            b' '..=b'~' => label.push(char::from(byte)),
            _ => {
                let _ = write!(label, "\\{byte:03o}");
            }
        }
    }
    label.push('"');
    label
}

struct GitLines<'a>(&'a Interner<&'a str>);

impl GitLines<'_> {
    fn line(&self, mut output: impl Write, prefix: char, token: Token) -> fmt::Result {
        let text = self.0[token];
        write!(output, "{prefix}{text}")?;
        if !text.ends_with('\n') {
            output.write_str("\n\\ No newline at end of file\n")?;
        }
        Ok(())
    }
}

impl UnifiedDiffPrinter for GitLines<'_> {
    fn display_header(
        &self,
        mut output: impl Write,
        old: u32,
        new: u32,
        old_len: u32,
        new_len: u32,
    ) -> fmt::Result {
        let old = old + u32::from(old_len > 0);
        let new = new + u32::from(new_len > 0);
        writeln!(output, "@@ -{old},{old_len} +{new},{new_len} @@")
    }

    fn display_context_token(&self, output: impl Write, token: Token) -> fmt::Result {
        self.line(output, ' ', token)
    }

    fn display_hunk(
        &self,
        mut output: impl Write,
        removed: &[Token],
        added: &[Token],
    ) -> fmt::Result {
        for (&token, prefix) in removed
            .iter()
            .map(|token| (token, '-'))
            .chain(added.iter().map(|token| (token, '+')))
        {
            self.line(&mut output, prefix, token)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_can_apply_added_deleted_and_edited_utf8_files() -> anyhow::Result<()> {
        let path = "中文 file.txt";
        for (before, after) in [
            (None, Some("first\nlast")),
            (Some("first\nlast"), None),
            (None, Some("")),
            (Some(""), None),
            (Some("abc\r\ndef\r\nlast"), Some("abc\r\nDEF\r\nlast\n")),
            (
                Some("fn a() {\n    a();\n}\nfn b() {\n    b();\n}\n"),
                Some("fn b() {\n    b();\n}\nfn a() {\n    a();\n}\n"),
            ),
        ] {
            let temp = tempfile::tempdir()?;
            let path = temp.path().join(path);
            if let Some(before) = before {
                std::fs::write(&path, before)?;
            }
            let patch = compare("中文 file.txt", before, after);
            let patch_path = temp.path().join("changes.patch");
            std::fs::write(&patch_path, &patch.text)?;
            for check in [true, false] {
                let mut git = std::process::Command::new("git");
                git.current_dir(temp.path()).args([
                    "-c",
                    "core.autocrlf=false",
                    "apply",
                    "--whitespace=nowarn",
                ]);
                if check {
                    git.arg("--check");
                }
                let output = git.arg(&patch_path).output()?;
                assert!(
                    output.status.success(),
                    "{}\n{}",
                    patch.text,
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            match after {
                None => assert!(!path.exists()),
                Some(text) => assert_eq!(std::fs::read(&path)?, text.as_bytes()),
            }
        }
        let patch = compare("plain.txt", None, Some("last"));
        assert!(patch.text.contains("@@ -0,0 +1,1 @@"));
        assert!(patch.text.contains("\\ No newline at end of file"));
        assert_eq!((patch.added, patch.removed), (1, 0));
        assert_eq!(git_path('a', "x\"\t.txt"), "\"a/x\\\"\\011.txt\"");
        Ok(())
    }
}
