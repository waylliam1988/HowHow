//! Request inspection keeps prompt snapshots out of the chat event stream.
use crate::errors::ErrorCode;
use crate::{application::Application, http::ApiResult, provider, session};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Instant};

pub struct Request {
    pub session: session::SessionId,
    pub id: session::MessageId,
    pub run: session::RunId,
    pub started_ms: u64,
    pub kind: &'static str,
    pub input_tokens: usize,
    pub input: Value,
}

impl Request {
    pub fn new(
        session: session::SessionId,
        id: session::MessageId,
        run: session::RunId,
        kind: &'static str,
        input_tokens: usize,
        request: &Value,
    ) -> Self {
        let mut input = request.clone();
        if let Some(messages) = input["messages"].as_array_mut() {
            for message in messages {
                if let Some(parts) = message["content"].as_array_mut() {
                    for part in parts.iter_mut().filter(|part| part["type"] == "image_url") {
                        *part = json!({"type":"image_url","image_url":{"url":"[图片内容]" }});
                    }
                }
            }
        }
        Self {
            session,
            id,
            run,
            started_ms: session::now_millis(),
            kind,
            input_tokens,
            input,
        }
    }
}

pub async fn settle(
    app: &Application,
    session: &session::SessionId,
    id: &session::MessageId,
    started: Instant,
    outcome: &anyhow::Result<provider::Generation>,
    summary: bool,
    timing: &provider::Timing,
) {
    let mut result = match outcome {
        Ok(value) => {
            json!({"status":"completed","finish_reason":value.finish_reason,"usage":value.usage,
            "output":summary.then(|| value.text())})
        }
        Err(error) => {
            let message = error.to_string();
            let (status, text) = match message.split_once(": ") {
                Some(("Cancelled", text)) => ("cancelled", text),
                Some((_, text)) => ("failed", text),
                None => ("failed", message.as_str()),
            };
            json!({"status":status,"error":text})
        }
    };
    result["timing"] = json!(timing);
    if let Err(error) = app
        .store
        .finish_model_request(
            session.0.clone(),
            id.0.clone(),
            started.elapsed().as_millis() as u64,
            result,
        )
        .await
    {
        eprintln!("保存请求结果失败：{error:#}");
    }
}

#[derive(Default, Serialize)]
pub struct Performance {
    pub turns: usize,
    pub steps: u64,
    pub model_ms: u64,
    pub tool_ms: u64,
    pub first_token_ms: u64,
    pub first_token_steps: u64,
    pub decode_ms: u64,
    pub decode_tokens: u64,
    pub uncached_input: u64,
    pub cached_input: u64,
    pub cache_write: u64,
    pub output: u64,
    pub metered_input: u64,
    pub metered_hits: u64,
    pub unmetered_input: u64,
}

