use super::{projection::ClosedSpan, *};
use crate::{provider, session};
use serde_json::{Value, json};
#[test]
fn vision_transport_size_does_not_masquerade_as_text_tokens() {
    let image = json!({"role":"user","content":[{"type":"image_url","image_url":{"url":format!("data:image/png;base64,{}", "a".repeat(1024*1024))}}]});
    let estimate = estimate_value(&image);
    assert!((8192..8300).contains(&estimate));
    assert_eq!(
        estimate,
        estimate_value(
            &json!({"role":"user","content":[{"type":"image_url","image_url":{"url":"small"}}]})
        )
    );
}

#[test]
fn tool_image_is_paired_reducible_and_uses_no_file_read_authority() -> anyhow::Result<()> {
    use crate::files::{self, ReadRequest, ToolRequest};
    let (mut data, run, connection) = fixture();
    data.messages.clear();
    let folder = tempfile::tempdir()?;
    let root = folder.path().canonicalize()?;
    let images = root.join("model-images");
    std::fs::create_dir(root.join("art"))?;
    std::fs::write(root.join("art/AGENTS.md"), "IMAGE_ONLY_RULE")?;
    let screenshot = root.join("art/shot.png");
    image::RgbImage::new(1920, 1080).save(&screenshot)?;
    assert!(crate::image_resize::supported_format(b"BMP notes\n").is_none());
    let request = || {
        ToolRequest::ReadFile(ReadRequest {
            path: "art/shot.png".into(),
            offset: 1,
            limit: 2000,
        })
    };
    let error = files::execute(&root, &run, request(), None, None)
        .err()
        .expect("vision disabled");
    assert_eq!(
        files::error_result(&error)["error"]["code"],
        "UnsupportedImage"
    );
    let result = files::execute(&root, &run, request(), Some(&images), None)?;
    assert!(result.references.is_empty());
    assert!(result.metadata.instruction_changes.is_empty());
    assert_eq!(result.result["width"], 1568);
    assert_eq!(result.result["height"], 882);
    assert_eq!(result.result["original_width"], 1920);

    let mut message = mutation_message(&run, "read_file", "ok", "art/shot.png");
    if let session::BlockContent::Tool {
        result: receipt,
        metadata,
        output_id,
        ..
    } = &mut message.blocks_mut()[0].content
    {
        *receipt = Some(result.result);
        *metadata = Some(Box::new(result.metadata));
        *output_id = Some("shot-output".into());
    }
    let mut scoped_read = mutation_message(&run, "read_file", "ok", "src/main.rs");
    if let session::BlockContent::Tool {
        metadata, call_id, ..
    } = &mut scoped_read.blocks_mut()[0].content
    {
        *call_id = "source-read".into();
        *metadata = Some(Box::new(files::ToolMetadata {
            instruction_changes: vec![files::InstructionChange {
                path: "src/AGENTS.md".into(),
                content: Some("MIXED_BATCH_RULE".into()),
            }],
            ..Default::default()
        }));
    }
    message.blocks_mut().push(scoped_read.blocks[0].clone());
    data.messages.push(message);
    data.messages.push(session::Message::user(
        session::MessageId::new(),
        run.clone(),
        "Look at the button".into(),
        false,
    ));
    data.messages
        .push(mutation_message(&run, "read_file", "ok", "sample.rs"));
    data.messages.push(session::Message::user(
        session::MessageId::new(),
        run.clone(),
        "Same task".into(),
        false,
    ));
    let projected = project_messages(&data, &run, "", "", true, Some(&images));
    let (latest, index) = projected.latest_user.expect("latest real user");
    assert_eq!(latest, data.messages[3].id);
    assert_eq!(projected.messages[index]["content"], "Same task");
    let body = provider::request(
        &connection,
        projected.messages,
        provider::ToolSet::FullVision,
    );
    let rows = body["messages"].as_array().expect("messages");
    assert_eq!(rows[2]["role"], "tool");
    assert_eq!(rows[3]["tool_call_id"], "source-read");
    assert!(has_images(&rows[4]));
    assert!(
        rows[4]["content"][2]["text"]
            .as_str()
            .expect("instruction")
            .contains("MIXED_BATCH_RULE")
    );
    assert_eq!(rows[4]["content"][3]["text"], "Look at the button");
    let anthropic = crate::anthropic::request(&body);
    let parts = &anthropic["messages"][1]["content"];
    assert_eq!(parts[0]["type"], "tool_result");
    assert_eq!(parts[1]["tool_use_id"], "source-read");
    assert_eq!(parts[3]["type"], "image");
    assert!(
        parts[4]["text"]
            .as_str()
            .expect("instruction")
            .contains("MIXED_BATCH_RULE")
    );
    assert!(!has_images(&json!(build_messages(
        &data, &run, "", "", true, None
    ))));
    assert!(reduce_old_outputs(&mut data, 1, Some(&images)));
    let wire = build_messages(&data, &run, "", "", true, Some(&images));
    assert!(!has_images(&json!(wire)));
    assert!(
        wire[2]["content"]
            .as_str()
            .expect("receipt")
            .contains("需要重看")
    );
    let serialized = serde_json::to_string(&data)?;
    assert!(!serialized.contains(";base64,"));
    Ok(())
}

