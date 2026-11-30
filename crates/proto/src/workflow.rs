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
//!   which no later call may rewrite,
//! - the deliverables each stage handed over ([`WorkflowArtifact`]) and the
//!   judgment a stage's completion had to pass ([`WorkflowVerdict`], issue #87).
//!
//! There is no YAML compiler and no transition-graph validation: the bot
//! decides the next stage by following the skill, and the engine validates the
//! *writes* (a stage that exists, a run that is not finished, loop counts that
//! only go up, criteria that stay frozen, a stage's declared deliverables
//! present, a judged stage carrying a verdict from a context that is not the
//! one that did the work). The long-term design stays issue #43; this row is
//! what carries over to it.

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
    /// The judgment the move was made on, when the stage it left was judged:
    /// the id of the [`WorkflowVerdict`] this step consumed (issue #87). A
    /// verdict is spent by the move it allowed, so the next time the run
    /// enters that stage it needs a fresh one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    pub at: DateTime<Utc>,
}

/// One deliverable a stage declared in its contract and the work context handed
/// over: the content is a file in the run's own directory, and this row is the
/// ledger's record of it — so a restart, a compaction or the judging context
/// reads the same thing without the producing turn re-narrating it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowArtifact {
    /// The contract name it satisfies (`implementation-report`).
    pub name: String,
    /// The stage that produced it.
    pub stage: String,
    /// Which visit to that stage produced it: a loop revisits `review`/`fix`,
    /// and the second round's report is its own, not a rewrite of the first.
    #[serde(default = "one_visit")]
    pub visit: u32,
    /// One line about what it holds, as the producing context wrote it.
    #[serde(default)]
    pub summary: String,
    /// Where the content lives, relative to the profile's `workflow-artifacts`
    /// directory: durable, run-scoped, and outside any worktree.
    pub file: String,
    #[serde(default)]
    pub bytes: u64,
    /// The context that produced it (the chat doing the work) — never the one
    /// that judges it.
    pub author: String,
    pub at: DateTime<Utc>,
}

/// What a judgment decided. The machine records the decision; it does not make
/// it (the engine has no opinion on whether work is good).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    /// The stage is complete: the run may move on.
    Advance,
    /// The work needs another round: the run may loop back.
    LoopBack,
    /// Not something the machine may act on: the person decides.
    Escalate,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Advance => "advance",
            Verdict::LoopBack => "loopBack",
            Verdict::Escalate => "escalate",
        }
    }

    pub fn parse(text: &str) -> Option<Verdict> {
        match text.trim().to_ascii_lowercase().as_str() {
            "advance" | "pass" | "done" => Some(Verdict::Advance),
            "loopback" | "loop-back" | "loop_back" | "loop" | "fix" => Some(Verdict::LoopBack),
            "escalate" | "escalation" | "human" => Some(Verdict::Escalate),
            _ => None,
        }
    }

    /// Whether a move may be made on this verdict.
    pub fn allows_a_move(self) -> bool {
        !matches!(self, Verdict::Escalate)
    }
}

/// A row written before artifacts carried a visit is the first one.
fn one_visit() -> u32 {
    1
}

/// A judgment of one stage's completion, recorded in the ledger with the
/// context that produced it, why, and which deliverables it rested on.
///
/// It is produced in a **separate context** (issue #87): the engine builds the
/// judging chat itself, and refuses a verdict from the chat that did the work.
/// The separation is construction, not instruction text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowVerdict {
    pub id: String,
    /// The stage judged.
    pub stage: String,
    pub verdict: Verdict,
    /// What the judging context checked, in its own words.
    pub reason: String,
    /// The artifacts it judged, by contract name — evidence references, never
    /// the artifact bodies themselves.
    #[serde(default)]
    pub inputs: Vec<String>,
    /// The judging context's identity: the judge chat the engine built, or
    /// `person` for a verdict the person recorded.
    pub judge: String,
    pub at: DateTime<Utc>,
}

