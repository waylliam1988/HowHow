//! Model-only projections. Original messages, file authority and delivery states stay untouched.
mod budget;
mod compaction;
mod encoding;
mod projection;
#[cfg(test)]
mod tests;

use crate::session;
pub use budget::{RequestBudget, TokenCounting, measure_request};
pub(crate) use budget::{estimate_value, has_images};
pub use compaction::{
    CompactionSelection, apply_measured_compaction, select_range, stage_summary, summary_request,
};
pub use projection::{build_messages, closed_spans, project_messages, reduce_old_outputs};
pub(crate) use projection::{current_instruction_message, omitted_instruction_message};
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CompactionAttempt {
    #[default]
    None,
    Running {
        run_id: session::RunId,
    },
    Committed {
        run_id: session::RunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary_id: Option<session::MessageId>,
        covered_messages: usize,
        #[serde(default)]
        input_before: usize,
        #[serde(default)]
        input_after: usize,
        #[serde(default)]
        trigger: usize,
    },
    Failed {
        run_id: session::RunId,
        reason: String,
    },
    Skipped {
        run_id: session::RunId,
        reason: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CompactionSchedule {
    #[default]
    Configured,
    AfterProgress {
        configured: usize,
        next_trigger: usize,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputReductions {
    pub reduced_output_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub stale_read_ids: std::collections::BTreeSet<String>,
}

impl OutputReductions {
    pub(crate) fn merge(&mut self, incoming: &Self) {
        for id in &incoming.reduced_output_ids {
            if !self.reduced_output_ids.contains(id) {
                self.reduced_output_ids.push(id.clone());
            }
        }
        self.stale_read_ids
            .extend(incoming.stale_read_ids.iter().cloned());
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextProjection {
    #[serde(flatten)]
    pub reductions: OutputReductions,
    #[serde(default)]
    pub checkpoints: Vec<ContextCheckpoint>,
    #[serde(default)]
    pub last_attempt: CompactionAttempt,
    #[serde(default)]
    pub schedule: CompactionSchedule,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCheckpoint {
    pub summary_id: session::MessageId,
    pub source_ids: Vec<session::MessageId>,
}
