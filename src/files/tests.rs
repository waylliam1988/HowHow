use super::*;

#[test]
fn oversized_preview_is_bounded_and_grants_no_read_reference() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    std::fs::create_dir(root.join("docs"))?;
    std::fs::write(root.join("docs/AGENTS.md"), "Use UTF-8")?;
    let path = root.join("docs/big.txt");
    std::fs::write(&path, "中文\r\nsecond\n")?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_len(MAX_FILE_BYTES as u64 + 1)?;
    let preview = |offset| {
        execute(
            &root,
            &RunId::new(),
            ToolRequest::ReadFile(ReadRequest {
                path: "docs/big.txt".into(),
                offset,
                limit: 1,
            }),
            None,
            None,
        )
    };
    let result = preview(1)?;
    assert!(result.references.is_empty());
    assert_eq!(result.result["content"], "中文\r\n");
    assert_eq!(result.result["truncation"], "large_file");
    assert!(preview(2).is_err());
    assert!(read_bytes(&path).is_err());
    std::fs::File::create(&path)?.set_len(MAX_FILE_BYTES as u64 + 1)?;
    let error = preview(1).err().expect("binary preview");
    assert_eq!(error_result(&error)["error"]["code"], "BinaryFile");
    assert_eq!(result.metadata.instruction_paths, ["docs/AGENTS.md"]);
    assert_eq!(result.metadata.instruction_changes.len(), 1);
    assert!(result.result.get("instructions").is_none());
    Ok(())
}

#[test]
fn windows_device_names_include_superscript_digits() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    for prefix in ["com", "LpT"] {
        for digit in ['¹', '²', '³'] {
            for extension in ["", ".txt"] {
                let path = format!("{prefix}{digit}{extension}");
                let error = resolve_path(&root, &path).expect_err("reserved Windows name");
                assert_eq!(
                    error
                        .downcast_ref::<crate::errors::OperatorError>()
                        .map(|error| error.code),
                    Some(ErrorCode::InvalidPath)
                );
            }
        }
    }
    for path in ["com0.txt", "lpt10", "COM⁴"] {
        assert_eq!(resolve_path(&root, path)?, root.join(path));
    }
    Ok(())
}

#[test]
fn model_reads_use_grep_lines_and_preserve_original_bytes() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    let text = (1..=180)
        .map(|line| {
            if line == 92 {
                "pub fn measure_request() { /* 中文 */ }\r\n".to_owned()
            } else {
                format!("// 第 {line} 行\r\n")
            }
        })
        .collect::<String>();
    let text = format!("\u{feff}{text}");
    std::fs::write(root.join("context.rs"), text.as_bytes())?;
    let run = RunId::new();
    let search = search_files(
        &root,
        &serde_json::from_value(json!({"pattern":"pub fn measure_request"}))?,
        None,
    )?;
    assert_eq!(search["matches"][0]["line"], 92);
    let (page, reference) = read_file(
        &root,
        &run,
        &serde_json::from_value(json!({"path":"context.rs","offset":92,"limit":80}))?,
    )?;
    let content = page["content"].as_str().expect("content");
    assert!(content.starts_with("pub fn measure_request"));
    assert_eq!(content.lines().count(), 80);
    assert_eq!(page["range"]["start_line"], 92);
    assert_eq!(page["range"]["end_line"], 171);
    assert_eq!(page["next"]["offset"], 172);
    assert_eq!(
        content.as_bytes(),
        &text.as_bytes()[reference.start_byte..reference.end_byte]
    );
    assert!(content.ends_with("\r\n"));
    assert!(!reference.complete);
    let edit = MutationRequest::Edit(serde_json::from_value(
        json!({"path":"context.rs","replacements":[{"old_string":"// 第 1 行","new_string":"outside"}]}),
    )?);
    assert!(
        prepare_mutation(
            &root,
            &run,
            std::slice::from_ref(&reference),
            edit,
            Some(text.as_bytes().to_vec())
        )
        .is_err()
    );
    let (whole, full) = read_file(
        &root,
        &run,
        &serde_json::from_value(json!({"path":"context.rs"}))?,
    )?;
    assert_eq!(whole["content"], text);
    assert!(full.complete);
    std::fs::write(root.join("context.rs"), b"changed")?;
    assert!(
        mutation::authorized_ranges(
            std::slice::from_ref(&reference),
            &run,
            &reference.path,
            b"changed",
            false,
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn model_read_caps_keep_whole_lines_and_never_authorize_a_clipped_line() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    let run = RunId::new();
    std::fs::write(root.join("many"), "x\n".repeat(2001))?;
    let (page, reference) = read_file(
        &root,
        &run,
        &serde_json::from_value(json!({"path":"many"}))?,
    )?;
    assert_eq!(
        page["content"].as_str().expect("content").lines().count(),
        2000
    );
    assert_eq!(page["next"]["offset"], 2001);
    assert!(!reference.complete);
    let (tail, reference) = read_file(&root, &run, &serde_json::from_value(page["next"].clone())?)?;
    assert_eq!(tail["content"], "x\n");
    assert!(tail["next"].is_null());
    assert!(!reference.complete);
    let line = format!("{}\r\n", "中".repeat(1000));
    std::fs::write(root.join("bytes"), line.repeat(100))?;
    let (page, reference) = read_file(
        &root,
        &run,
        &serde_json::from_value(json!({"path":"bytes"}))?,
    )?;
    let content = page["content"].as_str().expect("content");
    assert!(content.len() <= 50 * 1024 && content.ends_with("\r\n"));
    assert_eq!(content.len() % line.len(), 0);
    assert_eq!(page["truncation"], "byte_limit");
    assert_eq!(page["next"]["offset"], content.lines().count() + 1);
    assert_eq!(reference.end_byte, content.len());
    std::fs::write(root.join("long"), "x".repeat(50 * 1024 + 1))?;
    let error = read_file(
        &root,
        &run,
        &serde_json::from_value(json!({"path":"long"}))?,
    )
    .expect_err("oversized line");
    assert_eq!(error_result(&error)["error"]["code"], "LineTooLong");
    for args in [
        json!({"path":"many","offset":0}),
        json!({"path":"many","limit":2001}),
        json!({"path":"many","offset":2002}),
    ] {
        assert!(read_file(&root, &run, &serde_json::from_value(args)?).is_err());
    }
    std::fs::write(root.join("empty"), b"")?;
    let (empty, reference) = read_file(
        &root,
        &run,
        &serde_json::from_value(json!({"path":"empty"}))?,
    )?;
    assert!(reference.complete && empty["next"].is_null());
    assert_eq!(empty["total_lines"], 0);
    Ok(())
}

fn glob_result(root: &Path, arguments: Value) -> anyhow::Result<Value> {
    let (request, _) = decode_tool_args("glob", &arguments.to_string())?;
    let execution = execute(root, &RunId::new(), request, None, None)?;
    assert!(
        execution.references.is_empty(),
        "discovery grants no read authority"
    );
    Ok(execution.result)
}

fn glob_entries(result: &Value) -> Vec<(&str, &str)> {
    result["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| {
            (
                entry["path"].as_str().expect("path"),
                entry["kind"].as_str().expect("kind"),
            )
        })
        .collect()
}

