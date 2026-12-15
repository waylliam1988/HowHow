use crate::approval::CommandRecord;
use crate::session::{BlockContent, RunId, Session, ToolState};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

fn shell_hint(command: &str, output: &str) -> Option<&'static str> {
    let shell_error = [
        "ParserError",
        "UnexpectedToken",
        "CommandNotFoundException",
        "is not recognized",
        "意外的标记",
        "无法将",
        "请检查名称的拼写",
        "无法识别",
    ]
    .iter()
    .any(|s| output.contains(s));
    for part in command.split([';', '\n']).flat_map(|part| part.split("&&")) {
        let part = part.trim();
        if part.split_whitespace().take(2).eq(["ls", "-la"]) {
            return Some("PowerShell 列出含隐藏文件的目录请用 Get-ChildItem -Force。");
        }
        if !shell_error {
            continue;
        }
        let path = match part.chars().next() {
            Some(quote @ ('\'' | '"')) => part[1..].split_once(quote).map(|(p, _)| p),
            _ => {
                // An unquoted path is split by PowerShell at its first space.
                let mut tokens = part.split_whitespace();
                let Some(first) = tokens.next() else { continue };
                let Some(next) = tokens.next() else { continue };
                if next.starts_with(['-', '"', '\''])
                    || first.to_ascii_lowercase().ends_with(".ps1")
                    || first.to_ascii_lowercase().ends_with(".exe")
                    || !output.contains(first)
                {
                    continue;
                }
                Some(first)
            }
        };
        if path.is_some_and(|p| {
            p.as_bytes().get(1) == Some(&b':')
                && (!part.starts_with(['\'', '"']) || p.contains(' '))
        }) {
            return Some(
                "PowerShell 执行含空格的程序路径请用调用运算符，例如 & 'C:/Program Files/Python/python.exe' -m pytest。",
            );
        }
    }
    None
}

fn strip_colors(output: &str) -> std::borrow::Cow<'_, str> {
    static COLORS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;:]*m").expect("ANSI colors"));
    COLORS.replace_all(output, "")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestRunner {
    Cargo,
    Pytest,
}

#[derive(Debug, PartialEq, Eq)]
struct FailedTests {
    runner: TestRunner,
    names: BTreeSet<String>,
}

// Require a complete failure list confirmed by the runner's own summary.
fn failed_tests(output: &str) -> Option<FailedTests> {
    let output = strip_colors(output);
    let mut lines = output.lines().rev().filter(|line| !line.trim().is_empty());
    let summary = lines
        .find(|line| !line.starts_with("error: test failed,"))?
        .trim_matches(['=', ' ']);
    let cargo = summary.starts_with("test result: FAILED.");
    if !cargo && !summary.contains(" in ") {
        return None;
    }
    let (before, _) = summary.split_once(" failed")?;
    let count = before
        .split_whitespace()
        .next_back()?
        .parse::<usize>()
        .ok()?;
    let names: BTreeSet<_> = if cargo {
        let mut names = BTreeSet::new();
        loop {
            let line = lines.next()?;
            if line.trim() == "failures:" {
                break;
            }
            names.insert(line.strip_prefix("    ")?.to_owned());
        }
        names
    } else {
        lines
            .filter_map(|line| line.strip_prefix("FAILED "))
            .map(|s| s.split_once(" - ").map_or(s, |(name, _)| name))
            .filter(|name| name.contains("::") && !name.ends_with("..."))
            .map(str::to_owned)
            .collect()
    };
    let runner = if cargo {
        TestRunner::Cargo
    } else {
        TestRunner::Pytest
    };
    (count > 0 && names.len() == count).then_some(FailedTests { runner, names })
}

fn failures(record: &CommandRecord) -> Option<FailedTests> {
    if record.exit_code()? == 0 || record.output.encoding_loss || record.output.truncated {
        return None;
    }
    failed_tests(&record.output.tail)
}

fn test_delta(current: &CommandRecord, history: &[CommandRecord]) -> Option<String> {
    let mut previous = history
        .iter()
        .rev()
        .filter(|old| old.run_id == current.run_id && old.binding == current.binding);
    let now = failures(current)?;
    let last = failures(previous.next()?)?;
    if now.runner != last.runner {
        return None;
    }
    let mut note = format!(
        "与上次同一命令相比，新增失败 {}，不再列为失败 {}，持续失败 {}。",
        now.names.difference(&last.names).count(),
        last.names.difference(&now.names).count(),
        last.names.intersection(&now.names).count()
    );
    if now == last && previous.next().and_then(failures).as_ref() == Some(&now) {
        note.push_str("连续三次失败用例相同，请检查当前假设并定位首个失败原因。");
    }
    Some(note)
}

pub(super) fn command_hint(current: &CommandRecord, commands: &[CommandRecord]) -> Option<String> {
    if current.exit_code()? == 0 {
        return None;
    }
    let index = commands.iter().rposition(|cmd| cmd.id == current.id)?;
    test_delta(current, &commands[..index])
        .or_else(|| shell_hint(&current.binding.command, &current.output.tail).map(str::to_owned))
}

