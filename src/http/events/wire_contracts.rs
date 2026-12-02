use super::{HistoryQuery, history_view, session_patch, session_view};
use crate::{
    approval::{
        CommandBinding, CommandId, CommandOutcome, CommandRecord, CommandState, OutputProgress,
    },
    http::navigation::parse_navigation_sample,
    navigation::SessionAction,
    provider::Connection,
    session::{
        Block, BlockContent, BlockId, Message, MessageId, Role, Run, RunId, RunOutcome, RunState,
        Session, ToolState,
    },
    shell::ShellSpec,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::Write,
    process::{Command, Stdio},
};

// Keep the exhaustive patterns beside their fixtures and check that each fixture fits its pattern.
macro_rules! variants {
    ($kind:ty; $($pattern:pat => $sample:expr),+ $(,)?) => {{
        let _: fn(&$kind) = |value| match value {
            $($pattern)|+ => (),
        };
        [$({
            let sample: $kind = $sample;
            assert!(matches!(&sample, $pattern));
            sample
        }),+]
    }};
}

fn run_states() -> impl Iterator<Item = RunState> {
    use RunOutcome::*;
    use RunState::*;
    variants![RunState;
        Preparing { .. } => Preparing { step: 1 },
        Compacting { .. } => Compacting { step: 1 },
        Requesting { .. } => Requesting { step: 2 },
        ExecutingTools { .. } => ExecutingTools { call_id: "call-1".into() },
        Stopping => Stopping,
        Finished { outcome: Completed } => Finished { outcome: Completed },
        Finished { outcome: Failed } => Finished { outcome: Failed },
        Finished { outcome: Cancelled } => Finished { outcome: Cancelled },
        Finished { outcome: Interrupted } => Finished { outcome: Interrupted },
    ]
    .into_iter()
}

fn response_blocks() -> Vec<Block> {
    use BlockContent::*;
    variants![BlockContent;
        Text { .. } => Text { text: "Partial response".into() },
        Reasoning { .. } => Reasoning { text: "Working through the task".into() },
        Tool { .. } => Tool {
            call_id: "call-1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"notes.md"}"#.into(),
            state: ToolState::Ok,
            result: Some(json!({"content": "Notes"})),
            metadata: None,
            output_id: Some("output-1".into()),
            timing: Some(crate::session::ToolTiming { started_ms: 100, elapsed_ms: Some(20) }),
        },
    ]
    .into_iter()
    .map(|content| Block {
        id: BlockId::new(),
        content,
    })
    .collect()
}

fn command_outcomes() -> impl Iterator<Item = CommandOutcome> {
    use CommandOutcome::*;
    variants![CommandOutcome;
        Exited { code: Some(_) } => Exited { code: Some(-1) },
        Exited { code: None } => Exited { code: None },
        Denied => Denied,
        SpawnFailed { .. } => SpawnFailed { message: "Could not start".into() },
        Failed { .. } => Failed { message: "Command failed".into() },
        TimedOut => TimedOut,
        Cancelled => Cancelled,
        Interrupted => Interrupted,
    ]
    .into_iter()
}

fn command(owner: &Session, run_id: &RunId, state: CommandState) -> CommandRecord {
    let id = CommandId::new();
    CommandRecord {
        run_id: run_id.clone(),
        call_id: id.0.clone(),
        output_id: id.0.clone(),
        id,
        binding: CommandBinding {
            project: owner.project.clone(),
            session_id: owner.id.clone(),
            command: "Write-Output test".into(),
            cwd: owner.project.clone(),
            shell: ShellSpec {
                executable: "pwsh.exe".into(),
                version: "7".into(),
            },
            mode: Default::default(),
        },
        timeout_seconds: 30,
        state,
        decision: None,
        permission_source: None,
        output: OutputProgress::default(),
        terminal_id: None,
    }
}

