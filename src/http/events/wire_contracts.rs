use super::{HistoryQuery, history_view, session_patch, session_view};
use crate::{
    approval::{
        CommandBinding, CommandId, CommandOutcome, CommandRecord, CommandState, OutputProgress,
    },
    context::{self, CompactionAttempt, ContextCheckpoint, TokenCounting},
    experience::PermissionPreset,
    files::{
        self, ByteReadRequest, FileVersion, OutputRequest, ReadRequest, ToolMetadata, ToolRequest,
    },
    http::navigation::parse_navigation_sample,
    models::{Capability, Control, Reasoning},
    navigation::SessionAction,
    provider::{Connection, Protocol},
    run_backup::{
        BackupFile, Confirmation, FileChange, FileDiff, UndoEligibility, UndoOutcome, UndoProblem,
        UndoReport,
    },
    session::{
        Block, BlockContent, BlockId, Message, MessageId, Role, Run, RunId, RunOutcome, RunState,
        Session, ToolState,
    },
    shell::ShellSpec,
};
use serde::Deserialize;
#[cfg(windows)]
mod windows_verify;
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
    let [ok, preparing, running, error, stopped] = variants![ToolState;
        ToolState::Ok => ToolState::Ok,
        ToolState::Preparing => ToolState::Preparing,
        ToolState::Running => ToolState::Running,
        ToolState::Error => ToolState::Error,
        ToolState::Stopped => ToolState::Stopped,
    ];
    variants![BlockContent;
        Text { .. } => Text { text: "Partial response".into() },
        Reasoning { .. } => Reasoning { text: "Working through the task".into() },
        Tool { .. } => edit_block(ok),
    ]
    .into_iter()
    .chain([preparing, running, error, stopped].map(edit_block))
    .map(|content| Block {
        id: BlockId::new(),
        content,
    })
    .collect()
}

fn edit_block(state: ToolState) -> BlockContent {
    let edited = state == ToolState::Ok;
    let result = match state {
        ToolState::Ok => Some(json!({"path": "notes.md", "status": "modified"})),
        ToolState::Error => {
            Some(json!({"error": {"code": "NotFound", "message": "Text not found"}}))
        }
        _ => None,
    };
    BlockContent::Tool {
        call_id: BlockId::new().0,
        name: "edit".into(),
        arguments: r#"{"path":"notes.md","old_string":"Old","new_string":"New"}"#.into(),
        state,
        result,
        metadata: edited.then(|| {
            Box::new(ToolMetadata {
                change: Some(FileDiff {
                    path: "notes.md".into(),
                    eligibility: UndoEligibility::Tracked,
                    confirmation: Confirmation::Confirmed,
                    before_version: Some(FileVersion("old-version".into())),
                    after_version: Some(FileVersion("new-version".into())),
                    added: 1,
                    removed: 1,
                    diff: "@@ -1 +1 @@\n-Old\n+New\n".into(),
                }),
                ..ToolMetadata::default()
            })
        }),
        output_id: edited.then(|| "output-1".into()),
        timing: edited.then_some(crate::session::ToolTiming {
            started_ms: 100,
            elapsed_ms: Some(20),
        }),
    }
}

