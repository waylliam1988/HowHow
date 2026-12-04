use super::config;
use crate::run_backup::{self as backup, Confirmation, UndoEligibility, UndoOutcome};
use crate::session::{RunId, Session};
use crate::{files, store::Store};
use proptest::prelude::*;
use std::path::Path;

fn install(path: &Path, bytes: Option<&[u8]>) -> std::io::Result<()> {
    match bytes {
        Some(bytes) => std::fs::write(path, bytes),
        None => match std::fs::remove_file(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        },
    }
}

proptest! {
    #![proptest_config(config(256))]
    #[test]
    fn real_disk_mutations_restore_original_or_leave_known_external_changes(
        initial in proptest::option::of(prop::collection::vec(any::<u8>(), 0..12)),
        actions in prop::collection::vec((any::<bool>(), proptest::option::of(prop::collection::vec(any::<u8>(), 0..12))), 1..10),
    ) {
        let project = tempfile::tempdir()?;
        let data = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let path = root.join("item.txt");
        let run = RunId::new();
        let mut changes = Vec::new();
        install(&path, initial.as_deref())?;
        let mut disk = initial.clone();
        let mut last_confirmed = None;
        let mut known_external = false;
        for (index, (external, mut next)) in actions.into_iter().enumerate() {
            if external && index > 0 {
                if next == disk { next = Some(vec![42; 15]); }
                install(&path, next.as_deref())?;
                disk = next;
                continue;
            }
            if last_confirmed.is_some() {
                known_external |= last_confirmed.as_ref().expect("tool payload") != &disk;
                backup::observe_version(&mut changes, "item.txt", disk.as_deref().map(files::version).as_ref());
            }
            backup::capture_before(data.path(), &run, &mut changes, "item.txt", disk.as_deref()).expect("capture");
            prop_assert_eq!(changes.len(), 1);
            prop_assert_eq!(backup::load_snapshot(data.path(), &run, &changes[0].before).expect("first snapshot"), initial.clone());
            install(&path, next.as_deref())?;
            disk = next;
            backup::record_tool_after(data.path(), &run, &mut changes[0], disk.as_deref()).expect("confirm");
            last_confirmed = Some(disk.clone());
            prop_assert_eq!(changes[0].eligibility == UndoEligibility::ExternallyModified, known_external);
        }
        let report = backup::restore_run(&root, data.path(), &run, &mut changes).expect("undo");
        let actual = backup::current_bytes(&root,"item.txt").expect("read after Undo");
        let final_tool = last_confirmed.expect("at least one tool operation");
        let conflict = known_external || (disk != final_tool && disk != initial);
        if conflict {
            prop_assert_eq!(report.outcome, UndoOutcome::Conflict);
            prop_assert_eq!(actual, disk);
        } else {
            prop_assert_eq!(report.outcome, UndoOutcome::Complete);
            prop_assert_eq!(&actual, &initial);
            let repeat = backup::restore_run(&root, data.path(), &run, &mut changes).expect("retry Undo");
            prop_assert_eq!(repeat.outcome, UndoOutcome::Complete);
            prop_assert_eq!(backup::current_bytes(&root,"item.txt").expect("retry disk"), initial);
        }
    }
}

#[tokio::test]
async fn persisted_unknown_blocks_undo_at_every_mutation_boundary() -> anyhow::Result<()> {
    for stop in 0..=4 {
        let project = tempfile::tempdir()?;
        let data = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let file = root.join("item.txt");
        let database = data.path().join("howhow.sqlite3");
        install(&file, Some(b"original"))?;
        let mut session = Session::new(root.clone());
        let run = RunId::new();
        session.runs.push(crate::session::Run {
            id: run.clone(),
            state: crate::session::RunState::Finished {
                outcome: crate::session::RunOutcome::Completed,
            },
            connection: serde_json::from_value(serde_json::json!({
                "base_url":"http://127.0.0.1:1/v1","model":"test","context_capacity":32768,
                "max_output_tokens":2048
            }))?,
            error: None,
            provider_failure: None,
            vision_enabled: false,
            budget: None,
            files: Vec::new(),
            undo: None,
            finished_ms: None,
            final_message_id: None,
        });
        let store = Store::open(&database).await?;
        store.save(&session).await?;
        backup::capture_before(
            data.path(),
            &run,
            &mut session.runs[0].files,
            "item.txt",
            Some(b"original"),
        )?;
        if stop >= 1 {
            store.save(&session).await?;
        }
        if stop >= 2 {
            files::atomic_write_path(&file, b"written", false)?;
        }
        if stop >= 3 {
            backup::record_tool_after(
                data.path(),
                &run,
                &mut session.runs[0].files[0],
                Some(b"written"),
            )?;
        }
        if stop == 4 {
            store.save(&session).await?;
        }
        drop(store);
        let mut recovered = Store::open(&database)
            .await?
            .load()
            .await?
            .pop()
            .expect("saved session");
        let changes = &mut recovered.runs[0].files;
        if stop == 0 {
            assert!(changes.is_empty());
            assert_eq!(std::fs::read(&file)?, b"original");
            continue;
        }
        assert_eq!(
            backup::load_snapshot(data.path(), &run, &changes[0].before)?.as_deref(),
            Some(b"original".as_slice())
        );
        assert_eq!(
            changes[0].confirmation,
            if stop == 4 {
                Confirmation::Confirmed
            } else {
                Confirmation::Unknown
            }
        );
        let report = backup::restore_run(&root, data.path(), &run, changes)?;
        assert_eq!(
            report.outcome,
            if stop == 4 {
                UndoOutcome::Complete
            } else {
                UndoOutcome::Conflict
            }
        );
        let expected: &[u8] = if matches!(stop, 2 | 3) {
            b"written"
        } else {
            b"original"
        };
        assert_eq!(
            std::fs::read(&file)?,
            expected,
            "stopped after boundary {stop}"
        );
    }
    Ok(())
}
