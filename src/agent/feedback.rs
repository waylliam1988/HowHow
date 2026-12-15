use crate::approval::CommandRecord;
use crate::session::{BlockContent, RunId, Session, ToolState};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

fn shell_hint(command: &str) -> Option<&'static str> {
    for part in command.split([';', '\n']).flat_map(|part| part.split("&&")) {
        let part = part.trim();
        if part.split_whitespace().take(2).eq(["ls", "-la"]) {
            return Some("PowerShell 列出含隐藏文件的目录请用 Get-ChildItem -Force。");
        }
        let path = part.trim_start_matches(['\'', '"']);
        if path.as_bytes().get(1) == Some(&b':')
            && path
                .split_once(".exe")
                .is_some_and(|(p, _)| p.contains(' '))
        {
            return Some(
                "PowerShell 执行含空格的程序路径请用调用运算符，例如 & 'C:/Program Files/Python/python.exe' -m pytest。",
            );
        }
    }
    None
}

// Require a complete failure list confirmed by the runner's own summary.
fn failed_tests(output: &str) -> Option<BTreeSet<&str>> {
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
            names.insert(line.strip_prefix("    ")?);
        }
        names
    } else {
        lines
            .filter_map(|line| line.strip_prefix("FAILED "))
            .map(|s| s.split_once(" - ").map_or(s, |(name, _)| name))
            .filter(|name| name.contains("::") && !name.ends_with("..."))
            .collect()
    };
    (count > 0 && names.len() == count).then_some(names)
}

fn failures(record: &CommandRecord) -> Option<BTreeSet<&str>> {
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
    let mut note = format!(
        "与上次同一命令相比，新增失败 {}，不再列为失败 {}，持续失败 {}。",
        now.difference(&last).count(),
        last.difference(&now).count(),
        last.intersection(&now).count()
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
    if let Some(hint) = shell_hint(&current.binding.command) {
        return Some(hint.into());
    }
    let index = commands.iter().rposition(|cmd| cmd.id == current.id)?;
    test_delta(current, &commands[..index])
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
            let output = command.output.tail.replace('\\', "/");
            let test = Path::new(relative).file_name()?.to_str()?;
            let looks_test = test.starts_with("test_")
                || test.contains("_test.")
                || test.contains(".test.")
                || path.starts_with("tests/")
                || path.contains("/tests/");
            (looks_test
                && output.lines().any(|line| {
                    line.split_whitespace()
                        .any(|field| field.split(':').next() == Some(relative))
                }))
            .then_some(
                "本次修改涉及刚刚失败的测试文件。请核对原验收要求，并说明测试条件为何需要修改。",
            )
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
            Some(BTreeSet::from(["tests/test_x.py::a"]))
        );
        assert_eq!(
            failed_tests(
                "failures:\n    x::a\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored\nerror: test failed, to rerun pass --lib"
            ),
            Some(BTreeSet::from(["x::a"]))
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
    fn hints_distinguish_valid_shell_and_numbered_scripts() {
        assert!(shell_hint("ls -la .").is_some());
        assert!(shell_hint("cd src && 'C:/Program Files/python.exe' -m pytest").is_some());
        assert!(shell_hint("& 'C:/Program Files/python.exe' -m pytest").is_none());
        assert_eq!(
            script_group("scripts/debug.py"),
            script_group("scripts/debug3.py")
        );
        assert_ne!(script_group("scripts/debug.py"), script_group("debug3.py"));
        assert_eq!(script_group("migration3.py"), None);
    }
}