#[test]
fn glob_defaults_recursive_patterns_and_project_relative_paths() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    for path in [
        "src/模块 空格",
        "src/empty",
        ".github",
        ".git",
        "target",
        "node_modules",
        ".venv",
        "__pycache__",
    ] {
        std::fs::create_dir_all(root.join(path))?;
    }
    for path in [
        "src/a.rs",
        "src/模块 空格/b.rs",
        "src/UPPER.RS",
        ".github/ci.yml",
        "README.md",
        ".git/hidden.rs",
        "target/generated.rs",
        "node_modules/dependency.rs",
        ".venv/library.rs",
        "__pycache__/cached.rs",
    ] {
        std::fs::write(root.join(path), "中文内容")?;
    }
    let result = glob_result(&root, json!({}))?;
    assert_eq!(
        glob_entries(&result),
        vec![
            (".github", "directory"),
            ("README.md", "file"),
            ("src", "directory")
        ]
    );
    assert_eq!(result["complete"], true);
    assert_eq!(result["pattern"], "*");

    let children = glob_result(&root, json!({"path":"src"}))?;
    assert_eq!(
        glob_entries(&children),
        vec![
            ("src/UPPER.RS", "file"),
            ("src/a.rs", "file"),
            ("src/empty", "directory"),
            ("src/模块 空格", "directory")
        ]
    );
    assert_eq!(
        children["visited_entries"], 4,
        "* must not scan grandchildren"
    );
    assert_eq!(
        glob_entries(&glob_result(&root, json!({"pattern":"src"}))?),
        vec![("src", "directory")]
    );

    let descendants = glob_result(&root, json!({"pattern":"src/**"}))?;
    assert_eq!(
        glob_entries(&descendants),
        vec![
            ("src/UPPER.RS", "file"),
            ("src/a.rs", "file"),
            ("src/empty", "directory"),
            ("src/模块 空格", "directory"),
            ("src/模块 空格/b.rs", "file")
        ]
    );
    let recursive = glob_result(&root, json!({"pattern":"**/*.rs"}))?;
    assert_eq!(
        glob_entries(&recursive),
        vec![("src/a.rs", "file"), ("src/模块 空格/b.rs", "file")]
    );
    assert_eq!(
        recursive["complete"], true,
        "declared exclusions do not mean truncation"
    );
    let scoped = glob_result(&root, json!({"path":"src","pattern":"**/*.rs"}))?;
    assert_eq!(scoped["entries"], recursive["entries"]);
    assert_eq!(
        glob_result(&root, json!({"pattern":"src\\**\\*.rs"}))?["entries"],
        recursive["entries"]
    );
    for (path, _) in glob_entries(&scoped) {
        assert_eq!(
            read_file_bytes(
                &root,
                &RunId::new(),
                &ByteReadRequest {
                    path: path.into(),
                    offset: 0,
                    limit: 100
                }
            )?
            .0["content"],
            "中文内容"
        );
    }
    assert_eq!(
        glob_entries(&glob_result(&root, json!({"path":"target"}))?),
        vec![("target/generated.rs", "file")]
    );
    let empty = glob_result(&root, json!({"pattern":"**/*.absent"}))?;
    assert!(glob_entries(&empty).is_empty());
    assert_eq!(empty["complete"], true);
    assert_eq!(empty["next_action"], Value::Null);
    Ok(())
}

#[test]
fn glob_rejects_invalid_arguments_and_removes_old_protocol() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    std::fs::write(root.join("file.txt"), "")?;
    std::fs::create_dir(root.join("src"))?;
    for (alias, pattern) in [
        ("./**/*.txt", "**/*.txt"),
        ("src/", "src"),
        ("./src/", "src"),
    ] {
        assert_eq!(
            glob_result(&root, json!({"pattern":alias}))?,
            glob_result(&root, json!({"pattern":pattern}))?
        );
    }
    for pattern in [
        "",
        " ",
        "[",
        "../*.rs",
        "./",
        "src//",
        "././src",
        "src//*.rs",
        "/src/*",
        "C:\\src\\*",
    ] {
        let error = glob_result(&root, json!({"pattern":pattern})).expect_err(pattern);
        assert!(
            error.to_string().starts_with("InvalidPattern:"),
            "{pattern}: {error}"
        );
    }
    assert!(glob_result(&root, json!({"pattern":"a".repeat(4097)})).is_err());
    for path in [
        "../outside",
        "C:\\Windows",
        "\\\\server\\share",
        "missing",
        "file.txt",
    ] {
        assert!(glob_result(&root, json!({"path":path})).is_err(), "{path}");
    }
    for args in [
        json!({"limit":0}),
        json!({"limit":201}),
        json!({"offset":0}),
        json!({"pattern":null}),
    ] {
        assert!(glob_result(&root, args).is_err());
    }
    assert!(
        decode_tool_args("list_dir", "{}")
            .expect_err("removed tool")
            .to_string()
            .starts_with("UnknownTool:")
    );
    let schemas = tool_schemas();
    let functions: Vec<_> = schemas
        .as_array()
        .expect("schemas")
        .iter()
        .map(|tool| &tool["function"])
        .collect();
    assert!(!functions.iter().any(|tool| tool["name"] == "list_dir"));
    let schema = functions
        .iter()
        .find(|tool| tool["name"] == "glob")
        .expect("glob schema");
    assert!(schema["parameters"]["properties"].get("offset").is_none());
    Ok(())
}

