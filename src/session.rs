//! Persisted conversation data. SessionHandle's mutex owns all delivery decisions.
use crate::errors::ErrorCode;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{Mutex, Notify, broadcast};
use tokio_util::sync::CancellationToken;

macro_rules! identifier {
    ($name:ident) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn new() -> Self {
                Self(uuid::Uuid::new_v4().to_string())
            }
        }
    };
}

identifier!(SessionId);
identifier!(RunId);
identifier!(MessageId);
identifier!(BlockId);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SteeringState {
    Pending,
    Included { step: u32 },
    Withdrawn,
    NotSent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunState {
    Preparing { step: u32 },
    Compacting { step: u32 },
    Requesting { step: u32 },
    ExecutingTools { call_id: String },
    Stopping,
    Finished { outcome: RunOutcome },
}

impl RunState {
    pub fn active(&self) -> bool {
        !matches!(self, Self::Finished { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolState {
    Preparing,
    Running,
    Ok,
    Error,
    Stopped,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolTiming {
    pub started_ms: u64,
    pub elapsed_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BlockContent {
    Text {
        text: String,
    },
    Reasoning {
        text: String,
    },
    Tool {
        call_id: String,
        name: String,
        arguments: String,
        state: ToolState,
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<Box<crate::files::ToolMetadata>>,
        output_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timing: Option<ToolTiming>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Block {
    pub id: BlockId,
    #[serde(flatten)]
    pub content: BlockContent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    Summary,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub id: MessageId,
    pub run_id: RunId,
    pub role: Role,
    pub blocks: Arc<Vec<Block>>,
    pub delivery: Option<SteeringState>,
    pub step: u32,
    pub finish_reason: Option<String>,
    #[serde(default)]
    pub created_ms: Option<u64>,
    #[serde(default)]
    pub usage: Option<Value>,
}

impl Message {
    pub fn blocks_mut(&mut self) -> &mut Vec<Block> {
        Arc::make_mut(&mut self.blocks)
    }

    pub fn same_revision(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.blocks, &other.blocks)
            && self.id == other.id
            && self.run_id == other.run_id
            && self.role == other.role
            && self.delivery == other.delivery
            && self.step == other.step
            && self.finish_reason == other.finish_reason
            && self.created_ms == other.created_ms
            && self.usage == other.usage
    }

    pub fn user(id: MessageId, run_id: RunId, text: String, steering: bool) -> Self {
        Self {
            id,
            run_id,
            role: Role::User,
            blocks: vec![Block {
                id: BlockId::new(),
                content: BlockContent::Text { text },
            }]
            .into(),
            delivery: steering.then_some(SteeringState::Pending),
            step: 0,
            finish_reason: None,
            created_ms: Some(now_millis()),
            usage: None,
        }
    }

    pub fn text(&self) -> String {
        self.blocks
            .iter()
            .filter_map(|block| match &block.content {
                BlockContent::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }

    pub fn included(&self) -> bool {
        matches!(self.delivery, None | Some(SteeringState::Included { .. }))
    }
}

pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Run {
    pub id: RunId,
    pub state: RunState,
    pub connection: crate::provider::Connection,
    #[serde(default)]
    pub vision_enabled: bool,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_failure: Option<crate::provider::ProviderFailure>,
    pub budget: Option<crate::context::RequestBudget>,
    #[serde(default)]
    pub files: Vec<crate::run_backup::FileChange>,
    #[serde(default)]
    pub undo: Option<crate::run_backup::UndoReport>,
    #[serde(default)]
    pub finished_ms: Option<u64>,
    #[serde(default)]
    pub final_message_id: Option<MessageId>,
}

impl Run {
    pub fn image_directory<'a>(
        &self,
        directory: &'a std::path::Path,
    ) -> Option<&'a std::path::Path> {
        self.vision_enabled.then_some(directory)
    }

    pub fn can_retry(&self) -> bool {
        matches!(
            self.state,
            RunState::Finished {
                outcome: RunOutcome::Failed
            }
        ) && self
            .provider_failure
            .is_some_and(crate::provider::ProviderFailure::can_retry)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Draft {
    pub text: String,
    /// IDs merged back into this draft; persisted with the text in one transaction.
    pub restored_ids: Vec<MessageId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectInstructions {
    pub root: Option<Arc<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovered_at: Option<MessageId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovered: Vec<crate::files::InstructionChange>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub title: String,
    #[serde(default)]
    pub navigation: crate::navigation::SessionNavigation,
    #[serde(default)]
    pub created_ms: u64,
    pub project: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_instructions: Option<ProjectInstructions>,
    #[serde(default)]
    pub model_selection: Option<crate::models::Selection>,
    pub messages: Vec<Message>,
    pub runs: Vec<Run>,
    pub draft: Draft,
    pub projection: crate::context::ContextProjection,
    pub read_references: Vec<crate::files::ReadReference>,
    #[serde(default)]
    pub commands: Vec<crate::approval::CommandRecord>,
    #[serde(default)]
    pub experience: crate::experience::Conversation,
    #[serde(skip)]
    pub permissions: crate::approval::PermissionMemory,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionStatus {
    Idle,
    Running { run_id: RunId },
    AwaitingApproval { run_id: RunId },
    Finished { run_id: RunId, outcome: RunOutcome },
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionSummary {
    pub id: SessionId,
    pub title: String,
    pub project: PathBuf,
    pub updated_ms: u64,
    pub blank: bool,
    pub status: SessionStatus,
    pub navigation: crate::navigation::SessionNavigation,
}

impl Session {
    pub fn new(project: PathBuf) -> Self {
        Self {
            id: SessionId::new(),
            title: "新对话".into(),
            navigation: crate::navigation::SessionNavigation::default(),
            created_ms: now_millis(),
            project,
            project_instructions: None,
            model_selection: None,
            messages: Vec::new(),
            runs: Vec::new(),
            draft: Draft::default(),
            projection: crate::context::ContextProjection::default(),
            read_references: Vec::new(),
            commands: Vec::new(),
            experience: crate::experience::Conversation::default(),
            permissions: crate::approval::PermissionMemory::default(),
        }
    }

    pub fn active_run(&self) -> Option<&Run> {
        self.runs.last().filter(|run| run.state.active())
    }

    pub fn instruction_changes<'a>(
        &'a self,
        message: &'a Message,
    ) -> impl Iterator<Item = &'a crate::files::InstructionChange> {
        self.project_instructions
            .iter()
            .filter(move |base| base.recovered_at.as_ref() == Some(&message.id))
            .flat_map(|base| &base.recovered)
            .chain(
                message
                    .blocks
                    .iter()
                    .filter_map(|block| match &block.content {
                        BlockContent::Tool {
                            state: ToolState::Ok,
                            metadata: Some(metadata),
                            ..
                        } => Some(&metadata.instruction_changes),
                        _ => None,
                    })
                    .flatten(),
            )
    }

    pub fn summary(&self) -> SessionSummary {
        let updated_ms = self
            .messages
            .iter()
            .filter(|message| message.role == Role::User)
            .filter_map(|message| message.created_ms)
            .max()
            .unwrap_or(self.created_ms);
        let status = match self.runs.last() {
            None => SessionStatus::Idle,
            Some(run)
                if self.commands.iter().any(|command| {
                    command.run_id == run.id
                        && command.state == crate::approval::CommandState::AwaitingApproval
                }) =>
            {
                SessionStatus::AwaitingApproval {
                    run_id: run.id.clone(),
                }
            }
            Some(run) => match &run.state {
                RunState::Finished { outcome } => SessionStatus::Finished {
                    run_id: run.id.clone(),
                    outcome: outcome.clone(),
                },
                _ => SessionStatus::Running {
                    run_id: run.id.clone(),
                },
            },
        };
        SessionSummary {
            id: self.id.clone(),
            title: self.title.clone(),
            project: self.project.clone(),
            updated_ms,
            blank: self.messages.is_empty() && self.draft.text.is_empty(),
            status,
            navigation: self.navigation.clone(),
        }
    }

    pub fn active_run_mut(&mut self, id: &RunId) -> anyhow::Result<&mut Run> {
        self.runs
            .last_mut()
            .filter(|run| run.id == *id && run.state.active())
            .ok_or_else(|| crate::errors::error(ErrorCode::RunEnded, "当前运行已结束"))
    }

    pub fn submit_steering(
        &mut self,
        run_id: &RunId,
        id: MessageId,
        text: String,
    ) -> anyhow::Result<Message> {
        // A retried submission returns the original record, including terminal delivery states.
        if let Some(message) = self.messages.iter().find(|message| message.id == id) {
            crate::errors::require(
                message.run_id == *run_id && message.text() == text,
                ErrorCode::MessageIdConflict,
                "消息 ID 已用于不同原文或运行",
            )?;
            return Ok(message.clone());
        }
        let run = self.active_run_mut(run_id)?;
        crate::errors::require(
            !matches!(run.state, RunState::Stopping),
            ErrorCode::Stopping,
            "输入保留在草稿",
        )?;
        let message = Message::user(id, run_id.clone(), text, true);
        self.messages.push(message.clone());
        Ok(message)
    }

    pub fn withdraw_steering(&mut self, run_id: &RunId, id: &MessageId) -> anyhow::Result<Message> {
        let message = self
            .messages
            .iter_mut()
            .find(|message| message.id == *id && message.run_id == *run_id)
            .ok_or_else(|| crate::errors::error(ErrorCode::NotFound, "没有此补充消息"))?;
        match message.delivery {
            Some(SteeringState::Pending) => message.delivery = Some(SteeringState::Withdrawn),
            Some(SteeringState::Withdrawn | SteeringState::NotSent) => {}
            Some(SteeringState::Included { .. }) | None => {
                return Err(crate::errors::error(
                    ErrorCode::AlreadyIncluded,
                    "已带入编码请求，无法撤回",
                ));
            }
        }
        Ok(message.clone())
    }

    pub fn pending(&self, run_id: &RunId) -> Vec<Message> {
        self.messages
            .iter()
            .filter(|message| {
                message.run_id == *run_id
                    && matches!(message.delivery, Some(SteeringState::Pending))
            })
            .cloned()
            .collect()
    }

    pub fn take_steering(&mut self, run_id: &RunId, step: u32) {
        for message in &mut self.messages {
            if message.run_id == *run_id && matches!(message.delivery, Some(SteeringState::Pending))
            {
                message.delivery = Some(SteeringState::Included { step });
                message.step = step;
            }
        }
    }

    pub fn finish(&mut self, run_id: &RunId, outcome: RunOutcome, error: Option<anyhow::Error>) {
        let time = now_millis();
        let interrupted = outcome == RunOutcome::Interrupted;
        if let Ok(run) = self.active_run_mut(run_id) {
            run.state = RunState::Finished { outcome };
            run.provider_failure = error
                .as_ref()
                .and_then(crate::provider::ProviderFailure::from_error);
            run.error = error.map(|error| format!("{error:#}"));
            run.finished_ms = Some(time);
        }
        for message in &mut self.messages {
            if message.run_id == *run_id && matches!(message.delivery, Some(SteeringState::Pending))
            {
                message.delivery = Some(SteeringState::NotSent);
            }
            if message.run_id != *run_id
                || !message.blocks.iter().any(|block| {
                    matches!(
                        &block.content,
                        BlockContent::Tool {
                            state: ToolState::Preparing | ToolState::Running,
                            ..
                        }
                    )
                })
            {
                continue;
            }
            for block in message.blocks_mut() {
                if let BlockContent::Tool { state, timing, .. } = &mut block.content
                    && matches!(state, ToolState::Preparing | ToolState::Running)
                {
                    *state = ToolState::Stopped;
                    if !interrupted && let Some(timing) = timing {
                        timing
                            .elapsed_ms
                            .get_or_insert(time.saturating_sub(timing.started_ms));
                    }
                }
            }
        }
        for command in &mut self.commands {
            if command.run_id == *run_id
                && !matches!(
                    command.state,
                    crate::approval::CommandState::Finished { .. }
                )
            {
                command.state = crate::approval::CommandState::Finished {
                    outcome: crate::approval::CommandOutcome::Interrupted,
                };
            }
        }
    }

    pub fn restore_to_draft(&mut self, id: &MessageId) -> anyhow::Result<Draft> {
        let message = self
            .messages
            .iter()
            .find(|message| message.id == *id)
            .ok_or_else(|| crate::errors::error(ErrorCode::NotFound, "消息不存在"))?;
        crate::errors::require(
            matches!(
                message.delivery,
                Some(SteeringState::Withdrawn | SteeringState::NotSent)
            ),
            ErrorCode::AlreadyIncluded,
            "只有撤回或未发送消息可恢复到草稿",
        )?;
        if !self.draft.restored_ids.contains(id) {
            let text = message.text();
            if !self.draft.text.is_empty() {
                self.draft.text.push_str("\n\n");
            }
            self.draft.text.push_str(&text);
            self.draft.restored_ids.push(id.clone());
        }
        Ok(self.draft.clone())
    }
}

pub struct SessionHandle {
    pub owner: Mutex<Session>,
    pub updates: broadcast::Sender<()>,
    pub cancellation: Mutex<Option<(RunId, CancellationToken)>>,
    pub command_decisions: Notify,
}

impl SessionHandle {
    pub fn new(session: Session) -> Self {
        let (updates, _) = broadcast::channel(32);
        Self {
            owner: Mutex::new(session),
            updates,
            cancellation: Mutex::new(None),
            command_decisions: Notify::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_orders_by_user_input_and_reports_explicit_run_state() {
        let (mut data, run_id) = running_session();
        data.created_ms = 100;
        assert_eq!(data.summary().updated_ms, 100);
        assert_eq!(
            data.summary().status,
            SessionStatus::Running {
                run_id: run_id.clone()
            }
        );
        let mut prompt = Message::user(MessageId::new(), run_id.clone(), "task".into(), false);
        prompt.created_ms = Some(200);
        data.messages.push(prompt);
        let mut steering = Message::user(MessageId::new(), run_id.clone(), "steer".into(), true);
        steering.created_ms = Some(300);
        data.messages.push(steering);
        assert_eq!(data.summary().updated_ms, 300);
        // Streamed text and completion time must not reorder the user's history.
        data.messages.push(Message {
            id: MessageId::new(),
            run_id: run_id.clone(),
            role: Role::Assistant,
            blocks: Vec::new().into(),
            delivery: None,
            step: 1,
            finish_reason: Some("stop".into()),
            created_ms: Some(900),
            usage: None,
        });
        assert_eq!(data.summary().updated_ms, 300);
        assert!(!data.summary().blank);
        data.finish(&run_id, RunOutcome::Completed, None);
        assert_eq!(data.summary().updated_ms, 300);
        assert_eq!(
            data.summary().status,
            SessionStatus::Finished {
                run_id,
                outcome: RunOutcome::Completed
            }
        );
        assert_eq!(
            Session::new(PathBuf::from("test")).summary().status,
            SessionStatus::Idle
        );
    }

    fn running_session() -> (Session, RunId) {
        let mut session = Session::new(PathBuf::from("test"));
        let run_id = RunId::new();
        session.runs.push(Run {
            id: run_id.clone(),
            state: RunState::Requesting { step: 1 },
            connection: crate::provider::Connection {
                api_key: None,
                base_url: "http://127.0.0.1:5001/v1".into(),
                model: "test".into(),
                context_capacity: 16384,
                max_output_tokens: 2048,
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
        (session, run_id)
    }

    #[test]
    fn withdrawal_first_is_idempotent_and_preserves_existing_draft() -> anyhow::Result<()> {
        let (mut session, run) = running_session();
        session.draft.text = "已有草稿".into();
        let id = MessageId::new();
        session.submit_steering(&run, id.clone(), "补充原文".into())?;
        session.withdraw_steering(&run, &id)?;
        session.withdraw_steering(&run, &id)?;
        session.take_steering(&run, 2);
        session.restore_to_draft(&id)?;
        session.restore_to_draft(&id)?;
        assert_eq!(session.draft.text, "已有草稿\n\n补充原文");
        session.finish(&run, RunOutcome::Interrupted, None);
        let retried = session.submit_steering(&run, id, "补充原文".into())?;
        assert_eq!(retried.delivery, Some(SteeringState::Withdrawn));
        Ok(())
    }

    #[test]
    fn included_first_cannot_be_withdrawn_or_requeued() -> anyhow::Result<()> {
        let (mut session, run) = running_session();
        let id = MessageId::new();
        session.submit_steering(&run, id.clone(), "原文".into())?;
        session.take_steering(&run, 2);
        assert!(session.withdraw_steering(&run, &id).is_err());
        session.finish(&run, RunOutcome::Failed, None);
        assert_eq!(
            session.messages[0].delivery,
            Some(SteeringState::Included { step: 2 })
        );
        assert!(session.restore_to_draft(&id).is_err());
        assert!(
            session
                .submit_steering(&run, MessageId::new(), "迟到".into())
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn unsent_draft_remains_a_visible_history_entry() {
        let mut session = Session::new(std::path::PathBuf::from("project"));
        assert!(session.summary().blank);
        session.draft.text = "尚未发送的原文".into();
        assert!(!session.summary().blank);
        assert!(session.messages.is_empty());
    }

    #[test]
    fn stop_preserves_only_still_pending_as_not_sent() -> anyhow::Result<()> {
        let (mut session, run) = running_session();
        let a = MessageId::new();
        let b = MessageId::new();
        session.submit_steering(&run, a.clone(), "撤回".into())?;
        session.submit_steering(&run, b, "保留".into())?;
        session.withdraw_steering(&run, &a)?;
        session.finish(&run, RunOutcome::Cancelled, None);
        assert_eq!(session.messages[0].delivery, Some(SteeringState::Withdrawn));
        assert_eq!(session.messages[1].delivery, Some(SteeringState::NotSent));
        Ok(())
    }

    #[tokio::test]
    async fn take_and_withdraw_have_exactly_one_serial_winner() -> anyhow::Result<()> {
        for _ in 0..40 {
            let (mut data, run_id) = running_session();
            let id = MessageId::new();
            data.submit_steering(&run_id, id.clone(), "race".into())?;
            let handle = std::sync::Arc::new(Mutex::new(data));
            let withdraw = {
                let handle = handle.clone();
                let run_id = run_id.clone();
                let id = id.clone();
                tokio::spawn(
                    async move { handle.lock().await.withdraw_steering(&run_id, &id).is_ok() },
                )
            };
            handle.lock().await.take_steering(&run_id, 2);
            let won = withdraw.await?;
            let owner = handle.lock().await;
            assert_eq!(
                owner.messages[0].delivery,
                if won {
                    Some(SteeringState::Withdrawn)
                } else {
                    Some(SteeringState::Included { step: 2 })
                }
            );
        }
        Ok(())
    }
}