#[test]
fn summary_records_actual_read_progress_even_if_model_repeats_its_previous_plan()
-> anyhow::Result<()> {
    let (mut data, run, connection) = fixture();
    for message in &mut data.messages {
        if message.role != session::Role::Assistant {
            continue;
        }
        let step = message.step;
        if let session::BlockContent::Tool {
            result: Some(result),
            ..
        } = &mut message.blocks_mut()[0].content
        {
            result["range"] = json!({"start_line":step*10,"end_line":step*10+9,"start_byte":step*100,"end_byte":step*100+100});
            result["unit"] = json!("lines");
        }
    }
    let request = provider::request(
        &connection,
        build_messages(&data, &run, "", "", true, None),
        provider::ToolSet::Full,
    );
    let budget = measure_request(&connection, &request);
    let selection = select_old_groups(&data, &budget).expect("selection");
    assert!(selection.read_progress.contains("sample.rs"));
    assert!(selection.read_progress.contains("原始字节"));
    stage_summary(
        &mut data,
        &run,
        &selection,
        &summary("继续检查旧计划。", "stop"),
    )?;
    let text = data.messages.last().expect("summary").text();
    assert!(text.contains(&selection.read_progress));
    assert!(text.contains("不代表理解或验证"));
    assert_eq!(data.pending(&run).len(), 1);
    Ok(())
}

fn validate_and_commit(
    session: &mut session::Session,
    run_id: &session::RunId,
    selection: &CompactionSelection,
    generation: &provider::Generation,
    connection: &provider::Connection,
    instructions: &str,
) -> anyhow::Result<()> {
    let mut candidate = session.clone();
    stage_summary(&mut candidate, run_id, selection, generation)?;
    let before = measure_request(
        connection,
        &provider::request(
            connection,
            build_messages(session, run_id, instructions, "", true, None),
            provider::ToolSet::Full,
        ),
    );
    let after = measure_request(
        connection,
        &provider::request(
            connection,
            build_messages(&candidate, run_id, instructions, "", true, None),
            provider::ToolSet::Full,
        ),
    );
    apply_measured_compaction(&mut candidate, &before, &after)?;
    *session = candidate;
    Ok(())
}

#[test]
fn checkpoint_replays_only_its_latest_instruction_version_outside_summary() -> anyhow::Result<()> {
    let (mut data, run, _) = fixture();
    for (index, content) in [
        (1, Some("version-one")),
        (2, Some("version-two")),
        (3, None),
    ] {
        let session::BlockContent::Tool { metadata, .. } =
            &mut data.messages[index].blocks_mut()[0].content
        else {
            panic!("fixture tool");
        };
        metadata
            .get_or_insert_with(Default::default)
            .instruction_changes
            .push(crate::files::InstructionChange {
                path: "src/AGENTS.md".into(),
                content: content.map(Into::into),
            });
    }
    let spans = closed_spans(&data, None);
    assert!(omitted_instruction_message(&spans[..4]).is_none());

    let selection = select_range(&data, &spans, 3, false).expect("selection");
    assert_eq!(
        selection.ids,
        vec![data.messages[1].id.clone(), data.messages[2].id.clone()]
    );
    assert!(!selection.source.contains("version-one") && !selection.source.contains("version-two"));
    stage_summary(
        &mut data,
        &run,
        &selection,
        &summary("Reviewed files.", "stop"),
    )?;

    let mut removal_summary = data.messages.last().expect("first summary").clone();
    removal_summary.id = session::MessageId::new();
    data.projection.checkpoints.push(ContextCheckpoint {
        summary_id: removal_summary.id.clone(),
        source_ids: vec![data.messages[3].id.clone()],
    });
    data.messages.push(removal_summary);

    let spans = closed_spans(&data, None);
    let checkpoint = spans
        .iter()
        .find(|span| span.checkpoint.is_some())
        .expect("checkpoint span");
    let wire = build_messages(&data, &run, "", "", false, None);
    let snapshot = &checkpoint.wire[1];
    assert_eq!(snapshot["role"], "user");
    assert_eq!(
        snapshot["content"],
        "目录项目指令\n\nsrc/AGENTS.md（仅作用于对应目录，以此版本为准）：\nversion-two"
    );
    assert_eq!(wire.iter().filter(|value| *value == snapshot).count(), 1);
    let serialized = serde_json::to_string(&wire)?;
    assert!(!serialized.contains("version-one"));
    assert!(
        serialized.find("version-two").expect("prior rule")
            < serialized
                .find("src/AGENTS.md 已移除")
                .expect("checkpoint revocation")
    );
    assert!(current_instruction_message(&data).is_none());
    Ok(())
}