#[test]
fn glob_reports_result_and_serialized_output_limits() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    for index in 0..105 {
        std::fs::write(root.join(format!("{index:03}-{}.txt", "汉".repeat(60))), "")?;
    }
    let limited = glob_result(&root, json!({"limit":2}))?;
    assert_eq!(limited["entries"].as_array().expect("entries").len(), 2);
    assert_eq!(limited["truncation"], json!(["result_limit"]));
    let bounded = glob_result(&root, json!({"limit":200}))?;
    assert_eq!(bounded["truncation"], json!(["output_limit"]));
    assert!(serde_json::to_vec(&bounded["entries"])?.len() <= 16 * 1024);
    assert_eq!(bounded["complete"], false);
    assert!(bounded["next_action"].is_string());
    assert!(bounded.get("next").is_none());
    Ok(())
}

#[test]
fn glob_bounds_scanning_even_without_matches() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    for index in 0..10_001 {
        std::fs::write(root.join(format!("{index}.txt")), "")?;
    }
    let result = glob_result(&root, json!({"pattern":"*.absent"}))?;
    assert!(glob_entries(&result).is_empty());
    assert_eq!(result["complete"], false);
    assert!(result["visited_entries"].as_u64().expect("visited") <= 10_000);
    assert!(
        result["truncation"]
            .as_array()
            .expect("truncation")
            .iter()
            .any(|reason| reason == "scan_limit" || reason == "time_limit")
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn glob_skips_directory_and_file_symlinks_without_losing_siblings() -> anyhow::Result<()> {
    let project = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let root = project.path().canonicalize()?;
    std::fs::write(outside.path().join("private.txt"), "outside")?;
    std::fs::write(root.join("before.txt"), "")?;
    std::os::windows::fs::symlink_dir(outside.path(), root.join("dir-link"))?;
    std::os::windows::fs::symlink_file(outside.path().join("private.txt"), root.join("file-link"))?;
    std::fs::create_dir(root.join("real"))?;
    std::fs::write(root.join("real/child.txt"), "")?;
    std::fs::write(root.join("after.txt"), "")?;
    assert_eq!(
        glob_entries(&glob_result(&root, json!({"pattern":"**"}))?),
        vec![
            ("after.txt", "file"),
            ("before.txt", "file"),
            ("real", "directory"),
            ("real/child.txt", "file")
        ]
    );
    assert!(glob_result(&root, json!({"path":"dir-link"})).is_err());
    Ok(())
}

#[cfg(windows)]
#[test]
fn junction_cannot_authorize_read_write_or_undo_outside_project() -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;

    let project = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let root = project.path().canonicalize()?;
    std::fs::write(outside.path().join("private.txt"), b"outside")?;
    let junction = project.path().join("linked");
    let output = std::process::Command::new("cmd.exe")
        .args(["/c", "mklink", "/J"])
        .arg(&junction)
        .arg(outside.path())
        .creation_flags(0x0800_0000)
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "cannot create test junction: {output:?}"
    );
    std::fs::write(root.join("before.txt"), "")?;
    std::fs::write(root.join("after.txt"), "")?;
    assert_eq!(
        glob_entries(&glob_result(&root, json!({"pattern":"**"}))?),
        vec![("after.txt", "file"), ("before.txt", "file")]
    );
    assert_eq!(
        glob_entries(&glob_result(&root, json!({}))?),
        vec![("after.txt", "file"), ("before.txt", "file")]
    );
    for path in ["linked", "linked/private.txt", "linked/new.txt"] {
        assert!(
            resolve_path(&root, path)
                .expect_err("junction")
                .to_string()
                .contains("LinkRejected")
        );
        assert!(crate::run_backup::current_bytes(&root, path).is_err());
    }
    let run = RunId::new();
    for (path, code) in [
        ("linked/private.txt", "LinkRejected"),
        ("linkd/private.txt", "NotFound"),
    ] {
        let request = ToolRequest::ReadFile(serde_json::from_value(json!({"path":path}))?);
        let error = execute(&root, &run, request, None, None)
            .err()
            .expect("unsafe or missing path");
        let result = error_result(&error);
        assert_eq!(result["error"]["code"], code);
        assert!(result["error"].get("candidates").is_none());
    }
    let search = search_files(
        &root,
        &serde_json::from_value(json!({"pattern":"outside"}))?,
        None,
    )?;
    assert_eq!(search["matches"], json!([]));
    assert_eq!(search["complete"], true);
    assert_eq!(search["skipped"]["link"], 1);
    assert_eq!(
        std::fs::read(outside.path().join("private.txt"))?,
        b"outside"
    );
    Ok(())
}

struct MutationFixture {
    _data: tempfile::TempDir,
    project: tempfile::TempDir,
    app: std::sync::Arc<crate::application::Application>,
    handle: crate::session::SessionHandle,
    run: RunId,
}

#[tokio::test]
async fn undo_does_not_hold_session_lock_while_waiting_for_project() -> anyhow::Result<()> {
    let fixture = MutationFixture::new().await?;
    let handle = std::sync::Arc::new(fixture.handle);
    handle.owner.lock().await.runs[0].state = crate::session::RunState::Finished {
        outcome: crate::session::RunOutcome::Completed,
    };

    // New-run admission acquires the project lock before the session lock.
    let projects = fixture.app.projects.lock().await;
    let undo = crate::run_backup::undo(fixture.app.clone(), handle.clone(), fixture.run);
    tokio::pin!(undo);
    assert!(futures_util::poll!(&mut undo).is_pending());
    assert!(
        handle.owner.try_lock().is_ok(),
        "Undo and new-run admission can wait on each other"
    );

    drop(projects);
    assert_eq!(
        undo.await?.outcome,
        crate::run_backup::UndoOutcome::Complete
    );
    Ok(())
}