impl Performance {
    pub fn record(&mut self, elapsed: Option<u64>, usage: &Value, timing: &Value) {
        self.steps += 1;
        self.model_ms += elapsed.unwrap_or_default();
        if let Some(first) = timing["first_token_ms"].as_u64() {
            self.first_token_ms += first;
            self.first_token_steps += 1;
        }
        let output = usage["completion_tokens"].as_u64().unwrap_or_default();
        if let Some(decode) = timing["decode_ms"]
            .as_u64()
            .filter(|time| *time > 0 && output > 0)
        {
            self.decode_ms += decode;
            self.decode_tokens += output;
        }
        self.output += output;
        let cache_read = usage["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .or_else(|| usage["prompt_cache_hit_tokens"].as_u64())
            .or_else(|| usage["cached_tokens"].as_u64());
        let cached = cache_read.unwrap_or_default();
        let written = usage["cache_creation_input_tokens"]
            .as_u64()
            .or_else(|| usage["prompt_tokens_details"]["cache_write_tokens"].as_u64())
            .unwrap_or_default();
        let prompt = usage["prompt_tokens"].as_u64();
        let uncached = match usage["prompt_cache_miss_tokens"].as_u64() {
            Some(misses) => misses,
            None if usage.get("cached_tokens").is_some()
                || usage.get("cache_creation_input_tokens").is_some()
                || usage.get("prompt_tokens_uncached").is_some() =>
            {
                prompt.unwrap_or_default()
            }
            None => prompt
                .unwrap_or_default()
                .saturating_sub(cached.saturating_add(written)),
        };
        self.uncached_input += uncached;
        self.cached_input += cached;
        self.cache_write += written;
        if cache_read.is_some() && (prompt.is_some() || usage["prompt_cache_miss_tokens"].is_u64())
        {
            self.metered_input += uncached + cached + written;
            self.metered_hits += cached;
        } else {
            self.unmetered_input += uncached;
        }
    }
}

async fn performance(State(app): State<Arc<Application>>, Path(id): Path<String>) -> ApiResult {
    let handle = app.session(&id).await?;
    let tool_ms = {
        let owner = handle.owner.lock().await;
        owner
            .messages
            .iter()
            .flat_map(|message| message.blocks.iter())
            .filter_map(|block| match &block.content {
                session::BlockContent::Tool {
                    timing: Some(timing),
                    ..
                } => timing.elapsed_ms,
                _ => None,
            })
            .sum()
    };
    Ok(Json(json!(app.store.performance(id, tool_ms).await?)))
}

pub fn routes() -> Router<Arc<Application>> {
    Router::new()
        .route("/api/sessions/{session}/performance", get(performance))
        .route("/api/sessions/{session}/trajectory", get(list))
        .route("/api/sessions/{session}/trajectory/search", get(search))
        .route("/api/sessions/{session}/trajectory/{id}", get(detail))
        .route(
            "/api/sessions/{session}/trajectory-record/{id}",
            get(record_detail),
        )
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    offset: usize,
    before: Option<String>,
}

async fn list(
    State(app): State<Arc<Application>>,
    Path(session): Path<String>,
    Query(page): Query<Page>,
) -> ApiResult {
    const PAGE_SIZE: usize = 50;
    let handle = app.session(&session).await?;
    let has_newer_page = page.before.is_some() || page.offset > 0;
    let mut rows = app
        .store
        .model_requests(
            session,
            page.offset.saturating_sub(1),
            PAGE_SIZE + 1 + usize::from(has_newer_page),
            page.before,
        )
        .await?;
    let newer_start = if has_newer_page && !rows.is_empty() {
        rows.remove(0)["started_ms"].as_u64()
    } else {
        None
    };
    let next = (rows.len() > PAGE_SIZE).then(|| page.offset + PAGE_SIZE);
    let older_start = rows
        .get(PAGE_SIZE)
        .and_then(|row| row["started_ms"].as_u64());
    rows.truncate(PAGE_SIZE);
    let owner = handle.owner.lock().await;
    for row in &mut rows {
        if row["status"].is_null() {
            row["status"] = json!(if owner
                .active_run()
                .is_some_and(|run| row["run_id"] == run.id.0)
            {
                "running"
            } else {
                "interrupted"
            });
        }
    }
    for row in &mut rows {
        row["step"] = json!(
            owner
                .messages
                .iter()
                .find(|message| row["id"] == message.id.0)
                .map(|message| message.step)
        );
    }
    let mut request_by_id = HashMap::new();
    let mut events = vec![Vec::new(); rows.len()];
    let mut standalone = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if let Some(id) = row["id"].as_str() {
            request_by_id.insert(id, index);
        }
    }
    let assistant_by_step: HashMap<_, _> = owner
        .messages
        .iter()
        .filter(|message| message.role == session::Role::Assistant)
        .map(|message| ((&message.run_id, message.step), message))
        .collect();
    for message in &owner.messages {
        if !message.included() {
            continue;
        }
        let delivery = match message.delivery {
            Some(session::SteeringState::Included { step }) => {
                assistant_by_step.get(&(&message.run_id, step)).copied()
            }
            _ => None,
        };
        let started_ms = delivery
            .and_then(|assistant| assistant.created_ms)
            .or(message.created_ms);
        let in_page = match started_ms {
            Some(created) => {
                older_start.is_none_or(|older| created > older)
                    && newer_start.is_none_or(|newer| created <= newer)
            }
            None => older_start.is_none(),
        };
        let index = request_by_id
            .get(message.id.0.as_str())
            .copied()
            .or_else(|| request_by_id.get(delivery?.id.0.as_str()).copied())
            .or_else(|| {
                if message.role != session::Role::User || delivery.is_some() || !in_page {
                    return None;
                }
                let created = message.created_ms?;
                rows.iter().rposition(|row| {
                    row["run_id"] == message.run_id.0
                        && row["kind"] == "coding"
                        && row["started_ms"]
                            .as_u64()
                            .is_some_and(|start| created <= start)
                })
            });
        let target = match index {
            Some(index) => &mut events[index],
            None if in_page && (!has_newer_page || !rows.is_empty()) => &mut standalone,
            None => continue,
        };
        let attachments: Vec<_> = owner
            .experience
            .message_attachments
            .get(&message.id.0)
            .into_iter()
            .flatten()
            .filter_map(|id| {
                owner
                    .experience
                    .attachments
                    .iter()
                    .find(|file| file.id == *id)
            })
            .map(|file| json!({"id":file.id,"name":file.name,"mime":file.mime,"bytes":file.bytes}))
            .collect();
        for (position, block) in message.blocks.iter().enumerate() {
            let (kind, preview, state, timing) = match &block.content {
                session::BlockContent::Text { text } => ("text", text.as_str(), None, None),
                session::BlockContent::Reasoning { text } => {
                    ("reasoning", text.as_str(), None, None)
                }
                session::BlockContent::Tool {
                    name,
                    state,
                    timing,
                    ..
                } => ("tool", name.as_str(), Some(state), timing.as_ref()),
            };
            if preview.trim().is_empty() && (position != 0 || attachments.is_empty()) {
                continue;
            }
            target.push(json!({
                "id":block.id, "message_id":message.id, "run_id":message.run_id, "role":message.role, "kind":kind,
                "started_ms":timing.map(|value| value.started_ms).or(started_ms),
                "elapsed_ms":timing.and_then(|value| value.elapsed_ms),
                "preview":preview.chars().take(256).collect::<String>(),
                "state":state, "attachments": if position == 0 { &attachments[..] } else { &[] },
            }));
        }
    }
    for (row, events) in rows.iter_mut().zip(events) {
        row["events"] = json!(events);
    }
    let earlier = next.and_then(|_| rows.last().and_then(|row| row["id"].as_str()));
    Ok(Json(
        json!({"requests":rows,"standalone":standalone,"next":next,"earlier":earlier}),
    ))
}