fn fixture() -> (session::Session, session::RunId, provider::Connection) {
    let connection = provider::Connection {
        api_key: None,
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "test".into(),
        context_capacity: 32768,
        max_output_tokens: 2048,
        context_capacity_detected: false,
        model_output_limit: None,
        service_version: None,
        vision: None,
        reasoning: Default::default(),
        protocol: Default::default(),
        retry: Default::default(),
        reasoning_capability: Default::default(),
    };
    let mut data = session::Session::new(std::path::PathBuf::from("sandbox"));
    let run_id = session::RunId::new();
    data.runs.push(session::Run {
        id: run_id.clone(),
        state: session::RunState::Compacting { step: 9 },
        connection: connection.clone(),
        error: None,
        provider_failure: None,
        vision_enabled: false,
        budget: None,
        files: Vec::new(),
        undo: None,
        finished_ms: None,
        final_message_id: None,
    });
    data.messages.push(session::Message::user(
        session::MessageId::new(),
        run_id.clone(),
        "任务尚未完成。必须继续检查 sample.rs，并保留验证证据。".into(),
        false,
    ));
    for index in 0..7 {
        data.messages.push(session::Message {
            id: session::MessageId::new(),
            run_id: run_id.clone(),
            role: session::Role::Assistant,
            blocks: vec![session::Block {
                id: session::BlockId::new(),
                content: session::BlockContent::Tool {
                    metadata: Default::default(),
                    call_id: format!("call-{index}"),
                    name: "read_file".into(),
                    arguments: "{\"path\":\"sample.rs\"}".into(),
                    state: session::ToolState::Ok,
                    output_id: Some(format!("output-{index}")),
                    timing: None,
                    result: Some(
                        json!({"path":"sample.rs","version":"v1","content":"a".repeat(8000)}),
                    ),
                },
            }]
            .into(),
            delivery: None,
            step: index + 1,
            finish_reason: Some("tool_calls".into()),
            created_ms: None,
            usage: None,
        });
    }
    data.submit_steering(
        &run_id,
        session::MessageId::new(),
        "整理期间的新补充".into(),
    )
    .expect("fixture");
    (data, run_id, connection)
}

fn summary(text: &str, finish: &str) -> provider::Generation {
    provider::Generation {
        blocks: vec![session::Block {
            id: session::BlockId::new(),
            content: session::BlockContent::Text { text: text.into() },
        }],
        finish_reason: Some(finish.into()),
        usage: None,
    }
}

fn mutation_message(
    run: &session::RunId,
    tool: &str,
    status: &str,
    path: &str,
) -> session::Message {
    let mut message =
        session::Message::user(session::MessageId::new(), run.clone(), "".into(), false);
    message.role = session::Role::Assistant;
    message.finish_reason = Some("tool_calls".into());
    message.blocks_mut()[0].content = session::BlockContent::Tool {
        metadata: Default::default(),
        call_id: message.id.0.clone(),
        name: tool.into(),
        arguments: json!({"path": path}).to_string(),
        state: session::ToolState::Ok,
        output_id: None,
        timing: None,
        result: Some(json!({"status": status, "path": path})),
    };
    message
}

#[test]
fn text_read_is_exact_in_both_model_protocols_and_saved_result_stays_structured()
-> anyhow::Result<()> {
    let (_, run, _) = fixture();
    let source = "\u{feff}let raw = r#\"a\\b\\n\"#;\r\nlet end = \"\\\"\";";
    let mut message = mutation_message(&run, "read_file", "ok", "a.rs");
    let session::BlockContent::Tool {
        result, output_id, ..
    } = &mut message.blocks_mut()[0].content
    else {
        panic!("tool block")
    };
    *output_id = Some("saved-read".into());
    *result = Some(
        json!({"path":"a.rs","content":source,"range":{"start_line":1,"end_line":2},
        "total_lines":2,"complete":true,"output_id":"saved-read"}),
    );
    let raw = result.clone();
    let wire = super::projection::wire_message(&message, &Default::default(), None);
    let expected = format!("a.rs · 第 1–2 行，共 2 行\n\n{source}");
    assert_eq!(wire[1]["content"], expected);
    let anthropic = crate::anthropic::request(&json!({"messages":wire}));
    assert_eq!(anthropic["messages"][1]["content"][0]["content"], expected);
    let reductions = OutputReductions {
        reduced_output_ids: vec!["saved-read".into()],
        ..Default::default()
    };
    let reduced = super::projection::wire_message(&message, &reductions, None);
    let receipt: Value =
        serde_json::from_str(reduced[1]["content"].as_str().expect("tool content"))?;
    assert_eq!(receipt["read_output"]["output_id"], "saved-read");
    let session::BlockContent::Tool { result, state, .. } = &mut message.blocks_mut()[0].content
    else {
        panic!("tool block")
    };
    assert_eq!(*result, raw);
    *state = session::ToolState::Error;
    *result = Some(json!({"error":{"code":"NotFound","message":"missing"}}));
    let error = super::projection::wire_message(&message, &Default::default(), None);
    assert_eq!(error[1]["content"], "NotFound · missing");
    Ok(())
}

#[test]
fn continuation_reports_failure_without_changing_user_text() {
    let (mut data, _, _) = fixture();
    let mut next = data.runs[0].clone();
    data.runs[0].state = session::RunState::Finished {
        outcome: session::RunOutcome::Failed,
    };
    data.runs[0].error = Some("RepeatedEdit".into());
    next.id = session::RunId::new();
    let id = next.id.clone();
    data.runs.push(next);
    data.messages.push(session::Message::user(
        session::MessageId::new(),
        id.clone(),
        "继续".into(),
        false,
    ));
    let messages = build_messages(&data, &id, "", "", false, None);
    assert!(
        messages.last().expect("continuation")["content"]
            .as_str()
            .expect("plain user text")
            .contains("RepeatedEdit")
    );
    assert_eq!(
        data.messages.last().expect("original message").text(),
        "继续"
    );
    data.runs[0].state = session::RunState::Finished {
        outcome: session::RunOutcome::Completed,
    };
    assert_eq!(
        build_messages(&data, &id, "", "", false, None)
            .last()
            .expect("continuation after completion")["content"],
        "继续"
    );
}