/// The separate context a stage's completion is judged in, as the ledger keeps
/// it: which chat was built, for which stage, and whether its brief went out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowJudgment {
    pub id: String,
    /// The stage it was built to judge.
    pub stage: String,
    /// The judging chat — never the run's own chat.
    pub chat_id: String,
    pub started_at: DateTime<Utc>,
    /// When its brief was handed to the durable queue. `None` on a crash
    /// between the row and the send, so a retry sends it once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<DateTime<Utc>>,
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
    /// The deliverables the run handed over, oldest first (issue #87).
    #[serde(default)]
    pub artifacts: Vec<WorkflowArtifact>,
    /// The judgments recorded on it, oldest first.
    #[serde(default)]
    pub verdicts: Vec<WorkflowVerdict>,
    /// The separate context judging the stage it is in, while one is running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judgment: Option<WorkflowJudgment>,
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

    /// The artifact this stage produced under `name`, when it was recorded.
    /// The deliverable the current visit to `stage` handed over under `name`:
    /// the newest one, because a loop's second round supersedes the first.
    pub fn artifact(&self, stage: &str, name: &str) -> Option<&WorkflowArtifact> {
        self.artifacts
            .iter()
            .rev()
            .find(|artifact| artifact.stage == stage && artifact.name == name)
    }

    /// How many times the run has been in `stage`: the entry step is the first
    /// visit, and every step that lands on it again adds one. Derived from the
    /// history rather than counted, so a restart cannot disagree with it.
    pub fn visit_of(&self, stage: &str) -> u32 {
        self.history
            .iter()
            .filter(|step| step.to.eq_ignore_ascii_case(stage.trim()))
            .count()
            .max(1) as u32
    }

    /// The deliverable `stage` handed over under `name` in its current visit.
    pub fn owed_artifact(&self, stage: &str, name: &str) -> Option<&WorkflowArtifact> {
        let visit = self.visit_of(stage);
        self.artifacts
            .iter()
            .rev()
            .find(|artifact| {
                artifact.stage.eq_ignore_ascii_case(stage)
                    && artifact.name == name
                    && artifact.visit == visit
            })
    }

    /// The deliverables recorded for one stage.
    pub fn artifacts_of<'a>(&'a self, stage: &'a str) -> impl Iterator<Item = &'a WorkflowArtifact> {
        self.artifacts.iter().filter(move |artifact| artifact.stage == stage)
    }

    /// The verdict a move out of `stage` may still be made on: the newest
    /// verdict recorded for that stage, while no step has spent it.
    ///
    /// Newest, not oldest, because a later verdict supersedes an earlier one:
    /// an `escalate` is a wait rather than a move, and the person's answer to it
    /// has to be able to move the run. The superseded verdicts stay in
    /// `verdicts`, where they are still the record of what was judged.
    pub fn unspent_verdict(&self, stage: &str) -> Option<&WorkflowVerdict> {
        let spent: Vec<&str> = self
            .history
            .iter()
            .filter_map(|step| step.verdict.as_deref())
            .collect();
        let newest = self
            .verdicts
            .iter()
            .rev()
            .find(|verdict| verdict.stage == stage)?;
        (!spent.contains(&newest.id.as_str())).then_some(newest)
    }

    /// The judgment of the stage the run is in, while it is still unanswered:
    /// the stage it was built for is the current stage, and no verdict for that
    /// stage has been recorded since it started. A judgment whose verdict is in
    /// is finished — asking again is a new judgment, not a duplicate.
    pub fn live_judgment(&self) -> Option<&WorkflowJudgment> {
        let judgment = self.judgment.as_ref()?;
        if !judgment.stage.eq_ignore_ascii_case(&self.stage) {
            return None;
        }
        let answered = self
            .verdicts
            .iter()
            .any(|verdict| verdict.stage.eq_ignore_ascii_case(&judgment.stage) && verdict.at >= judgment.started_at);
        (!answered).then_some(judgment)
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
                verdict: None,
                at: now,
            }],
            artifacts: Vec::new(),
            verdicts: Vec::new(),
            judgment: None,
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

    #[test]
    fn a_verdict_is_spent_by_the_move_it_allowed() {
        let mut row = row();
        let now = row.created_at;
        row.verdicts.push(WorkflowVerdict {
            id: "verdict-1".into(),
            stage: "review".into(),
            verdict: Verdict::Advance,
            reason: "every criterion checked".into(),
            inputs: vec!["implementation-report".into()],
            judge: "judge-chat".into(),
            at: now,
        });
        assert!(row.unspent_verdict("review").is_some());
        assert!(row.unspent_verdict("implement").is_none());
        row.stage = "review".into();
        row.history.push(WorkflowStep {
            from: Some("implement".into()),
            to: "review".into(),
            edge: None,
            note: None,
            verdict: None,
            at: now,
        });
        row.history.push(WorkflowStep {
            from: Some("review".into()),
            to: "fix".into(),
            edge: Some("review-fix".into()),
            note: None,
            verdict: Some("verdict-1".into()),
            at: now,
        });
        assert!(
            row.unspent_verdict("review").is_none(),
            "the move spent the verdict"
        );
    }

    #[test]
    fn a_later_verdict_supersedes_an_escalated_one() {
        let mut row = row();
        let now = row.created_at;
        row.stage = "review".into();
        row.verdicts.push(WorkflowVerdict {
            id: "verdict-1".into(),
            stage: "review".into(),
            verdict: Verdict::Escalate,
            reason: "the person has to decide this one".into(),
            inputs: Vec::new(),
            judge: "judge-chat".into(),
            at: now,
        });
        assert_eq!(
            row.unspent_verdict("review").map(|verdict| verdict.id.as_str()),
            Some("verdict-1")
        );
        // The person answers the escalation: their verdict is the one a move
        // reads, and the escalation stays in the ledger as its own record.
        row.verdicts.push(WorkflowVerdict {
            id: "verdict-2".into(),
            stage: "review".into(),
            verdict: Verdict::Advance,
            reason: "I read the report and accept it".into(),
            inputs: vec!["implementation-report".into()],
            judge: "person".into(),
            at: now,
        });
        assert_eq!(
            row.unspent_verdict("review").map(|verdict| verdict.id.as_str()),
            Some("verdict-2"),
            "the person's answer supersedes the escalation it answers"
        );
        row.history.push(WorkflowStep {
            from: Some("review".into()),
            to: "merge-proposal".into(),
            edge: Some("review-merge".into()),
            note: None,
            verdict: Some("verdict-2".into()),
            at: now,
        });
        assert!(row.unspent_verdict("review").is_none(), "the move spent it");
        assert_eq!(row.verdicts.len(), 2, "the escalation is still readable");
    }

    #[test]
    fn an_artifact_belongs_to_the_stage_that_produced_it() {
        let mut row = row();
        let now = row.created_at;
        row.artifacts.push(WorkflowArtifact {
            name: "implementation-report".into(),
            stage: "implement".into(),
            visit: 1,
            summary: "the parser and its tests".into(),
            file: format!("{}/implement--implementation-report.md", row.id),
            bytes: 42,
            author: "work-chat".into(),
            at: now,
        });
        assert!(row.artifact("implement", "implementation-report").is_some());
        assert!(row.artifact("review", "implementation-report").is_none());
        assert!(row.owed_artifact("implement", "implementation-report").is_some());
        assert_eq!(row.artifacts_of("implement").count(), 1);
        assert_eq!(row.artifacts_of("review").count(), 0);
        // A second visit owes its own: the first round's report is history, not
        // a template the loop may move on again.
        row.history.push(WorkflowStep {
            from: Some("review".into()),
            to: "implement".into(),
            edge: Some("review-fix".into()),
            note: None,
            verdict: None,
            at: now,
        });
        assert_eq!(row.visit_of("implement"), 2);
        assert!(row.owed_artifact("implement", "implementation-report").is_none(),
            "the second round hands its own over");
        assert!(row.artifact("implement", "implementation-report").is_some(),
            "what the first round handed over is still readable");
    }

    #[test]
    fn a_verdict_parses_the_three_outcomes_and_only_escalate_blocks_a_move() {
        assert_eq!(Verdict::parse("advance"), Some(Verdict::Advance));
        assert_eq!(Verdict::parse("Loop-Back"), Some(Verdict::LoopBack));
        assert_eq!(Verdict::parse("escalate"), Some(Verdict::Escalate));
        assert_eq!(Verdict::parse("looks fine"), None);
        assert!(Verdict::Advance.allows_a_move());
        assert!(Verdict::LoopBack.allows_a_move());
        assert!(!Verdict::Escalate.allows_a_move());
        assert_eq!(Verdict::LoopBack.as_str(), "loopBack");
    }
}