#[derive(Deserialize)]
struct Search {
    q: String,
}

async fn search(
    State(app): State<Arc<Application>>,
    Path(session): Path<String>,
    Query(search): Query<Search>,
) -> ApiResult {
    let needle = search.q.trim().to_lowercase();
    crate::errors::require(
        !needle.is_empty() && needle.len() <= 512,
        ErrorCode::InvalidSearch,
        "查询长度无效",
    )?;
    let handle = app.session(&session).await?;
    let snapshot = handle.owner.lock().await.clone();
    let requests = app.store.matching_requests(session, needle.clone()).await?;
    let records = tokio::task::spawn_blocking(move || {
        let contains = |text: &str| text.to_lowercase().contains(&needle);
        let mut ids = Vec::new();
        for message in snapshot
            .messages
            .iter()
            .filter(|message| message.included())
        {
            let attachment = snapshot
                .experience
                .message_attachments
                .get(&message.id.0)
                .is_some_and(|files| {
                    snapshot
                        .experience
                        .attachments
                        .iter()
                        .any(|file| files.contains(&file.id) && contains(&file.name))
                });
            for (index, block) in message.blocks.iter().enumerate() {
                let matched = match &block.content {
                    session::BlockContent::Text { text }
                    | session::BlockContent::Reasoning { text } => contains(text),
                    session::BlockContent::Tool {
                        name,
                        arguments,
                        result,
                        ..
                    } => {
                        contains(name)
                            || contains(arguments)
                            || result
                                .as_ref()
                                .is_some_and(|value| contains(&value.to_string()))
                    }
                };
                if matched || index == 0 && attachment {
                    ids.push(block.id.clone());
                }
            }
        }
        ids
    })
    .await?;
    Ok(Json(json!({"requests":requests,"records":records})))
}

