//! Command decisions and service-lifetime exact permissions, serialized by the session owner.
use crate::errors::ErrorCode;

use crate::session;
use crate::shell::ShellSpec;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommandId(pub String);

impl CommandId {
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandBinding {
    pub project: PathBuf,
    pub session_id: session::SessionId,
    pub command: String,
    pub cwd: PathBuf,
    pub shell: ShellSpec,
    #[serde(default)]
    pub mode: CommandMode,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandMode {
    #[default]
    Noninteractive,
    Interactive,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    AllowOnce,
    AllowSessionExactCommand,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommandOutcome {
    Exited { code: Option<i32> },
    Denied,
    SpawnFailed { message: String },
    Failed { message: String },
    TimedOut,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommandState {
    AwaitingApproval,
    Launching,
    Running { pid: u32 },
    Finished { outcome: CommandOutcome },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputProgress {
    pub received_bytes: u64,
    pub saved_bytes: u64,
    pub tail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_head: Option<String>,
    pub stderr_tail: String,
    pub truncated: bool,
    pub encoding_loss: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRecord {
    pub id: CommandId,
    pub run_id: session::RunId,
    pub call_id: String,
    pub output_id: String,
    pub binding: CommandBinding,
    pub state: CommandState,
    pub decision: Option<Decision>,
    pub permission_source: Option<CommandId>,
    pub output: OutputProgress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_id: Option<String>,
}

impl CommandRecord {
    pub(crate) fn exit_code(&self) -> Option<i32> {
        match self.state {
            CommandState::Finished {
                outcome: CommandOutcome::Exited { code },
            } => code,
            _ => None,
        }
    }
}

impl CommandRecord {
    pub fn succeeded(&self) -> bool {
        matches!(
            self.state,
            CommandState::Finished {
                outcome: CommandOutcome::Exited { code: Some(0) }
            }
        )
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ExactPermission {
    pub command_id: CommandId,
    pub binding: CommandBinding,
}

#[derive(Clone, Debug, Default)]
pub struct PermissionMemory {
    pub entries: Vec<ExactPermission>,
}

impl PermissionMemory {
    pub fn evaluate(&self, binding: &CommandBinding) -> Option<CommandId> {
        self.entries
            .iter()
            .find(|entry| entry.binding == *binding)
            .map(|entry| entry.command_id.clone())
    }

    fn remember(&mut self, command: &CommandRecord) {
        if self.evaluate(&command.binding).is_none() {
            self.entries.push(ExactPermission {
                command_id: command.id.clone(),
                binding: command.binding.clone(),
            });
        }
    }

    pub fn revoke(&mut self, binding: &CommandBinding) {
        self.entries.retain(|entry| entry.binding != *binding);
    }
}

pub fn apply_decision(
    owner: &mut session::Session,
    id: &CommandId,
    decision: Decision,
) -> anyhow::Result<CommandRecord> {
    let command = owner
        .commands
        .iter()
        .find(|command| command.id == *id)
        .ok_or_else(|| crate::errors::error(ErrorCode::CommandNotFound, "CommandNotFound"))?;
    if command.state != CommandState::AwaitingApproval {
        return Ok(command.clone());
    }
    crate::errors::require(
        owner.active_run().is_some_and(|run| {
            run.id == command.run_id && !matches!(run.state, session::RunState::Stopping)
        }),
        ErrorCode::CommandConflict,
        "运行已停止，不能批准",
    )?;
    let command = owner
        .commands
        .iter_mut()
        .find(|command| command.id == *id)
        .expect("checked command");
    command.decision = Some(decision.clone());
    command.state = match decision {
        Decision::Deny => CommandState::Finished {
            outcome: CommandOutcome::Denied,
        },
        Decision::AllowOnce | Decision::AllowSessionExactCommand => CommandState::Launching,
    };
    let result = command.clone();
    if decision == Decision::AllowSessionExactCommand {
        owner.permissions.remember(&result);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn binding() -> CommandBinding {
        CommandBinding {
            project: PathBuf::from("project"),
            session_id: session::SessionId::new(),
            command: "Write-Output '中文'\nexit 0".into(),
            cwd: PathBuf::from("project"),
            mode: CommandMode::Noninteractive,
            shell: ShellSpec {
                executable: PathBuf::from("powershell.exe"),
                version: "5.1".into(),
            },
        }
    }

    #[test]
    fn exact_permission_matches_all_binding_fields_and_can_be_revoked() {
        let binding = binding();
        let id = CommandId::new();
        let mut memory = PermissionMemory {
            entries: vec![ExactPermission {
                command_id: id.clone(),
                binding: binding.clone(),
            }],
        };
        assert_eq!(memory.evaluate(&binding), Some(id));
        for changed in [
            CommandBinding {
                command: format!("{} ", binding.command),
                ..binding.clone()
            },
            CommandBinding {
                cwd: PathBuf::from("another"),
                ..binding.clone()
            },
            CommandBinding {
                project: PathBuf::from("another"),
                ..binding.clone()
            },
            CommandBinding {
                session_id: session::SessionId::new(),
                ..binding.clone()
            },
            CommandBinding {
                shell: ShellSpec {
                    executable: PathBuf::from("pwsh.exe"),
                    version: "7".into(),
                },
                ..binding.clone()
            },
        ] {
            assert_eq!(memory.evaluate(&changed), None);
        }
        memory.revoke(&binding);
        assert!(memory.entries.is_empty());
    }

    #[test]
    fn duplicate_decisions_do_not_reopen_or_replace_the_first_decision() -> anyhow::Result<()> {
        let mut owner = session::Session::new(PathBuf::from("project"));
        let run = session::RunId::new();
        owner.runs.push(session::Run {
            id: run.clone(),
            state: session::RunState::ExecutingTools {
                call_id: "one".into(),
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
        let id = CommandId::new();
        owner.commands.push(CommandRecord {
            terminal_id: None,
            id: id.clone(),
            run_id: run,
            call_id: "one".into(),
            output_id: "output".into(),
            binding: binding(),
            state: CommandState::AwaitingApproval,
            decision: None,
            permission_source: None,
            output: OutputProgress::default(),
        });
        let first = apply_decision(&mut owner, &id, Decision::AllowSessionExactCommand)?;
        let duplicate = apply_decision(&mut owner, &id, Decision::Deny)?;
        assert_eq!(first.state, CommandState::Launching);
        assert_eq!(duplicate.state, CommandState::Launching);
        assert_eq!(duplicate.decision, Some(Decision::AllowSessionExactCommand));
        assert_eq!(owner.permissions.entries.len(), 1);
        let saved = serde_json::to_string(&owner)?;
        assert!(!saved.contains("permissions"));
        let loaded: session::Session = serde_json::from_str(&saved)?;
        assert!(loaded.permissions.entries.is_empty());
        Ok(())
    }
}