fn fill_run_samples(runs: &mut [Run]) {
    use Capability::*;
    let capabilities = variants![Capability;
        Unknown => Unknown,
        Toggle { .. } => Toggle { template_hash: "toggle-template".into(), control: Control::ChatTemplate },
        Levels { .. } => Levels { levels: vec![Reasoning::Low, Reasoning::High], parameters: BTreeMap::new(), template_hash: "levels-template".into(), control: Control::OpenAi },
    ];
    for (run, capability) in runs.iter_mut().zip(capabilities) {
        run.connection.reasoning_capability = capability;
    }
    for (run, protocol) in runs.iter_mut().zip(variants![Protocol;
        Protocol::ChatCompletions => Protocol::ChatCompletions,
        Protocol::Messages => Protocol::Messages,
    ]) {
        run.connection.protocol = protocol;
    }

    let countings = variants![TokenCounting;
        TokenCounting::LegacyBytes => TokenCounting::LegacyBytes,
        TokenCounting::Estimated => TokenCounting::Estimated,
        TokenCounting::KoboldTemplate => TokenCounting::KoboldTemplate,
    ];
    let outcomes = variants![UndoOutcome;
        UndoOutcome::Complete => UndoOutcome::Complete,
        UndoOutcome::Conflict => UndoOutcome::Conflict,
        UndoOutcome::Partial => UndoOutcome::Partial,
    ];
    for (run, (counting, outcome)) in runs
        .iter_mut()
        .filter(|run| !run.state.active())
        .zip(countings.into_iter().zip(outcomes))
    {
        let mut budget = context::measure_request(&run.connection, &json!({}));
        budget.counting = counting;
        run.budget = Some(budget);
        let mut report = UndoReport {
            outcome,
            restored: Vec::new(),
            conflicts: Vec::new(),
            failed: Vec::new(),
        };
        match report.outcome {
            UndoOutcome::Complete => report.restored.push("notes.md".into()),
            UndoOutcome::Conflict => report.conflicts.push(UndoProblem {
                path: "external.md".into(),
                reason: "File changed outside HowHow".into(),
            }),
            UndoOutcome::Partial => {
                report.restored.push("notes.md".into());
                report.failed.push(UndoProblem {
                    path: "locked.md".into(),
                    reason: "Access denied".into(),
                });
            }
        }
        run.undo = Some(report);
    }

    let changes = variants![UndoEligibility;
        UndoEligibility::Tracked => UndoEligibility::Tracked,
        UndoEligibility::ExternallyModified => UndoEligibility::ExternallyModified,
    ];
    let completed = runs.iter_mut().filter(|run| !run.state.active());
    for (run, (eligibility, path)) in
        completed.zip(changes.into_iter().zip(["notes.md", "external.md"]))
    {
        run.files.push(FileChange {
            path: path.into(),
            key: path.into(),
            before: BackupFile::Absent,
            after: Some(BackupFile::Present {
                file_name: format!("{path}.after"),
                version: FileVersion("new-version".into()),
            }),
            eligibility,
            confirmation: Confirmation::Confirmed,
        });
    }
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
            connection: Connection {
                base_url: "http://127.0.0.1:5001/v1".into(),
                model: "fixture".into(),
                context_capacity: 16_384,
                max_output_tokens: 2_048,
                ..Connection::default()
            },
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
    fill_run_samples(&mut before.runs);
    let active = before.runs.last_mut().expect("streamed run");
    let run_id = active.id.clone();
    let mut budget = context::measure_request(&active.connection, &json!({}));
    let (input_before, input_after) = (13_120, 7_800);
    budget.input_tokens = input_before;
    let trigger = budget.trigger;
    active.budget = Some(budget.clone());
    before.projection.last_attempt = CompactionAttempt::Running {
        run_id: run_id.clone(),
    };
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
            usage: Some(json!({
                "prompt_tokens": 120, "completion_tokens": 32, "total_tokens": 152,
                "prompt_tokens_details": {"cached_tokens": 40},
                "completion_tokens_details": {"reasoning_tokens": 12},
            })),
        },
    ];
    before.commands = command_outcomes()
        .map(|outcome| command(&before, &run_id, CommandState::Finished { outcome }))
        .collect();
    before
        .commands
        .push(command(&before, &run_id, CommandState::Running { pid: 7 }));

    let mut after = before.clone();
    budget.input_tokens = input_after;
    after.runs.last_mut().expect("streamed run").budget = Some(budget);
    after.messages[2].blocks_mut()[0].content = BlockContent::Text {
        text: "Longer response".into(),
    };
    after.messages.push(Message::user(
        MessageId::new(),
        run_id.clone(),
        "Follow-up".into(),
        true,
    ));
    let summary_id = MessageId::new();
    let mut summary = Message::user(
        summary_id.clone(),
        run_id.clone(),
        "Earlier work summarized".into(),
        false,
    );
    summary.role = Role::Summary;
    summary.finish_reason = Some("stop".into());
    after.messages.push(summary);
    after.projection.checkpoints.push(ContextCheckpoint {
        summary_id: summary_id.clone(),
        source_ids: vec![before.messages[0].id.clone()],
    });
    after.projection.last_attempt = CompactionAttempt::Committed {
        run_id: run_id.clone(),
        summary_id: Some(summary_id),
        covered_messages: 1,
        input_before,
        input_after,
        trigger,
    };
    let running = after.commands.last_mut().expect("running command");
    running.output.tail = "new output".into();
    after
        .commands
        .push(command(&after, &run_id, CommandState::AwaitingApproval));

    let query = HistoryQuery::from_offset(1);
    json!({
        "permissions": variants![PermissionPreset;
            PermissionPreset::ReadOnly => PermissionPreset::ReadOnly,
            PermissionPreset::AskEveryCommand => PermissionPreset::AskEveryCommand,
            PermissionPreset::RememberExact => PermissionPreset::RememberExact,
            PermissionPreset::AllowCommands => PermissionPreset::AllowCommands,
        ],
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

fn page_samples() -> anyhow::Result<Value> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    std::fs::create_dir(root.join("docs"))?;
    std::fs::write(root.join("docs/AGENTS.md"), "Keep UTF-8 text unchanged.")?;
    let path = "docs/notes.md";
    std::fs::write(root.join(path), "甲乙\n结束\n")?;
    let run_id = RunId::new();
    let lines = files::execute(
        &root,
        &run_id,
        ToolRequest::ReadFile(ReadRequest {
            path: path.into(),
            offset: 1,
            limit: 1,
        }),
        None,
    )?;
    assert_eq!(lines.metadata.instruction_paths, ["docs/AGENTS.md"]);
    let (bytes, _) = files::read_file_bytes(
        &root,
        &run_id,
        &ByteReadRequest {
            path: path.into(),
            offset: 0,
            limit: 4,
        },
    )?;
    let output = files::output_page(
        "甲ok",
        &OutputRequest {
            output_id: "output-1".into(),
            offset: 0,
            limit: 4,
        },
    )?;
    let next = serde_json::from_value(output["next"].clone())?;
    let final_output = files::output_page("甲ok", &next)?;
    Ok(
        json!({"lines": lines.result, "bytes": bytes, "output": output, "finalOutput": final_output}),
    )
}

#[derive(Deserialize)]
struct Requests {
    session: BTreeMap<String, String>,
    navigation: BTreeMap<String, String>,
}

#[test]
fn rust_and_js_agree_on_wire_contracts() {
    let mut samples = session_samples();
    samples["pages"] = page_samples().expect("build Rust pagination samples");
    let mut node = Command::new("node")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .arg("tests/frontend/wire-contracts.mjs")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js on PATH is required for wire contract tests");
    let samples = serde_json::to_vec(&samples).expect("serialize Rust wire samples");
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