#[test]
fn recovery_survives_blank_errors_and_english_punctuation() {
    let (mut data, _, _) = fixture();
    let mut next = data.runs[0].clone();
    data.runs[0].state = session::RunState::Finished {
        outcome: session::RunOutcome::Failed,
    };
    data.runs[0].error = Some(String::new());
    next.id = session::RunId::new();
    let id = next.id.clone();
    data.runs.push(next);
    for (text, expected) in [
        ("继续", true),
        ("continue, check it", true),
        ("RESUME.", true),
        ("continued", false),
        ("resume_later", false),
    ] {
        data.messages.push(session::Message::user(
            session::MessageId::new(),
            id.clone(),
            text.into(),
            false,
        ));
        let messages = build_messages(&data, &id, "", "", false, None);
        let note = messages.last().expect("continuation")["content"]
            .as_str()
            .expect("text");
        assert_eq!(note.contains("上轮失败"), expected, "{text}");
        assert!(!note.contains("停止原因"));
        data.messages.pop();
    }
}

#[test]
fn merging_reductions_keeps_existing_order_and_stale_reads_on_retry() {
    let mut current = OutputReductions {
        reduced_output_ids: vec!["shared".into(), "recent".into()],
        stale_read_ids: ["recent".into()].into(),
    };
    let incoming = OutputReductions {
        reduced_output_ids: vec!["shared".into(), "extra".into()],
        stale_read_ids: ["shared".into()].into(),
    };
    current.merge(&incoming);
    current.merge(&incoming);
    assert_eq!(current.reduced_output_ids, ["shared", "recent", "extra"]);
    assert_eq!(
        current.stale_read_ids,
        ["recent".into(), "shared".into()].into()
    );
}

#[test]
fn previously_reduced_reads_become_stale_only_during_maintenance() -> anyhow::Result<()> {
    let (mut data, run, _) = fixture();
    data.projection = serde_json::from_value(json!({"reduced_output_ids":["output-0"]}))?;
    data.messages.truncate(2);
    let mut edit = mutation_message(&run, "edit", "modified", "sample.rs");
    if let session::BlockContent::Tool { output_id, .. } = &mut edit.blocks_mut()[0].content {
        *output_id = Some("write".into());
    }
    data.messages.push(edit);
    data.messages.push(mutation_message(&run, "run", "ok", "."));
    let receipt = |data: &session::Session| {
        super::projection::wire_message(&data.messages[1],&data.projection.reductions,None)[1]["content"].clone()
    };
    assert!(
        receipt(&data)
            .as_str()
            .expect("before")
            .contains("read_output")
    );
    assert!(reduce_old_outputs(&mut data, 1, None));
    assert!(
        !receipt(&data)
            .as_str()
            .expect("after")
            .contains("read_output")
    );
    assert!(!reduce_old_outputs(&mut data, 1, None));
    Ok(())
}

#[test]
fn large_write_arguments_shrink_only_on_batch_reduction() -> anyhow::Result<()> {
    for (name, status, local) in [
        ("edit", "modified", false),
        ("write_file", "created", false),
        ("edit", "modified", true),
    ] {
        let (mut data, run, _) = fixture();
        let mut write = mutation_message(&run, name, status, "src/sample.rs");
        let session::BlockContent::Tool {
            arguments,
            output_id,
            result: Some(receipt),
            ..
        } = &mut write.blocks_mut()[0].content
        else {
            unreachable!()
        };
        *arguments = if local{
            receipt["matches"]=json!([{"kind":"exact","start_line":1,"end_line":1}]);
            json!({"path":"src/sample.rs","replacements":[{"old_string":"a","new_string":"x".repeat(5000)}]})
        }else{
            if name=="edit"{receipt["matches"]=json!([{"kind":"full_content"}]);}
            json!({"path":"src/sample.rs","content":"x".repeat(5000)})
        }.to_string();
        *output_id = Some("large".into());
        data.messages[2] = write;
        let session::BlockContent::Tool { result, .. } =
            &mut data.messages[1].blocks_mut()[0].content
        else {
            unreachable!()
        };
        result.as_mut().expect("read result")["content"] = json!("a".repeat(900));
        result.as_mut().expect("read result")["path"] = json!(if cfg!(windows) {
            r"SRC\.\Sample.rs"
        } else {
            "src/./sample.rs"
        });
        let original = serde_json::to_value(&data.messages)?;
        assert!(
            serde_json::to_string(&build_messages(&data, &run, "", "", false, None))?
                .contains(&"x".repeat(5000))
        );
        assert!(reduce_old_outputs(&mut data, 1, None));
        assert!(
            data.projection
                .reductions
                .reduced_output_ids
                .contains(&"output-0".to_string())
        );
        let saved: ContextProjection =
            serde_json::from_value(serde_json::to_value(&data.projection)?)?;
        let stale = super::projection::wire_message(&data.messages[1], &saved.reductions, None);
        let notice = stale[1]["content"].as_str().expect("stale read");
        assert!(notice.contains("read_file") && !notice.contains("read_output"));
        let wire =
            super::projection::wire_message(&data.messages[2], &data.projection.reductions, None);
        let args: Value = serde_json::from_str(
            wire[0]["tool_calls"][0]["function"]["arguments"]
                .as_str()
                .expect("serialized arguments"),
        )?;
        assert_eq!(args["path"], "src/sample.rs");
        if local {
            assert!(args.get("content").is_none());
            assert!(
                args["replacements"][0]["new_string"]
                    .as_str()
                    .expect("marker")
                    .contains("已省略")
            );
        } else {
            assert!(
                args["content"]
                    .as_str()
                    .expect("omission marker")
                    .contains("已省略")
            );
        }
        let anthropic = crate::anthropic::request(&json!({"messages":wire}));
        assert_eq!(anthropic["messages"][0]["content"][0]["input"], args);
        assert_eq!(serde_json::to_value(&data.messages)?, original);
    }
    Ok(())
}