fn normalize_path(text: &str) -> String {
    let text = text.replace('\\', "/");
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

fn mentions_test(output: &str, paths: &[String]) -> bool {
    let output = normalize_path(&strip_colors(output));
    let matches = |field: &str| {
        let path = field.trim_start_matches("./");
        paths.iter().any(|candidate| {
            path.strip_prefix(candidate.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', ',']))
        })
    };
    output
        .split(['"', '\'', '\r', '\n'])
        .any(|chunk| matches(chunk) || chunk.split_whitespace().any(matches))
}

fn script_group(path: &str) -> Option<(&Path, &str, &str)> {
    let file = Path::new(path);
    let ext = file.extension()?.to_str()?;
    let stem = file
        .file_stem()?
        .to_str()?
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .trim_end_matches(['_', '-']);
    (matches!(ext, "py" | "ps1" | "js" | "mjs" | "sh" | "ts") && stem.contains("debug"))
        .then_some((file.parent()?, stem, ext))
}

pub(super) fn edit_hint(session: &Session, run: &RunId, result: &Value) -> Option<&'static str> {
    let path = result["path"].as_str()?;
    match result["status"].as_str()? {
        "created" => {
            let group = script_group(path)?;
            let mut created = session
                .messages
                .iter()
                .rev()
                .take_while(|m| m.run_id == *run)
                .flat_map(|m| m.blocks.iter().rev())
                .filter_map(|block| match &block.content {
                    BlockContent::Tool {
                        name,
                        state: ToolState::Ok,
                        result: Some(value),
                        ..
                    } if name == "write_file" => value["path"].as_str(),
                    _ => None,
                });
            let a = created.next()?;
            let b = created.next()?;
            (a != b
                && a != path
                && b != path
                && [a, b].iter().all(|p| script_group(p) == Some(group)))
            .then_some("本轮连续创建了相似的调试脚本，请用 edit 修改已有脚本，避免继续新建副本。")
        }
        "modified" => {
            let command = session
                .commands
                .iter()
                .rev()
                .find(|cmd| cmd.run_id == *run)?;
            if command.exit_code()? == 0 {
                return None;
            }
            let cwd = command.binding.cwd.strip_prefix(&session.project).ok()?;
            let relative = Path::new(path).strip_prefix(cwd).ok()?.to_str()?;
            let test = Path::new(relative).file_name()?.to_str()?;
            let looks_test = test.starts_with("test_")
                || test.contains("_test.")
                || test.contains(".test.")
                || path.starts_with("tests/")
                || path.contains("/tests/");
            if !looks_test {
                return None;
            }
            let absolute = crate::terminal::console_path(&session.project.join(path));
            let paths = [
                normalize_path(relative),
                normalize_path(&absolute.to_string_lossy()),
            ];
            if let Some(failed) = failures(command)
                && failed.runner == TestRunner::Pytest
            {
                return failed
                    .names
                    .iter()
                    .filter_map(|name| name.split_once("::"))
                    .any(|(file, _)| {
                        let file = normalize_path(file);
                        paths.iter().any(|path| file.trim_start_matches("./") == path)
                    })
                    .then_some(
                        "本次修改涉及刚刚失败的测试文件。请核对原验收要求，并说明测试条件为何需要修改。",
                    );
            }
            mentions_test(&command.output.tail, &paths)
                .then_some("最近一次命令执行失败，本次修改涉及测试文件，请核对原验收要求。")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_summaries_require_complete_names() {
        assert_eq!(
            failed_tests("FAILED tests/test_x.py::a - error\n=== 1 failed, 1 passed in 1.23s ==="),
            Some(FailedTests {
                runner: TestRunner::Pytest,
                names: BTreeSet::from(["tests/test_x.py::a".into()]),
            })
        );
        assert_eq!(
            failed_tests(
                "failures:\n    x::a\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored\nerror: test failed, to rerun pass --lib"
            ),
            Some(FailedTests {
                runner: TestRunner::Cargo,
                names: BTreeSet::from(["x::a".into()]),
            })
        );
        assert_eq!(
            failed_tests("FAILED tests/a.py::test_b\n2 failed in 0.1s"),
            None
        );
        assert_eq!(
            failed_tests("    x::a\ntest result: FAILED. 0 passed; 1 failed; 0 ignored"),
            None
        );
        assert_eq!(failed_tests("1 failed in run"), None);
    }
    #[test]
    fn colors_do_not_change_failure_names_or_counts() {
        assert_eq!(
            failed_tests(
                "\x1b[31mFAILED\x1b[0m tests/test_x.py::\x1b[1ma\x1b[0m - error\n\x1b[31m1 failed\x1b[0m in 0.1s"
            ),
            Some(FailedTests {
                runner: TestRunner::Pytest,
                names: BTreeSet::from(["tests/test_x.py::a".into()]),
            })
        );
        assert_eq!(
            failed_tests(
                "failures:\n    \x1b[31mx::a\x1b[0m\n\ntest result: \x1b[31mFAILED\x1b[0m. 0 passed; 1 failed; 0 ignored"
            ),
            Some(FailedTests {
                runner: TestRunner::Cargo,
                names: BTreeSet::from(["x::a".into()]),
            })
        );
    }

    #[test]
    fn cargo_test_failure_still_reminds_on_panicking_test_file_edit() {
        use crate::approval::{
            CommandBinding, CommandId, CommandMode, CommandOutcome, CommandState, OutputProgress,
        };
        use crate::shell::ShellSpec;
        use serde_json::json;
        use std::path::PathBuf;

        let project = PathBuf::from(r"D:\demo");
        let run_id = RunId::new();
        let mut session = Session::new(project.clone());
        session.commands.push(CommandRecord {
            id: CommandId::new(),
            run_id: run_id.clone(),
            call_id: "call-1".into(),
            output_id: "out-1".into(),
            binding: CommandBinding {
                project,
                session_id: session.id.clone(),
                command: "cargo test".into(),
                cwd: session.project.clone(),
                shell: ShellSpec {
                    executable: PathBuf::from("pwsh.exe"),
                    version: "7".into(),
                },
                mode: CommandMode::Noninteractive,
            },
            state: CommandState::Finished {
                outcome: CommandOutcome::Exited { code: Some(101) },
            },
            decision: None,
            permission_source: None,
            output: OutputProgress {
                tail: "thread 'x::a' panicked at tests/foo_test.rs:12:5:\nassertion failed\n\nfailures:\n    x::a\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored\nerror: test failed, to rerun pass --test foo_test".into(),
                ..OutputProgress::default()
            },
            terminal_id: None,
        });
        assert_eq!(
            edit_hint(
                &session,
                &run_id,
                &json!({"status":"modified","path":"tests/foo_test.rs"})
            ),
            Some("最近一次命令执行失败，本次修改涉及测试文件，请核对原验收要求。")
        );
        assert_eq!(
            edit_hint(
                &session,
                &run_id,
                &json!({"status":"modified","path":"tests/other_test.rs"})
            ),
            None
        );
    }

    #[test]
    fn shell_hint_requires_evidence_of_a_split_path() {
        let valid = r"C:\venv\Scripts\python tests/test_x.py";
        assert!(shell_hint(valid, "ParserError: invalid CSV").is_none());
        assert!(shell_hint(valid, "foo is not recognized").is_none());
        assert!(
            shell_hint(
                "C:/Program Files/python.EXE -m pytest",
                "The term 'C:/Program' is not recognized"
            )
            .is_some()
        );
    }

    #[test]
    fn hints_distinguish_valid_shell_and_numbered_scripts() {
        assert!(shell_hint("ls -la .", "").is_some());
        assert!(
            shell_hint(
                "cd src && 'C:/Program Files/python.EXE' -m pytest",
                "ParserError"
            )
            .is_some()
        );
        assert!(
            shell_hint(
                "C:/Program Files/python.EXE -m pytest",
                "CommandNotFoundException: C:/Program"
            )
            .is_some()
        );
        assert!(shell_hint("\"C:/Program Files/python\" -m pytest", "UnexpectedToken").is_some());
        assert!(shell_hint("& 'C:/Program Files/python.exe' -m pytest", "ParserError").is_none());
        assert!(shell_hint("C:/Program Files/python.EXE -m pytest", "tests failed").is_none());
        assert!(
            shell_hint(
                r#"D:\scripts\run.ps1 --bin "C:\Program Files\tool.exe""#,
                "ParserError"
            )
            .is_none()
        );
        assert_eq!(
            script_group("scripts/debug.py"),
            script_group("scripts/debug3.py")
        );
        assert_ne!(script_group("scripts/debug.py"), script_group("debug3.py"));
        assert_eq!(script_group("migration3.py"), None);
    }
    #[test]
    fn paths_in_tracebacks_and_colored_pytest_output() {
        let paths = [
            normalize_path("tests/test_x.py"),
            normalize_path("D:/my project/tests/test_x.py"),
        ];
        let matches = |text| mentions_test(text, &paths);
        assert!(matches("\x1b[31mFAILED ./tests/test_x.py\x1b[0m::a"));
        assert!(matches(r#"File "D:\my project\tests\test_x.py", line 10"#));
        assert!(matches(r#"can't open "D:/my project/tests/test_x.py""#));
        assert!(matches("don't fail: tests/test_x.py:10"));
        assert_eq!(
            matches(r#"File "d:/MY project/tests/test_x.py", line 10"#),
            cfg!(windows)
        );
        assert!(!matches("FAILED other/tests/test_x.py::a"));
        assert!(!matches("tests/test_x.py.bak"));
    }
}
