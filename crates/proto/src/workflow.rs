//! Lightweight workflows: where a task stands in a skill-driven procedure.
//!
//! A workflow here is **behaviour in a skill, state in a thin machine layer**
//! (issue #46, ADR 0021). The procedure — how to implement, how to review, how
//! to fix — is written in a bundled skill markdown the bot reads; the engine
//! keeps only what an LLM is bad at remembering across restarts:
//!
//! - the stage the task is in ([`WorkflowRun::stage`]),
//! - how many times each loop edge was traversed ([`WorkflowRun::loops`]), so a
//!   restart never resets a fix round,
//! - the acceptance criteria frozen at the start ([`WorkflowRun::criteria`]),
//!   which no later call may rewrite.
//!
//! There is no YAML compiler and no transition-graph validation: the bot
//! decides the next stage by following the skill, and the engine validates the
//! *writes* (a stage that exists, a run that is not finished, loop counts that
//! only go up, criteria that stay frozen). The long-term design stays issue
//! #43; this row is what carries over to it.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// One stage transition the run took, kept as the audit trail a person (and a
/// later sidepane) reads: where it came from, what edge it crossed, and what
/// the bot said about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStep {
    /// The stage it left (`None` for the entry stage).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub to: String,
    /// The loop edge it crossed, when the transition was a loop traversal
    /// (`review-fix`, `fix-review`). This is the key [`WorkflowRun::loops`]
    /// counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<String>,
    /// The bot's own line about why it moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub at: DateTime<Utc>,
}

/// A task's position in a workflow, as the durable ledger keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRun {
    /// The row's id (`workflow-…`).
    pub id: String,
    /// The task the run belongs to. A task in this slice is the chat that
    /// walks it (`chat:<chatId>` when nobody named one), so the identity is
    /// stable across restarts without a task entity of its own.
    pub task_id: String,
    /// The harness session walking the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    /// The bundled workflow's id (`development`).
    pub workflow: String,
    /// Where the run stands now.
    pub stage: String,
    /// The acceptance criteria, frozen when the run started. Never rewritten:
    /// the engine refuses a later write, which is the whole point of freezing
    /// them at the start.
    #[serde(default)]
    pub criteria: Vec<String>,
    /// When the criteria were frozen (`None` while a run started without them
    /// waits for [`WorkflowRun::criteria`] to be written once).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub criteria_frozen_at: Option<DateTime<Utc>>,
    /// Traversals per loop edge, monotonic: a restart finds the count it had,
    /// and nothing in the engine ever decrements one.
    #[serde(default)]
    pub loops: BTreeMap<String, u32>,
    /// Stage transitions, oldest first, bounded.
    #[serde(default)]
    pub history: Vec<WorkflowStep>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl WorkflowRun {
    /// How many times `edge` was traversed.
    pub fn loop_count(&self, edge: &str) -> u32 {
        self.loops.get(edge).copied().unwrap_or(0)
    }

    /// Whether the criteria are frozen (a started run that named none is not,
    /// until the first `set` freezes them).
    pub fn criteria_frozen(&self) -> bool {
        self.criteria_frozen_at.is_some()
    }

    /// Whether this task id is the one the engine derives for `chat`.
    pub fn task_of(chat_id: &str) -> String {
        format!("chat:{chat_id}")
    }

    /// One line for a log or a list: `implement · review-fix ×2`.
    pub fn summary(&self) -> String {
        let mut line = self.stage.clone();
        if !self.loops.is_empty() {
            let loops: Vec<String> = self
                .loops
                .iter()
                .map(|(edge, count)| format!("{edge} ×{count}"))
                .collect();
            line.push_str(" · ");
            line.push_str(&loops.join(", "));
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> WorkflowRun {
        let now = Utc::now();
        WorkflowRun {
            id: "workflow-1".into(),
            task_id: "chat:ada-thread".into(),
            chat_id: Some("ada-thread".into()),
            workflow: "development".into(),
            stage: "implement".into(),
            criteria: vec!["tests pass".into()],
            criteria_frozen_at: Some(now),
            loops: BTreeMap::new(),
            history: vec![WorkflowStep {
                from: None,
                to: "implement".into(),
                edge: None,
                note: None,
                at: now,
            }],
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn a_run_round_trips_through_json_and_counts_its_loops() {
        let mut row = row();
        row.loops.insert("review-fix".into(), 2);
        let bytes = serde_json::to_vec(&row).unwrap();
        let back: WorkflowRun = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back, row);
        assert_eq!(back.loop_count("review-fix"), 2);
        assert_eq!(back.loop_count("fix-review"), 0);
        assert!(back.criteria_frozen());
        assert_eq!(back.summary(), "implement · review-fix ×2");
    }

    #[test]
    fn a_task_the_caller_did_not_name_is_its_chat() {
        assert_eq!(WorkflowRun::task_of("c1"), "chat:c1");
    }
}
