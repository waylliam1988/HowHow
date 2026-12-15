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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReductionKind {
    Output,
    StaleRead,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextProjection {
    pub reductions: std::collections::BTreeMap<String, ReductionKind>,
    pub checkpoints: Vec<ContextCheckpoint>,
    pub last_attempt: CompactionAttempt,
    pub schedule: CompactionSchedule,
}

impl ContextProjection {
    pub(crate) fn merge_reductions(
        &mut self,
        incoming: &std::collections::BTreeMap<String, ReductionKind>,
    ) {
        for (id, &kind) in incoming {
            if kind == ReductionKind::StaleRead {
                self.reductions.insert(id.clone(), kind);
            } else {
                self.reductions.entry(id.clone()).or_insert(kind);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCheckpoint {
    pub summary_id: session::MessageId,
    pub source_ids: Vec<session::MessageId>,
}