#[test]
fn a_short_edit_receipt_is_not_replaced_with_a_larger_reduced_receipt() {
    let (mut data, run, _) = fixture();
    data.messages.clear();
    let mut message = mutation_message(&run, "edit", "modified", "a.rs");
    let session::BlockContent::Tool {
        result, output_id, ..
    } = &mut message.blocks_mut()[0].content
    else {
        panic!("tool block")
    };
    *output_id = Some("saved-edit".into());
    *result = Some(
        json!({"status":"modified","path":"a.rs","output_id":"saved-edit",
        "matches":vec![json!({"kind":"exact","start_byte":1000,"end_byte":2000}); 100]}),
    );
    data.messages.push(message);
    for _ in 0..3 {
        data.messages.push(mutation_message(&run, "run", "ok", "."));
    }
    assert!(!reduce_old_outputs(&mut data, 1, None));
}

fn checkpoint(
    data: &mut session::Session,
    run: &session::RunId,
    source_ids: Vec<session::MessageId>,
) {
    let mut message = session::Message::user(
        session::MessageId::new(),
        run.clone(),
        "saved summary".into(),
        false,
    );
    message.role = session::Role::Summary;
    data.projection.checkpoints.push(ContextCheckpoint {
        summary_id: message.id.clone(),
        source_ids,
    });
    data.messages.push(message);
}

fn projected_checkpoint(data: &session::Session, run: &session::RunId) -> String {
    let wire = build_messages(data, run, "", "", true, None);
    let span = closed_spans(data, None)
        .into_iter()
        .find(|span| span.checkpoint.is_some())
        .expect("checkpoint");
    assert!(wire.contains(&span.wire[0]));
    span.wire[0]["content"].as_str().expect("text").to_owned()
}

#[test]
fn merged_checkpoint_projects_successful_mutations_once() -> anyhow::Result<()> {
    let (mut data, run, _) = fixture();
    let mut failed = mutation_message(&run, "write_file", "created", "failed.txt");
    if let session::BlockContent::Tool { state, .. } = &mut failed.blocks_mut()[0].content {
        *state = session::ToolState::Error;
    }
    data.messages = vec![
        mutation_message(&run, "write_file", "created", "a.txt"),
        mutation_message(&run, "edit", "modified", "a.txt"),
        mutation_message(&run, "write_file", "created", "b.txt"),
        mutation_message(&run, "delete_file", "deleted", "b.txt"),
        mutation_message(&run, "edit", "unchanged", "unchanged.txt"),
        mutation_message(&run, "run", "modified", "shell.txt"),
        failed,
    ];
    let all_ids: Vec<_> = data
        .messages
        .iter()
        .map(|message| message.id.clone())
        .collect();
    checkpoint(&mut data, &run, all_ids[..2].to_vec());
    checkpoint(&mut data, &run, all_ids[2..].to_vec());
    data.messages.push(session::Message::user(
        session::MessageId::new(),
        run.clone(),
        "Keep going".into(),
        false,
    ));
    let selection = select_range(&data, &closed_spans(&data, None), 2, true).expect("merge");
    assert_eq!(selection.replaced_summaries.len(), 2);
    assert_eq!(selection.source, "saved summary\n\nsaved summary");
    stage_summary(
        &mut data,
        &run,
        &selection,
        &summary("merged notes", "stop"),
    )?;
    let text = projected_checkpoint(&data, &run);
    assert_eq!(text.matches("已压缩历史中的文件操作").count(), 1);
    assert!(text.ends_with("\na.txt：修改\nb.txt：删除"), "{text}");
    assert_eq!(
        data.messages.last().expect("summary").text(),
        "merged notes"
    );
    Ok(())
}