async fn record_detail(
    State(app): State<Arc<Application>>,
    Path((session, id)): Path<(String, String)>,
) -> ApiResult {
    let handle = app.session(&session).await?;
    let owner = handle.owner.lock().await;
    let block = owner
        .messages
        .iter()
        .find_map(|message| message.blocks.iter().find(|block| block.id.0 == id))
        .ok_or_else(|| crate::errors::error(ErrorCode::NotFound, "这条轨迹记录已不可用。"))?;
    Ok(Json(json!(block)))
}

async fn detail(
    State(app): State<Arc<Application>>,
    Path((session, id)): Path<(String, String)>,
) -> ApiResult {
    let handle = app.session(&session).await?;
    let mut entry = app
        .store
        .model_request(session, id.clone())
        .await?
        .ok_or_else(|| crate::errors::error(ErrorCode::NotFound, "这条模型请求没有记录。"))?;
    let owner = handle.owner.lock().await;
    if let Some(message) = owner.messages.iter().find(|message| message.id.0 == id) {
        entry["output"] = json!(message.blocks);
        entry["commands"] = json!(
            owner
                .commands
                .iter()
                .filter(|command| {
                    message.blocks.iter().any(|block| {
                        command.run_id == message.run_id
                            && matches!(&block.content,
                session::BlockContent::Tool { call_id, .. } if *call_id == command.call_id)
                    })
                })
                .collect::<Vec<_>>()
        );
        entry["attachments"] = json!(owner.messages.iter()
            .filter(|input| input.run_id == message.run_id && input.role == session::Role::User
                && match input.delivery {
                    Some(session::SteeringState::Included { step }) => step == message.step,
                    None => message.step == 1,
                    _ => false,
                })
            .flat_map(|input| owner.experience.message_attachments.get(&input.id.0).into_iter().flatten())
            .filter_map(|id| owner.experience.attachments.iter().find(|file| file.id == *id))
            .map(|file| json!({"id":file.id,"name":file.name,"mime":file.mime,"bytes":file.bytes}))
            .collect::<Vec<_>>());
    }
    Ok(Json(entry))
}

#[cfg(test)]
mod performance_tests {
    use super::*;

    #[test]
    fn cache_accounting_distinguishes_zero_missing_and_disjoint_buckets() {
        let mut stats = Performance::default();
        stats.record(
            Some(52),
            &json!({"prompt_tokens":40,"completion_tokens":6}),
            &Value::Null,
        );
        assert_eq!((stats.metered_input, stats.unmetered_input), (0, 40));
        stats.record(
            Some(70),
            &json!({"prompt_tokens":100,"prompt_tokens_details":{"cached_tokens":0}}),
            &Value::Null,
        );
        assert_eq!((stats.metered_input, stats.metered_hits), (100, 0));
        stats.record(Some(82), &json!({"prompt_tokens":20,"cached_tokens":40,"cache_creation_input_tokens":10,"completion_tokens":12}), &json!({"first_token_ms":30,"decode_ms":40}));
        assert_eq!(
            (stats.metered_input, stats.metered_hits, stats.cache_write),
            (170, 40, 10)
        );
        assert_eq!((stats.decode_ms, stats.decode_tokens), (40, 12));
    }
}