impl MutationFixture {
    async fn new() -> anyhow::Result<Self> {
        let data = tempfile::tempdir()?;
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let app = crate::application::Application::open(
            crate::application::Options {
                native_picker: None,
                picker_initial: String::new(),
                port: 1,
                ui_dir: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui")),
                data_dir: Some(data.path().to_owned()),
                powershell: None,
            },
            None,
        )
        .await?;
        let mut session = crate::session::Session::new(root);
        let run = RunId::new();
        session.runs.push(crate::session::Run {
            id: run.clone(),
            state: crate::session::RunState::ExecutingTools {
                call_id: "test".into(),
            },
            connection: crate::provider::Connection {
                api_key: None,
                base_url: "http://127.0.0.1:1/v1".into(),
                model: "test".into(),
                context_capacity: 16384,
                max_output_tokens: 1024,
                context_capacity_detected: false,
                model_output_limit: None,
                service_version: None,
                vision: None,
                reasoning: Default::default(),
                protocol: Default::default(),
                retry: Default::default(),
                reasoning_capability: Default::default(),
            },
            error: None,
            provider_failure: None,
            vision_enabled: false,
            budget: None,
            files: Vec::new(),
            undo: None,
            finished_ms: None,
            final_message_id: None,
        });
        Ok(Self {
            _data: data,
            project,
            app,
            handle: crate::session::SessionHandle::new(session),
            run,
        })
    }

    async fn read(&self, path: &str, limit: usize) -> anyhow::Result<ReadReference> {
        let root = self.project.path().canonicalize()?;
        let (result, reference) = read_file_bytes(
            &root,
            &self.run,
            &ByteReadRequest {
                path: path.into(),
                offset: 0,
                limit,
            },
        )?;
        let mut owner = self.handle.owner.lock().await;
        crate::run_backup::observe_version(
            &mut owner.active_run_mut(&self.run)?.files,
            &reference.path,
            Some(&reference.version),
        );
        Ok(register_read_reference(
            &mut owner.read_references,
            reference,
            result["file_bytes"].as_u64().unwrap_or(0) as usize,
        ))
    }

    async fn edit(&self, path: &str, old: &str, new: &str) -> anyhow::Result<ToolExecution> {
        let reads = self.handle.owner.lock().await.read_references.clone();
        execute_mutation(
            &self.app,
            &self.handle,
            &self.run,
            reads.into(),
            MutationRequest::Edit(EditRequest {
                path: path.into(),
                content: None,
                replacements: Some(vec![crate::edit::Replacement {
                    old_string: old.into(),
                    new_string: new.into(),
                }]),
            }),
        )
        .await
    }
}

#[tokio::test]
async fn formatter_then_fresh_read_can_edit_in_same_run_but_never_regains_undo()
-> anyhow::Result<()> {
    let fixture = MutationFixture::new().await?;
    let path = fixture.project.path().join("a.rs");
    std::fs::write(&path, b"before\r\n")?;
    fixture.read("a.rs", 100).await?;
    fixture.edit("a.rs", "before", "first").await?;
    std::fs::write(&path, b"formatted\r\n")?;
    assert!(fixture.edit("a.rs", "formatted", "bad").await.is_err());
    fixture.read("a.rs", 100).await?;
    fixture.edit("a.rs", "formatted", "latest").await?;
    assert_eq!(std::fs::read(&path)?, b"latest\r\n");
    let mut owner = fixture.handle.owner.lock().await;
    let changes = &mut owner.active_run_mut(&fixture.run)?.files;
    assert_eq!(
        changes[0].eligibility,
        crate::run_backup::UndoEligibility::ExternallyModified
    );
    assert_eq!(
        crate::run_backup::load_snapshot(
            &fixture.app.backup_dir,
            &fixture.run,
            &changes[0].before
        )?,
        Some(b"before\r\n".to_vec())
    );
    let root = fixture.project.path().canonicalize()?;
    let report = crate::run_backup::restore_run(
        &root,
        &fixture.app.backup_dir,
        &fixture.run,
        changes,
        None,
    )?;
    assert_eq!(report.outcome, crate::run_backup::UndoOutcome::Conflict);
    assert_eq!(std::fs::read(&path)?, b"latest\r\n");
    Ok(())
}

#[tokio::test]
async fn partial_and_cross_run_references_never_allow_complete_overwrite() -> anyhow::Result<()> {
    let fixture = MutationFixture::new().await?;
    std::fs::write(fixture.project.path().join("a"), b"first second third")?;
    let reference = fixture.read("a", 5).await?;
    assert!(!reference.complete);
    let root = fixture.project.path().canonicalize()?;
    let request = MutationRequest::Edit(EditRequest {
        path: "a".into(),
        content: Some("overwrite".into()),
        replacements: None,
    });
    assert!(
        prepare_mutation(
            &root,
            &fixture.run,
            std::slice::from_ref(&reference),
            request,
            Some(b"first second third".to_vec())
        )
        .is_err()
    );
    assert!(fixture.edit("a", "third", "bad").await.is_err());
    assert!(
        mutation::authorized_ranges(
            std::slice::from_ref(&reference),
            &RunId::new(),
            "a",
            b"first second third",
            false,
        )
        .is_err()
    );
    assert!(fixture.handle.owner.lock().await.runs[0].files.is_empty());
    assert_eq!(std::fs::read(root.join("a"))?, b"first second third");
    Ok(())
}

#[test]
fn paged_complete_authority_never_combines_different_versions() {
    let run = RunId::new();
    let mut references = Vec::new();
    let first = ReadReference {
        run_id: run.clone(),
        path: "a".into(),
        version: version(b"first"),
        start_byte: 0,
        end_byte: 2,
        complete: false,
        source: ReadSource::Read,
    };
    register_read_reference(&mut references, first.clone(), 5);
    let second = ReadReference {
        start_byte: 2,
        end_byte: 5,
        version: version(b"other"),
        ..first.clone()
    };
    assert!(!register_read_reference(&mut references, second, 5).complete);
    let error = mutation::authorized_ranges(&references, &run, "a", b"first", false)
        .expect_err("latest read was of another version");
    assert_eq!(error_result(&error)["error"]["code"], "StaleRead");
    let second = ReadReference {
        start_byte: 2,
        end_byte: 5,
        ..first
    };
    let full = register_read_reference(&mut references, second, 5);
    assert!(full.complete);
    assert_eq!(full.start_byte..full.end_byte, 0..5);
}