#[test]
fn checkpoint_ledger_reflects_undo_after_compaction_and_later_edits() {
    let (mut data, older, _) = fixture();
    let mut newer = data.runs[0].clone();
    newer.id = session::RunId::new();
    let newer_id = newer.id.clone();
    data.runs.push(newer);
    data.messages = vec![
        mutation_message(&older, "edit", "modified", "a.txt"),
        mutation_message(&newer_id, "edit", "modified", "a.txt"),
        mutation_message(&newer_id, "edit", "modified", "b.txt"),
        mutation_message(&newer_id, "delete_file", "deleted", "c.txt"),
    ];
    let ids = data
        .messages
        .iter()
        .map(|message| message.id.clone())
        .collect();
    checkpoint(&mut data, &newer_id, ids);
    assert!(
        projected_checkpoint(&data, &newer_id).ends_with("\na.txt：修改\nb.txt：修改\nc.txt：删除")
    );
    data.runs[1].undo = Some(crate::run_backup::UndoReport {
        outcome: crate::run_backup::UndoOutcome::Partial,
        restored: vec!["a.txt".into(), "b.txt".into()],
        conflicts: Vec::new(),
        failed: vec![crate::run_backup::UndoProblem {
            path: "c.txt".into(),
            reason: "I/O".into(),
        }],
    });
    let updated = projected_checkpoint(&data, &newer_id);
    assert!(
        updated.ends_with("\na.txt：曾修改（较晚操作已撤回）\nb.txt：修改已撤回\nc.txt：删除"),
        "{updated}"
    );

    let later = mutation_message(&session::RunId::new(), "edit", "modified", "b.txt");
    data.projection.checkpoints[0]
        .source_ids
        .push(later.id.clone());
    data.messages.push(later);
    let updated = projected_checkpoint(&data, &newer_id);
    assert!(
        updated.ends_with("\na.txt：曾修改（较晚操作已撤回）\nb.txt：修改\nc.txt：删除"),
        "{updated}"
    );
}

#[test]
fn checkpoint_ledger_prioritizes_recent_files_and_bounds_utf8_size() {
    let (mut data, run, _) = fixture();
    let oversized = "测".repeat(400);
    data.messages = (0..20)
        .map(|index| mutation_message(&run, "write_file", "created", &format!("a-{index:02}.txt")))
        .chain([
            mutation_message(&run, "write_file", "created", "z-new.txt"),
            mutation_message(&run, "write_file", "created", &oversized),
        ])
        .collect();
    let ids = data
        .messages
        .iter()
        .map(|message| message.id.clone())
        .collect();
    let boundary = data.messages[20].id.clone();
    checkpoint(&mut data, &run, ids);
    data.experience.origin = Some(crate::experience::Origin {
        session_id: session::SessionId::new(),
        message_id: boundary.clone(),
        title: "parent".into(),
        inherited_through: Some(boundary),
    });
    let text = projected_checkpoint(&data, &run);
    let ledger = text
        .strip_prefix("Current project state:\nsaved summary")
        .expect("prefix");
    assert!(ledger.len() <= 1024);
    assert!(!ledger.contains("a-00.txt"));
    assert!(!ledger.contains(&oversized));
    assert!(
        ledger.ends_with("\nz-new.txt：曾创建（继承回执）\n其余 6 项省略"),
        "{ledger}"
    );
    assert_eq!(text, projected_checkpoint(&data, &run));
}

#[test]
fn forced_compaction_keeps_current_input_and_accepts_a_smaller_context() -> anyhow::Result<()> {
    let (mut data, run, connection) = fixture();
    let request = provider::request(
        &connection,
        build_messages(&data, &run, "", "", true, None),
        provider::ToolSet::Full,
    );
    let mut budget = measure_request(&connection, &request);
    budget.trigger = 512;
    let selection = select_old_groups(&data, &budget).expect("old groups");
    validate_and_commit(
        &mut data,
        &run,
        &selection,
        &summary("未完成；已读 sample.rs，接下来继续验证。", "stop"),
        &connection,
        "",
    )?;
    let request = provider::request(
        &connection,
        build_messages(&data, &run, "", "", true, None),
        provider::ToolSet::Full,
    );
    let next = measure_request(&connection, &request);
    assert!(next.input_tokens > 512);
    assert!(next.input_tokens <= next.hard_input_limit);
    assert_eq!(data.pending(&run).len(), 1);
    Ok(())
}

#[test]
fn mixed_code_estimate_reserves_space_without_counting_one_token_per_byte() {
    let (_, _, connection) = fixture();
    let request = json!({"messages":[{"role":"user","content":"fn main() { println!(\"中文\"); }\n".repeat(1000)}]});
    let budget = measure_request(&connection, &request);
    let bytes = serde_json::to_vec(&request).expect("json").len();
    assert!(budget.input_tokens < bytes / 2 && budget.input_tokens > bytes / 5);
    assert!(budget.safety_margin <= 4096);
}

#[test]
fn automatic_budget_keeps_recent_results_and_reopens_old_bodies() -> anyhow::Result<()> {
    let (mut session, run, mut connection) = fixture();
    connection.context_capacity = 262_144;
    connection.max_output_tokens = 4096;
    let budget = measure_request(&connection, &json!({}));
    assert_eq!(budget.trigger, 229_376);
    assert_eq!(budget.recent_tokens(0), 32_000);

    connection.context_capacity = 16_384;
    assert!(reduce_old_outputs(&mut session, 2, None));
    assert!(
        session
            .projection
            .reductions
            .reduced_output_ids
            .contains(&"output-0".into())
    );
    assert!(
        !session
            .projection
            .reductions
            .reduced_output_ids
            .contains(&"output-6".into())
    );
    let messages = build_messages(&session, &run, "", "", true, None);
    let receipt: Value = serde_json::from_str(
        messages
            .iter()
            .find(|message| message["tool_call_id"] == "call-0")
            .and_then(|message| message["content"].as_str())
            .expect("saved result"),
    )?;
    let request: crate::files::OutputRequest =
        serde_json::from_value(receipt["read_output"].clone())?;
    let page = crate::agent::find_output(&session, &request)?;
    assert!(
        page["content"]
            .as_str()
            .is_some_and(|body| body.contains(&"a".repeat(8000)))
    );
    Ok(())
}

