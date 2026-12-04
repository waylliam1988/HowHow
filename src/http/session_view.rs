use crate::session;
use serde::Deserialize;

use serde_json::{Value, json};
use std::borrow::Cow;
use std::sync::Arc;

pub(super) fn public_message(message: &session::Message) -> Cow<'_, session::Message> {
    if !message.blocks.iter().any(|block| matches!(&block.content,
        session::BlockContent::Tool { metadata: Some(metadata), .. } if !metadata.instruction_changes.is_empty()))
    {
        return Cow::Borrowed(message);
    }
    let mut public = message.clone();
    for block in public.blocks_mut() {
        if let session::BlockContent::Tool { metadata, .. } = &mut block.content
            && let Some(value) = metadata
        {
            value.instruction_changes.clear();
            if value.is_empty() {
                *metadata = None;
            }
        }
    }
    Cow::Owned(public)
}

pub(crate) fn session_view(session: &session::Session) -> Value {
    // Never serialize large private context bodies just to discard them afterward.
    let mut public = session.clone();
    public.project_instructions = None;
    for message in &mut public.messages {
        if let Cow::Owned(sanitized) = public_message(message) {
            *message = sanitized;
        }
    }
    for file in &mut public.experience.attachments {
        file.text = Arc::from("");
        file.stored_path.clear();
        file.model_image = None;
    }
    let mut value = json!(public);
    if let Some(items) = value["experience"]["attachments"].as_array_mut() {
        for item in items {
            if let Some(fields) = item.as_object_mut() {
                fields.remove("stored_path");
                fields.remove("text");
            }
        }
    }
    value["summary"] = json!(session.summary());
    value["model_name"] = json!(
        session
            .model_selection
            .as_ref()
            .map(|selection| crate::models::short_name(&selection.model))
    );
    value["permissions"] = json!(session.permissions.entries);
    value["retry_run"] = json!(
        session
            .runs
            .last()
            .filter(|run| run.can_retry())
            .map(|run| &run.id)
    );
    value
}

#[derive(Default, Deserialize)]
pub(super) struct HistoryQuery {
    from: Option<usize>,
    before: Option<usize>,
    turns: Option<usize>,
    #[serde(default)]
    pub(super) command_deltas: bool,
}

impl HistoryQuery {
    pub(super) fn from_offset(offset: usize) -> Self {
        Self {
            from: Some(offset),
            ..Self::default()
        }
    }

    pub(super) fn range(&self, session: &session::Session) -> std::ops::Range<usize> {
        let messages = &session.messages;
        let end = self.before.unwrap_or(messages.len()).min(messages.len());
        if let Some(from) = self.from {
            return from.min(end)..end;
        }
        let Some(turns) = self.turns else {
            return 0..end;
        };
        let mut previous = None;
        let mut count = 0;
        let start = (0..end).rev().find(|&index| {
            let run = &messages[index].run_id;
            if previous != Some(run) {
                count += 1;
                previous = Some(run);
            }
            count > turns.clamp(1, 100)
        });
        start.map_or(0, |index| index + 1)..end
    }

    pub(super) fn paged(&self) -> bool {
        self.from.is_some() || self.before.is_some() || self.turns.is_some()
    }
}

pub(super) fn history_view(owner: &session::Session, query: &HistoryQuery) -> Value {
    if !query.paged() {
        return session_view(owner);
    }
    let range = query.range(owner);
    let mut page = owner.clone();
    page.messages = owner.messages[range.clone()].to_vec();
    let mut view = session_view(&page);
    view["summary"] = json!(owner.summary());
    view["history_offset"] = json!(range.start);
    // Older rows only expose the text needed to identify a turn in the navigator.
    if query.before.is_none() {
        let mut turns = serde_json::Map::new();
        for message in &owner.messages[..range.start] {
            let entry = turns
                .entry(message.run_id.0.clone())
                .or_insert_with(|| json!({}));
            let key = match message.role {
                session::Role::User if message.delivery.is_none() => "prompt",
                session::Role::Assistant if message.finish_reason.as_deref() == Some("stop") => {
                    "response"
                }
                _ => continue,
            };
            entry[key] = json!(message.text().chars().take(512).collect::<String>());
        }
        view["turn_outline"] = Value::Object(turns);
    }
    view
}