#[tokio::test]
async fn create_delete_and_backup_failure_have_truthful_outcomes() -> anyhow::Result<()> {
    let fixture = MutationFixture::new().await?;
    let create = || {
        MutationRequest::Create(WriteRequest {
            path: "new.rs".into(),
            content: "新文件\r\n".into(),
        })
    };
    execute_mutation(
        &fixture.app,
        &fixture.handle,
        &fixture.run,
        Default::default(),
        create(),
    )
    .await?;
    assert!(
        execute_mutation(
            &fixture.app,
            &fixture.handle,
            &fixture.run,
            Default::default(),
            create()
        )
        .await
        .is_err()
    );
    let reference = fixture.read("new.rs", 100).await?;
    execute_mutation(
        &fixture.app,
        &fixture.handle,
        &fixture.run,
        vec![reference].into(),
        MutationRequest::Delete(DeleteRequest {
            path: "new.rs".into(),
        }),
    )
    .await?;
    assert!(!fixture.project.path().join("new.rs").exists());
    let blocked = MutationFixture::new().await?;
    std::fs::write(blocked.project.path().join("a"), b"before")?;
    std::fs::write(&blocked.app.backup_dir, b"not a directory")?;
    blocked.read("a", 100).await?;
    assert!(blocked.edit("a", "before", "after").await.is_err());
    assert_eq!(std::fs::read(blocked.project.path().join("a"))?, b"before");
    Ok(())
}

