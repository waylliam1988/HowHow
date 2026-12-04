use super::*;
use proptest::{prelude::*, strategy::ValueTree, test_runner::TestRunner};

#[test]
fn windows_verify_generated_rust_patches_merge_in_node() -> anyhow::Result<()> {
    let mut generator = TestRunner::new(crate::windows_verify::config(128));
    let operations =
        prop::collection::vec((0u8..4, any::<u8>(), any::<u8>(), any::<bool>()), 2..16);
    let mut cases = Vec::new();
    for case in 0..128 {
        let mut initial = Session::new("project".into());
        let run = RunId::new();
        initial.messages.push(Message::user(
            MessageId::new(),
            run.clone(),
            "frozen prefix".into(),
            false,
        ));
        let offset = case % 2;
        let query = if offset == 0 {
            HistoryQuery::default()
        } else {
            HistoryQuery::from_offset(1)
        };
        let mut expected = history_view(&initial, &query);
        let mut steps = Vec::new();
        for (action, index, value, command_deltas) in operations
            .new_tree(&mut generator)
            .expect("generate operations")
            .current()
        {
            let mut updated = initial.clone();
            let msg = |n| {
                Message::user(
                    MessageId::new(),
                    run.clone(),
                    format!("Message 中文 {n}"),
                    false,
                )
            };
            let visible = updated.messages.len() - 1;
            let at = 1 + usize::from(index) % visible.max(1);
            match action {
                0 => updated.messages.push(msg(value)),
                1 if visible > 0 => {
                    updated.messages[at].blocks_mut()[0].content = BlockContent::Text {
                        text: format!("Changed {value}"),
                    };
                }
                2 if visible > 0 => {
                    updated.messages.remove(at);
                }
                3 => updated.messages.truncate(at),
                _ => {}
            }
            let cmd_count = updated.commands.len();
            let cmd_at = usize::from(value) % cmd_count.max(1);
            match index % 4 {
                0 => updated.commands.push(command(
                    &updated,
                    &run,
                    CommandState::Running {
                        pid: u32::from(value),
                    },
                )),
                1 if cmd_count > 0 => {
                    updated.commands[cmd_at].output.tail = format!("line {value}");
                }
                2 if cmd_count > 0 => {
                    updated.commands.remove(cmd_at);
                }
                3 => updated.commands.truncate(cmd_at),
                _ => {}
            }
            if value % 7 == 0 {
                updated.title = format!("Title {value}");
            }
            let patch = session_patch(&initial, &updated, offset, command_deltas);
            let target = history_view(&updated, &query);
            steps.push(json!([patch, target]));
            initial = updated;
        }
        cases.push(json!([std::mem::take(&mut expected), steps]));
    }

    let mut child = Command::new("node")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "--input-type=module",
            "-e",
            r#"
            import assert from 'node:assert/strict';
            import {readFileSync} from 'node:fs';
            import {mergeSessionPatch} from './ui/session-stream.js';
            const cases = JSON.parse(readFileSync(0, 'utf8'));
            for (const [index, [initial, steps]] of cases.entries()) {
                let actual = initial;
                for (const [step, [patch, expected]] of steps.entries()) {
                    actual = mergeSessionPatch(actual, patch);
                    assert.deepEqual(actual, expected, 'case ' + index + ', step ' + step);
                }
            }
        "#,
        ])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let written = child
        .stdin
        .take()
        .expect("stdin")
        .write_all(&serde_json::to_vec(&cases)?);
    let result = child.wait_with_output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    written?;
    Ok(())
}
