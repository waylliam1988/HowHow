use super::{HttpError, session_view};
use crate::{application::Application, session};
use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::json;
use std::sync::Arc;
pub(super) fn routes() -> Router<Arc<Application>> {
    Router::new().route("/api/sessions/{id}/export", get(export_session))
}
async fn export_session(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
) -> Result<Response, HttpError> {
    let owner = app.session(&id).await?.owner.lock().await.clone();
    let filename = format!("attachment; filename=\"howhow-{}.zip\"", owner.id.0);
    let handles: Vec<_> = app.sessions.read().await.values().cloned().collect();
    let mut children = std::collections::HashMap::<_, Vec<_>>::new();
    for handle in handles {
        let session = handle.owner.lock().await;
        if let Some(origin) = &session.experience.parent_task {
            children
                .entry(origin.session_id.clone())
                .or_default()
                .push(session.clone());
        }
    }
    let data = app.data_dir.clone();
    let file = tokio::task::spawn_blocking(move || write_session_archive(&data, owner, children))
        .await??;
    let stream = tokio_util::io::ReaderStream::new(tokio::fs::File::from_std(file));
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip"),
            (header::CONTENT_DISPOSITION, filename.as_str()),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}

fn write_session_archive(
    data: &std::path::Path,
    owner: session::Session,
    mut children: std::collections::HashMap<session::SessionId, Vec<session::Session>>,
) -> anyhow::Result<std::fs::File> {
    use std::io::{Seek, Write};
    let mut zip = zip::ZipWriter::new(tempfile::tempfile_in(data)?);
    let options = zip::write::SimpleFileOptions::default();
    let root = owner.id.clone();
    let mut pending = vec![owner];
    let mut exported = std::collections::HashSet::new();
    let mut media = std::collections::HashSet::new();
    while let Some(session) = pending.pop() {
        if !exported.insert(session.id.clone()) {
            continue;
        }
        if let Some(children) = children.remove(&session.id) {
            pending.extend(children);
        }
        let entry = if session.id == root {
            "session.jsonl".to_owned()
        } else {
            format!(
                "subagents/{}/session.jsonl",
                uuid::Uuid::parse_str(&session.id.0)?
            )
        };
        zip.start_file(entry, options)?;
        let mut metadata = session_view(&session::Session {
            messages: Vec::new(),
            ..session.clone()
        });
        metadata
            .as_object_mut()
            .expect("session object")
            .remove("messages");
        serde_json::to_writer(&mut zip, &json!({"type":"session","data":metadata}))?;
        zip.write_all(b"\n")?;
        for message in &session.messages {
            serde_json::to_writer(&mut zip, &json!({"type":"message","data":message}))?;
            zip.write_all(b"\n")?;
        }
        for attachment in &session.experience.attachments {
            if !session
                .experience
                .message_attachments
                .values()
                .any(|ids| ids.contains(&attachment.id))
                || !media.insert(attachment.id.clone())
            {
                continue;
            }
            let id = uuid::Uuid::parse_str(&attachment.id)?;
            let name = attachment.name.replace(['/', '\\', '\0'], "_");
            let name = if matches!(name.as_str(), "" | "." | "..") {
                "attachment"
            } else {
                &name
            };
            zip.start_file(format!("attachments/{id}/{name}"), options)?;
            let mut file = std::fs::File::open(&attachment.stored_path)?;
            std::io::copy(&mut file, &mut zip)?;
        }
    }
    let mut file = zip.finish()?;
    file.rewind()?;
    Ok(file)
}