#[test]
fn mutation_aliases_are_finite_and_conflicts_are_rejected() {
    let request = r#"{"filePath":"a","edits":{"oldText":"x","newText":"y"}}"#;
    assert!(decode_tool_args("edit", request).is_ok());
    let (ToolRequest::Mutation(MutationRequest::Edit(edit)), repairs) =
        decode_tool_args("edit", r#"{"path":"a","old_string":"x","new_string":""}"#)
            .expect("normalize a top-level replacement")
    else {
        panic!("expected edit")
    };
    let replacements = edit.replacements.expect("one replacement");
    assert_eq!(replacements[0].old_string, "x");
    assert_eq!(replacements[0].new_string, "");
    assert!(matches!(
        repairs.as_slice(),
        [ArgumentRepair::SingleReplacement]
    ));
    for (request, code) in [
        (r#"{"path":"a","old_string":"x"}"#, "InvalidReplacement"),
        (
            r#"{"path":"a","old_string":"x","new_string":7}"#,
            "InvalidReplacement",
        ),
        (
            r#"{"path":"a","old_string":"x","new_string":"y","content":"z"}"#,
            "ArgumentConflict",
        ),
        (
            r#"{"path":"a","old_string":"x","new_string":"y","edits":[]}"#,
            "ArgumentConflict",
        ),
        (
            r#"{"path":"a","old_string":"x","new_string":"y","replacements":[]}"#,
            "ArgumentConflict",
        ),
    ] {
        assert_eq!(
            error_result(&decode_tool_args("edit", request).expect_err(request))["error"]["code"],
            code
        );
    }
    let request = r#"{"path":"a","replacements":"[{\"old_string\":\"x\",\"new_string\":\"y\"}]"}"#;
    assert!(decode_tool_args("edit", request).is_ok());
    assert!(decode_tool_args("edit", r#"{"path":"a","edits":[],"replacements":[]}"#).is_err());
    assert!(
        decode_tool_args(
            "edit",
            r#"{"path":"a","replacements":[{"oldText":"x","old_string":"y","new_string":"z"}]}"#
        )
        .is_err()
    );
}

#[test]
fn boundaries_paging_and_version() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    std::fs::write(root.join("中文.txt"), "\u{feff}第一行\r\n第二行\r\n")?;
    assert!(resolve_path(&root, "../outside").is_err());
    assert!(resolve_path(&root, "C:\\Windows").is_err());
    assert!(resolve_path(&root, "NUL.txt").is_err());
    let run = RunId::new();
    let request = ByteReadRequest {
        path: "中文.txt".into(),
        offset: 0,
        limit: 13,
    };
    let (page, reference) = read_file_bytes(&root, &run, &request)?;
    assert!(!reference.complete);
    assert_eq!(page["content"], "\u{feff}第一行\r");
    let request = ByteReadRequest {
        offset: reference.end_byte,
        limit: 100,
        ..request
    };
    let (_, second) = read_file_bytes(&root, &run, &request)?;
    assert_eq!(reference.version, second.version);
    std::fs::write(root.join("中文.txt"), "changed")?;
    let (_, changed) = read_file_bytes(
        &root,
        &run,
        &ByteReadRequest {
            offset: 0,
            ..request
        },
    )?;
    assert_ne!(changed.version, second.version);
    Ok(())
}

#[test]
fn decode_is_finite_and_search_does_not_hide_errors() -> anyhow::Result<()> {
    assert!(decode_tool_args("read_file", r#"{"filePath":"a","limit":"12"}"#).is_ok());
    assert!(decode_tool_args("read_file", r#"{"path":"a","filePath":"b"}"#).is_err());
    assert!(decode_tool_args("read_file", r#"{"path":"a","limit":true}"#).is_err());
    assert!(decode_tool_args("read_file", r#"{"path":"a","other":1}"#).is_err());
    assert!(decode_tool_args("read_file", r#"{"path":"a""#).is_err());
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    std::fs::write(root.join("a"), "[]\n命中\n命中\n")?;
    let request = serde_json::from_value(json!({"pattern":"[","limit":1}))?;
    let error =
        search_files(&root, &request, None).expect_err("default regex rejects an unclosed class");
    assert_eq!(error_result(&error)["error"]["code"], "InvalidRegex");
    assert!(error.to_string().contains("regex=false"));
    let literal = search_files(
        &root,
        &SearchRequest {
            regex: false,
            ..request
        },
        None,
    )?;
    assert_eq!(literal["matches"][0]["line"], 1);
    Ok(())
}

#[test]
fn search_distinguishes_filtered_entries_pagination_and_read_errors() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    std::fs::create_dir(root.join(".git"))?;
    std::fs::write(root.join(".git/ignored"), "hit")?;
    for index in 0..105 {
        std::fs::write(root.join(format!("image-{index}.bin")), b"\0\xff")?;
    }
    std::fs::write(root.join("sample"), "hit\nhit\n")?;
    let search = |args: Value| search_files(&root, &serde_json::from_value(args)?, None);
    let complete = search(json!({"pattern":"hit"}))?;
    assert_eq!(complete["complete"], true);
    assert_eq!(
        complete["matches"].as_array().expect("matches array").len(),
        2
    );
    assert_eq!(
        complete["skipped"],
        json!({"excluded_directory":1,"binary_or_non_utf8":105})
    );
    assert_eq!(search(json!({"pattern":"absent"}))?["complete"], true);
    let page = search(json!({"pattern":"hit","limit":1}))?;
    assert_eq!(page["complete"], false);
    assert_eq!(page["truncation"], "page_limit");
    let last = search(page["next"].clone())?;
    assert_eq!(last["matches"][0]["line"], 2);
    assert_eq!(last["complete"], true);
    assert!(last.get("next").is_none());
    let large = std::fs::File::create(root.join("too-large"))?;
    large.set_len(MAX_FILE_BYTES as u64 + 1)?;
    let incomplete = search(json!({"pattern":"hit","path":"too-large"}))?;
    assert_eq!(incomplete["complete"], false);
    assert_eq!(
        incomplete["errors"].as_array().expect("errors array").len(),
        1
    );
    Ok(())
}

#[test]
fn grep_options_inherit_project_ignores_and_merge_context() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    for path in ["src/hidden", "src/nested", ".github"] {
        std::fs::create_dir_all(root.join(path))?;
    }
    std::fs::write(
        root.join(".gitignore"),
        "\u{feff}/src/hidden/\n/src/generated.rs\n*.log\n",
    )?;
    std::fs::write(root.join("src/.gitignore"), "!keep.log\n!hidden/never.rs\n")?;
    std::fs::write(root.join("src/keep.log"), "a.B\n")?;
    std::fs::write(root.join("src/drop.log"), "a.B\n")?;
    std::fs::write(root.join("src/hidden/never.rs"), "A.B\n")?;
    std::fs::write(root.join("src/generated.rs"), "A.B\n")?;
    std::fs::write(root.join(".github/ci.rs"), "A.B\n")?;
    std::fs::write(
        root.join("src/nested/main.rs"),
        "A.B\r\nfirst\r\nA.B\r\nlast\r\nAxB\r\n",
    )?;
    let search = |args: Value| search_files(&root, &serde_json::from_value(args)?, None);

    let first = search(
        json!({"pattern":"a.b","regex":false,"ignore_case":true,"glob":"*.rs","context":1,"limit":1}),
    )?;
    assert_eq!(first["matches"][0]["path"], ".github/ci.rs");
    assert_eq!(first["next"]["ignore_case"], true);
    assert_eq!(first["next"]["context"], 1);
    assert_eq!(first["next"]["glob"], "*.rs");
    assert_eq!(first["next"]["offset"], 1);
    let mut next = first["next"].clone();
    next["limit"] = json!(2);
    let last = search(next)?;
    assert_eq!(last["matches"].as_array().expect("match rows").len(), 2);
    assert_eq!(last["matches"][0]["path"], "src/nested/main.rs");
    assert_eq!(last["complete"], true);
    let windows = last["context_windows"].as_array().expect("merged windows");
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["start_line"], 1);
    assert_eq!(windows[0]["end_line"], 4);
    assert_eq!(
        windows[0]["lines"],
        json!([
            {"line":2,"content":"first","line_truncated":false},
            {"line":4,"content":"last","line_truncated":false}
        ])
    );
    let scoped = search(
        json!({"path":"src","pattern":"a\\.b","regex":true,"ignore_case":true,"glob":"./nested/**/*.rs"}),
    )?;
    assert_eq!(
        scoped["matches"]
            .as_array()
            .expect("scoped match rows")
            .len(),
        2
    );
    let logs = search(json!({"path":"src","pattern":"a.B","glob":"*.log"}))?;
    assert_eq!(logs["matches"].as_array().expect("log rows").len(), 1);
    assert_eq!(logs["matches"][0]["path"], "src/keep.log");
    let explicit = search(json!({"path":"src/generated.rs","pattern":"A.B","glob":"*.rs"}))?;
    assert_eq!(explicit["matches"][0]["path"], "src/generated.rs");
    let ignored_scope = search(json!({"path":"src/hidden","pattern":"A.B"}))?;
    assert_eq!(ignored_scope["matches"], json!([]));
    let included =
        search(json!({"path":"src/hidden","pattern":"A.B","include_ignored":true,"limit":1}))?;
    assert_eq!(included["matches"][0]["path"], "src/hidden/never.rs");
    assert!(search(json!({"pattern":"A.B","glob":"../*.rs"})).is_err());
    assert!(search(json!({"pattern":"A.B","context":20})).is_ok());
    assert!(search(json!({"pattern":"A.B","context":21})).is_err());
    let (ToolRequest::Search(request), _) =
        decode_tool_args("grep", r#"{"pattern":"a","context":"2"}"#)?
    else {
        panic!("grep request")
    };
    assert_eq!(request.context, 2);
    Ok(())
}

#[test]
fn grep_page_budget_always_advances_and_never_returns_an_invalid_offset() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    let search = |args: Value| search_files(&root, &serde_json::from_value(args)?, None);
    let line = format!("needle {}\n", "🦀".repeat(500));
    std::fs::write(root.join("dense"), line.repeat(40))?;
    let mut page = search(
        json!({"path":"dense","pattern":"needle","limit":100,"context":1,
        "include_ignored":true}),
    )?;
    let mut lines = Vec::new();
    while !page["matches"].is_null() {
        assert!(page.to_string().len() <= MAX_PAGE_BYTES);
        lines.extend(
            page["matches"]
                .as_array()
                .expect("match rows")
                .iter()
                .map(|line| line["line"].as_u64().expect("line number")),
        );
        let Some(next) = page.get("next") else { break };
        assert_eq!(page["truncation"], "output_limit");
        assert_eq!(next["offset"], lines.len());
        assert_eq!(next["include_ignored"], true);
        page = search(next.clone())?;
    }
    assert_eq!(lines, (1..=40).collect::<Vec<_>>());
    let context_body = format!("needle\n{}", format!("{}\n", "🦀".repeat(500)).repeat(8)).repeat(9);
    std::fs::write(root.join("large-context"), context_body)?;
    let context = search(json!({"path":"large-context","pattern":"needle","context":5}))?;
    assert_eq!(context["complete"], true);
    assert_eq!(context["context_truncated"], true);
    assert!(
        context["context_windows"][0]["lines"]
            .as_array()
            .is_some_and(|lines| !lines.is_empty())
    );
    assert!(context.to_string().len() <= MAX_PAGE_BYTES);
    let oversized_query = "\u{1}".repeat(3000);
    std::fs::write(
        root.join("escaped"),
        format!("{oversized_query}\n").repeat(2),
    )?;
    let first = search(json!({"path":"escaped","pattern":oversized_query}))?;
    assert_eq!(first["matches"][0]["line"], 1);
    assert_eq!(first["next"]["offset"], 1);
    assert_eq!(search(first["next"].clone())?["matches"][0]["line"], 2);
    std::fs::write(root.join("many"), "x\n".repeat(100_002))?;
    let edge = search(json!({"path":"many","pattern":"x","offset":100_000,"limit":1}))?;
    assert_eq!(edge["matches"][0]["line"], 100_001);
    assert_eq!(edge["complete"], false);
    assert!(edge.get("next").is_none());
    assert!(
        edge["truncation"]
            .as_str()
            .is_some_and(|reason| reason.starts_with("offset_limit"))
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn grep_does_not_load_a_redirected_gitignore() -> anyhow::Result<()> {
    let project = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let root = project.path().canonicalize()?;
    std::fs::write(root.join("kept"), "marker\n")?;
    let rule = outside.path().join("outside-rules");
    std::fs::write(&rule, "kept\n")?;
    std::os::windows::fs::symlink_file(&rule, root.join(".gitignore"))?;
    let result = search_files(
        &root,
        &serde_json::from_value(json!({"pattern":"marker"}))?,
        None,
    )?;
    assert_eq!(result["matches"][0]["path"], "kept");
    assert_eq!(result["complete"], false);
    assert!(
        result["errors"][0]
            .as_str()
            .is_some_and(|error| error.contains("LinkRejected"))
    );
    Ok(())
}

#[test]
fn reparse_tags_distinguish_redirects_from_cloud_and_deduplication() {
    assert!(super::sandbox::is_redirecting_tag(0xA000000C));
    assert!(super::sandbox::is_redirecting_tag(0xA0000003));
    assert!(!super::sandbox::is_redirecting_tag(0x9000001A));
    assert!(!super::sandbox::is_redirecting_tag(0x9000101A));
    assert!(!super::sandbox::is_redirecting_tag(0x80000013));
}

#[test]
fn edit_diagnostics_locate_the_failed_replacement_with_bounded_context() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    let run = RunId::new();
    let mut source = format!("\u{feff}first\r\n{}", "padding\r\n".repeat(448));
    source.push_str("let actual_name = 1;\r\nrepeat_here\r\nrepeat_here\r\nend\r\n");
    std::fs::write(root.join("sample"), &source)?;
    let (_, reference) = read_file(
        &root,
        &run,
        &serde_json::from_value(json!({"path":"sample"}))?,
    )?;
    let failure = |replacements| -> anyhow::Result<Value> {
        let request = MutationRequest::Edit(serde_json::from_value(
            json!({"path":"sample","replacements":replacements}),
        )?);
        let error = prepare_mutation(
            &root,
            &run,
            std::slice::from_ref(&reference),
            request,
            Some(source.as_bytes().to_vec()),
        )
        .expect_err("invalid replacement");
        Ok(error_result(&error)["error"].clone())
    };
    let missing = failure(json!([
        {"old_string":"first","new_string":"first changed"},
        {"old_string":"let actual_name = 2;","new_string":"replacement"},
    ]))?;
    assert_eq!(missing["code"], "NotFound");
    assert_eq!(missing["replacement_index"], 1);
    assert_eq!(
        missing["next_action"]["arguments"],
        json!({"path":"sample","offset":448,"limit":5})
    );
    let context = missing["context"][0]["content"]
        .as_str()
        .expect("diagnostic excerpt");
    assert!(context.contains("let actual_name = 1;") && !context.contains("first"));
    let ambiguous = failure(json!([{"old_string":"repeat_here","new_string":"replacement"}]))?;
    assert_eq!(ambiguous["code"], "Ambiguous");
    assert_eq!(ambiguous["candidate_lines"], json!([451, 452]));
    assert_eq!(
        ambiguous["context"]
            .as_array()
            .expect("candidate excerpts")
            .len(),
        1
    );
    let absent =
        failure(json!([{"old_string":"nothing remotely similar","new_string":"replacement"}]))?;
    assert_eq!(absent["code"], "NotFound");
    assert!(absent.get("context").is_none() && absent.get("next_action").is_none());
    Ok(())
}

#[test]
fn multiline_edit_hint_accepts_half_the_probes_and_keeps_the_single_line_fallback()
-> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    let run = RunId::new();
    let source = format!(
        "{}fn actual_name() {{\n    return None;\n    let invoice_total = compute_total();\n    return invoice_total;\n}}\n",
        "    return None;\n".repeat(65)
    );
    std::fs::write(root.join("sample"), &source)?;
    let (_, reference) = read_file(
        &root,
        &run,
        &serde_json::from_value(json!({"path":"sample"}))?,
    )?;
    let fail = |old: &str| -> anyhow::Result<Value> {
        let request = MutationRequest::Edit(serde_json::from_value(json!({
            "path":"sample","replacements":[{"old_string":old,"new_string":"replacement"}]
        }))?);
        let error = prepare_mutation(
            &root,
            &run,
            std::slice::from_ref(&reference),
            request,
            Some(source.as_bytes().to_vec()),
        )
        .expect_err("no exact match");
        Ok(error_result(&error)["error"].clone())
    };
    let voted = fail(
        "unrelated first line\n    return None;\n    let invoice_total = compute_total();\n    return invoice_total;\n    extra bogus identifier();",
    )?;
    assert_eq!(voted["next_action"]["arguments"]["offset"], 64);
    assert!(
        voted["context"][0]["content"]
            .as_str()
            .expect("voted context")
            .contains("return invoice_total")
    );
    let fallback = fail("fn actual_name() {;\n    wrong line")?;
    assert_eq!(fallback["next_action"]["arguments"]["offset"], 64);
    Ok(())
}

#[test]
fn edit_diagnostics_do_not_echo_unread_lines_or_detect_unread_new_text() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    let run = RunId::new();
    let source = "header\nlet token = source_value;\nprivate line not yet read\n";
    std::fs::write(root.join("sample"), source)?;
    let fail = |limit, old, new| -> anyhow::Result<Value> {
        let (_, reference) = read_file(
            &root,
            &run,
            &serde_json::from_value(json!({"path":"sample","limit":limit}))?,
        )?;
        let request = MutationRequest::Edit(serde_json::from_value(json!({
            "path":"sample","replacements":[{"old_string":old,"new_string":new}]
        }))?);
        let error = prepare_mutation(
            &root,
            &run,
            &[reference],
            request,
            Some(source.as_bytes().to_vec()),
        )
        .expect_err("no exact match");
        Ok(error_result(&error)["error"].clone())
    };
    let known = fail(2, "let token = wrong_value;", "let token = source_value;")?;
    assert_eq!(known["code"], "NotFound");
    assert!(known["hint"].is_string());
    assert!(
        known["context"][0]["content"]
            .as_str()
            .expect("authorized excerpt")
            .contains("source_value")
    );
    assert_eq!(known["context"][0]["end_line"], 2);
    let unknown = fail(1, "let token = wrong_value;", "let token = source_value;")?;
    assert!(unknown.get("hint").is_none());
    assert_eq!(unknown["context"][0]["content"], "header");
    assert!(unknown["next_action"].is_object());
    Ok(())
}

#[tokio::test]
async fn create_hints_at_the_first_missing_parent_without_touching_disk() -> anyhow::Result<()> {
    let fixture = MutationFixture::new().await?;
    let project = fixture.project.path();
    std::fs::create_dir_all(project.join("src/components"))?;
    std::fs::create_dir(project.join("src/WidgetsPanel"))?;
    std::fs::write(project.join("src/blocker"), "file")?;
    for (path, hint) in [
        ("src/componets/ui/a.rs", "相近的现有目录：src/components"),
        ("src/Componets/ui/a.rs", "相近的现有目录：src/components"),
        (
            "src/widgetspanl/ui/a.rs",
            "相近的现有目录：src/WidgetsPanel",
        ),
        ("src/blocker/ui/a.rs", "src/blocker 是文件"),
        ("src/unique-name/a.rs", "父目录 src/unique-name 不存在"),
    ] {
        let result = execute_mutation(
            &fixture.app,
            &fixture.handle,
            &fixture.run,
            Vec::new().into(),
            MutationRequest::Create(WriteRequest {
                path: path.into(),
                content: "a".into(),
            }),
        )
        .await;
        let error = error_result(&result.err().expect("missing parent"));
        assert_eq!(error["error"]["code"], "ParentMissing", "{error}");
        assert!(
            error["error"]["message"]
                .as_str()
                .expect("parent hint")
                .contains(hint),
            "{error}"
        );
        assert!(!project.join(path).exists());
    }
    assert!(!project.join("src/componets").exists());
    Ok(())
}

#[test]
fn protected_data_dir_canonicalizes_uncanonical_mixed_case_paths_and_fails_closed()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let raw_root = temp.path();
    let root = raw_root.canonicalize()?;
    std::fs::create_dir_all(root.join("runtime-data/backups"))?;
    std::fs::create_dir_all(root.join("runtime-data-extra"))?;
    std::fs::write(root.join("runtime-data/backups/secret.txt"), "NEEDLE")?;
    std::fs::write(root.join("runtime-data-extra/public.txt"), "NEEDLE")?;

    // Pass uncanonicalized root and differently-cased data_dir spelling on Windows.
    let data_name = if cfg!(windows) {
        "RUNTIME-DATA"
    } else {
        "runtime-data"
    };
    let mixed_case = raw_root.join(data_name);
    let protected =
        ProtectedDataDir::overlap(raw_root, &mixed_case)?.expect("overlapping data dir");

    let glob = glob_paths(
        &root,
        &serde_json::from_value(json!({"pattern": "**/*.txt"}))?,
        Some(&protected),
    )?;
    assert_eq!(
        glob_entries(&glob),
        vec![("runtime-data-extra/public.txt", "file")]
    );
    assert_eq!(glob["skipped"]["app_data"], 1);

    let search = search_files(
        &root,
        &serde_json::from_value(json!({"pattern": "NEEDLE"}))?,
        Some(&protected),
    )?;
    let paths: Vec<_> = search["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .map(|item| item["path"].as_str().expect("path"))
        .collect();
    assert_eq!(paths, vec!["runtime-data-extra/public.txt"]);
    assert_eq!(search["complete"], true);

    let direct = execute(
        &root,
        &RunId::new(),
        ToolRequest::ReadFile(ReadRequest {
            path: format!("{data_name}/backups/secret.txt"),
            offset: 1,
            limit: 20,
        }),
        None,
        Some(&protected),
    )
    .err()
    .expect("direct read must be rejected");
    assert_eq!(
        error_result(&direct)["error"]["code"],
        "ProtectedDataDirectory"
    );

    // Missing data_dir must fail closed rather than silently disabling protection.
    assert!(ProtectedDataDir::overlap(raw_root, &raw_root.join("missing-data")).is_err());
    Ok(())
}