fn session_samples() -> Value {
    let mut before = Session::new("project".into());
    before.runs = run_states()
        .chain([RunState::Requesting { step: 2 }])
        .map(|state| Run {
            id: RunId::new(),
            state,
            connection: Connection::default(),
            vision_enabled: false,
            error: None,
            provider_failure: None,
            budget: None,
            files: Vec::new(),
            undo: None,
            finished_ms: None,
            final_message_id: None,
        })
        .collect();
    let run_id = before.runs.last().expect("streamed run").id.clone();
    let earlier_run = before.runs[0].id.clone();

    before.messages = vec![
        Message::user(
            MessageId::new(),
            earlier_run,
            "Earlier prompt".into(),
            false,
        ),
        Message::user(
            MessageId::new(),
            run_id.clone(),
            "Current prompt".into(),
            false,
        ),
        Message {
            id: MessageId::new(),
            run_id: run_id.clone(),
            role: Role::Assistant,
            blocks: response_blocks().into(),
            delivery: None,
            step: 2,
            finish_reason: None,
            created_ms: Some(100),
            usage: None,
        },
    ];
    before.commands = command_outcomes()
        .map(|outcome| command(&before, &run_id, CommandState::Finished { outcome }))
        .collect();
    before
        .commands
        .push(command(&before, &run_id, CommandState::Running { pid: 7 }));

    let mut after = before.clone();
    after.messages[2].blocks_mut()[0].content = BlockContent::Text {
        text: "Longer response".into(),
    };
    after.messages.push(Message::user(
        MessageId::new(),
        run_id.clone(),
        "Follow-up".into(),
        true,
    ));
    let running = after.commands.last_mut().expect("running command");
    running.output.tail = "new output".into();
    after
        .commands
        .push(command(&after, &run_id, CommandState::AwaitingApproval));

    let query = HistoryQuery::from_offset(1);
    json!({
        "snapshot": session_view(&before),
        "history": history_view(&before, &query),
        "updatedHistory": history_view(&after, &query),
        "indexed": [
            session_patch(&before, &after, 1, true),
            session_patch(&after, &before, 1, true),
        ],
        "legacy": [
            session_patch(&before, &after, 1, false),
            session_patch(&after, &before, 1, false),
        ],
    })
}

#[derive(Deserialize)]
struct Requests {
    session: BTreeMap<String, String>,
    navigation: BTreeMap<String, String>,
}

#[test]
fn rust_and_js_agree_on_session_wire_contracts() {
    let mut node = Command::new("node")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .arg("tests/frontend/wire-contracts.mjs")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js on PATH is required for wire contract tests");
    let samples = serde_json::to_vec(&session_samples()).expect("serialize Rust wire samples");
    let written = node.stdin.take().expect("Node stdin").write_all(&samples);
    let output = node.wait_with_output().expect("wait for Node");
    assert!(
        output.status.success(),
        "JavaScript wire contract checks failed:\n{}",
        String::from_utf8_lossy(&output.stderr),
    );
    written.expect("send Rust wire samples to Node");

    let requests: Requests =
        serde_json::from_slice(&output.stdout).expect("read JS request samples");
    check_requests("SessionAction", requests.session, |body| {
        serde_json::from_str::<SessionAction>(body).map(drop)
    });
    check_requests(
        "NavigationAction",
        requests.navigation,
        parse_navigation_sample,
    );
}

fn check_requests(
    name: &str,
    samples: BTreeMap<String, String>,
    parse: impl Fn(&str) -> serde_json::Result<()>,
) {
    assert!(!samples.is_empty(), "missing {name} samples");
    for (action, body) in samples {
        parse(&body).unwrap_or_else(|error| panic!("{name}.{action} rejected JS request: {error}"));
        let mut invalid: Value = serde_json::from_str(&body).expect("JS request object");
        // Serde also accepts extra fields on internally tagged unit variants such as Archive.
        if invalid.as_object().expect("JS request fields").len() == 1 {
            continue;
        }
        invalid["unexpected_test_field"] = json!(true);
        let Err(error) = parse(&invalid.to_string()) else {
            panic!("{name}.{action} accepted an unexpected request field");
        };
        assert!(
            error
                .to_string()
                .contains("unknown field `unexpected_test_field`"),
            "{name}.{action} rejected the request for a different reason: {error}",
        );
    }
}