#[test]
fn budget_range_merging_and_encoding_cases() {
    let (_, run, mut connection) = fixture();
    for (window, expected_limit, recent) in [
        (16_384, 8_192, 4_096),
        (24_576, 16_384, 8_192),
        (32_768, 24_576, 12_000),
        (65_536, 57_344, 12_000),
        (262_144, 229_376, 32_000),
    ] {
        connection.context_capacity = window;
        let budget = measure_request(&connection, &json!({}));
        assert_eq!(
            (budget.trigger, budget.recent_tokens(0)),
            (expected_limit, recent)
        );
    }
    let mut data = session::Session::new("sandbox".into());
    for (role, text) in [
        (session::Role::Assistant, "early short".into()),
        (session::Role::User, "latest user".into()),
        (session::Role::Assistant, "long ".repeat(200)),
        (session::Role::Assistant, "more ".repeat(200)),
        (session::Role::Assistant, "unselected recent".into()),
    ] {
        let mut message =
            session::Message::user(session::MessageId::new(), run.clone(), text, false);
        message.role = role;
        data.messages.push(message);
    }
    let spans = closed_spans(&data, None);
    let selection = select_range(&data, &spans, 4, false).expect("largest closed range");
    assert_eq!(
        selection.ids,
        [data.messages[2].id.clone(), data.messages[3].id.clone()]
    );

    data.messages.remove(1);
    data.messages[2].role = session::Role::User;
    let original_ids: Vec<_> = data.messages[..2]
        .iter()
        .map(|message| message.id.clone())
        .collect();
    for source_id in original_ids.iter().rev() {
        let mut summary = session::Message::user(
            session::MessageId::new(),
            run.clone(),
            "saved checkpoint".into(),
            false,
        );
        summary.role = session::Role::Summary;
        data.projection.checkpoints.push(ContextCheckpoint {
            summary_id: summary.id.clone(),
            source_ids: vec![source_id.clone()],
        });
        data.messages.push(summary);
    }
    let spans = closed_spans(&data, None);
    assert!(select_range(&data, &spans, 2, false).is_none());
    let selection = select_range(&data, &spans, 2, true).expect("hard-budget merge");
    assert_eq!(selection.ids, original_ids);
    assert_eq!(selection.replaced_summaries.len(), 2);
    assert_eq!(
        encoding::encode(&json!("same line\r\n".repeat(100)))["parts"],
        json!([{"repeat":100,"text":"same line\r\n"}])
    );
}

#[test]
fn server_counts_decide_summary_fit_even_when_estimates_disagree() -> anyhow::Result<()> {
    let (mut data, run, connection) = fixture();
    let request = provider::request(
        &connection,
        build_messages(&data, &run, "", "", true, None),
        provider::ToolSet::Full,
    );
    let mut before = measure_request(&connection, &request);
    let selection = select_old_groups(&data, &before).expect("old groups");
    stage_summary(
        &mut data,
        &run,
        &selection,
        &summary(&"a".repeat(20000), "stop"),
    )?;
    let request = provider::request(
        &connection,
        build_messages(&data, &run, "", "", true, None),
        provider::ToolSet::Full,
    );
    let mut after = measure_request(&connection, &request);
    assert!(after.input_tokens > before.input_tokens);
    before.input_tokens = 10000;
    after.input_tokens = 4000;
    before.counting = TokenCounting::KoboldTemplate;
    after.counting = TokenCounting::KoboldTemplate;
    apply_measured_compaction(&mut data, &before, &after)?;
    assert!(matches!(
        data.projection.last_attempt,
        CompactionAttempt::Committed {
            input_before: 10000,
            input_after: 4000,
            ..
        }
    ));
    Ok(())
}

#[test]
fn projection_preserves_raw_history_task_and_tool_pairing_without_consuming_steering()
-> anyhow::Result<()> {
    let (mut data, run, connection) = fixture();
    let original = serde_json::to_value(&data.messages)?;
    let request = provider::request(
        &connection,
        build_messages(&data, &run, "", "", true, None),
        provider::ToolSet::Full,
    );
    let budget = measure_request(&connection, &request);
    let selection =
        select_old_groups(&data, &budget).ok_or_else(|| anyhow::anyhow!("no selection"))?;
    assert!(!selection.source.contains("整理期间的新补充"));
    validate_and_commit(
        &mut data,
        &run,
        &selection,
        &summary(
            "目标未完成；已读 sample.rs；下一步继续检查，尚无测试通过证据。",
            "stop",
        ),
        &connection,
        "",
    )?;
    assert_eq!(
        serde_json::to_value(&data.messages[..original.as_array().map_or(0, Vec::len)])?,
        original
    );
    assert_eq!(data.pending(&run).len(), 1);
    let messages = build_messages(&data, &run, "", "", true, None);
    assert_eq!(
        messages
            .iter()
            .filter(|message| message["content"].as_str().is_some_and(
                |text| text == "任务尚未完成。必须继续检查 sample.rs，并保留验证证据。"
            ))
            .count(),
        1
    );
    for (index, message) in messages.iter().enumerate() {
        if let Some(calls) = message["tool_calls"].as_array() {
            let expected: Vec<_> = calls.iter().map(|call| call["id"].clone()).collect();
            let results: Vec<_> = messages[index + 1..]
                .iter()
                .take_while(|message| message["role"] == "tool")
                .map(|message| message["tool_call_id"].clone())
                .collect();
            assert_eq!(expected, results);
        }
    }
    let after = provider::request(&connection, messages, provider::ToolSet::Full);
    assert!(measure_request(&connection, &after).input_tokens < budget.input_tokens);
    Ok(())
}

#[test]
fn rejects_empty_truncated_oversized_and_changed_source_summaries() -> anyhow::Result<()> {
    let (original, run, connection) = fixture();
    for candidate in [
        summary("", "stop"),
        summary("半份摘要", "length"),
        summary(&"过大".repeat(10000), "stop"),
    ] {
        let mut data = original.clone();
        let budget = measure_request(
            &connection,
            &provider::request(
                &connection,
                build_messages(&data, &run, "", "", true, None),
                provider::ToolSet::Full,
            ),
        );
        let selection =
            select_old_groups(&data, &budget).ok_or_else(|| anyhow::anyhow!("no selection"))?;
        assert!(
            validate_and_commit(&mut data, &run, &selection, &candidate, &connection, "").is_err()
        );
        assert_eq!(
            serde_json::to_value(&data.messages)?,
            serde_json::to_value(&original.messages)?
        );
        assert!(data.projection.checkpoints.is_empty());
    }
    let mut data = original;
    let budget = measure_request(
        &connection,
        &provider::request(
            &connection,
            build_messages(&data, &run, "", "", true, None),
            provider::ToolSet::Full,
        ),
    );
    let selection =
        select_old_groups(&data, &budget).ok_or_else(|| anyhow::anyhow!("no selection"))?;
    data.messages
        .iter_mut()
        .find(|message| selection.ids.contains(&message.id))
        .expect("selected source")
        .blocks_mut()
        .clear();
    assert!(
        validate_and_commit(
            &mut data,
            &run,
            &selection,
            &summary("摘要", "stop"),
            &connection,
            ""
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn recent_history_does_not_round_up_to_an_extra_large_tool_group() -> anyhow::Result<()> {
    let (mut data, run, connection) = fixture();
    // One complete group is just below the recent-history budget in estimated tokens.
    for message in &mut data.messages {
        for block in message.blocks_mut() {
            if let session::BlockContent::Tool {
                result: Some(result),
                ..
            } = &mut block.content
            {
                result["content"] = json!("a".repeat(8000));
            }
        }
    }
    let mut budget = measure_request(
        &connection,
        &provider::request(
            &connection,
            build_messages(&data, &run, "", "", true, None),
            provider::ToolSet::Full,
        ),
    );
    budget.trigger = 2_500;
    let selection = select_old_groups(&data, &budget).expect("old complete groups");
    let recent: Vec<_> = data
        .messages
        .iter()
        .rev()
        .filter(|message| message.role == session::Role::Assistant)
        .take(2)
        .collect();
    assert!(!selection.ids.contains(&recent[0].id));
    assert!(selection.ids.contains(&recent[1].id));
    assert_eq!(data.pending(&run).len(), 1);
    Ok(())
}

#[test]
fn compacted_small_window_fits_another_complete_tool_group() -> anyhow::Result<()> {
    let (mut data, run, connection) = fixture();
    let budget = measure_request(
        &connection,
        &provider::request(
            &connection,
            build_messages(&data, &run, "", "", true, None),
            provider::ToolSet::Full,
        ),
    );
    let selection = select_old_groups(&data, &budget).expect("old complete groups");
    let mut next_group = data
        .messages
        .iter()
        .rev()
        .find(|message| message.role == session::Role::Assistant)
        .expect("recent group")
        .clone();
    assert!(!selection.ids.contains(&next_group.id));
    validate_and_commit(
        &mut data,
        &run,
        &selection,
        &summary("任务未完成；已读 sample.rs，下一步继续读取。", "stop"),
        &connection,
        "",
    )?;
    next_group.id = session::MessageId::new();
    next_group.step += 1;
    if let session::BlockContent::Tool {
        call_id, output_id, ..
    } = &mut next_group.blocks_mut()[0].content
    {
        *call_id = "next-call".into();
        *output_id = Some("next-output".into());
    }
    data.messages.push(next_group);
    let next_budget = measure_request(
        &connection,
        &provider::request(
            &connection,
            build_messages(&data, &run, "", "", true, None),
            provider::ToolSet::Full,
        ),
    );
    assert!(
        next_budget.input_tokens <= next_budget.trigger,
        "{next_budget:?}"
    );
    assert_eq!(data.pending(&run).len(), 1);
    Ok(())
}
fn estimated_recent_start(spans: &[ClosedSpan<'_>], budget: &RequestBudget) -> usize {
    let mut kept = 0;
    let keep_target = budget.recent_tokens(0).min(budget.trigger);
    for (index, span) in spans.iter().enumerate().rev() {
        let tokens = estimate_value(&json!(span.wire));
        if kept + tokens > keep_target {
            return index + 1;
        }
        kept += tokens;
    }
    0
}

fn select_old_groups(
    session: &session::Session,
    budget: &RequestBudget,
) -> Option<CompactionSelection> {
    let spans = closed_spans(session, None);
    select_range(
        session,
        &spans,
        estimated_recent_start(&spans, budget),
        false,
    )
}
