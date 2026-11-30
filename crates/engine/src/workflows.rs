//! Workflows: the thin machine layer under a skill-driven procedure (issue
//! #46, ADR 0021).
//!
//! The procedure itself — implement, review, fix, propose the merge — is a
//! bundled markdown skill the bot reads (`crates/engine/skills/development.md`,
//! [`DEVELOPMENT_SKILL`]). What lives here is the only part an LLM cannot be
//! trusted to remember across a restart:
//!
//! - **the stage** a task is in,
//! - **how many times each loop edge was crossed** (a fix round never resets),
//! - **the acceptance criteria frozen at the start**, written once.
//!
//! Two pieces:
//!
//! - **the bundled templates** ([`WorkflowTemplate`], [`DEVELOPMENT`]): data,
//!   not a compiler — a stage list, an entry, a terminal stage and the loop
//!   edges with their documented limit. No transition graph, no YAML.
//! - **the ledger** ([`WorkflowStore`], `workflows.json` under the profile's
//!   store root, beside `bot-turns.json` and `commitments.json`): one file, one
//!   lock, one atomic write, so an engine that stops mid-run comes back with
//!   the same stage and the same counts.
//!
//! Writes are validated here rather than in the caller: a stage the workflow
//! does not declare, a move out of a finished run, a move onto the stage it is
//! already in, a rewritten acceptance criterion, a crossing of a capped loop
//! edge past its limit (ADR 0023), and a loop count going down are all refused
//! by name. Reading is free.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use zeron_proto::workflow::{Verdict, WorkflowArtifact, WorkflowJudgment, WorkflowRun, WorkflowStep, WorkflowVerdict};

/// The bundled `development` procedure, as data: the bot reads it with the
/// `workflow_skill` tool (or straight from this crate).
pub const DEVELOPMENT_SKILL: &str = include_str!("../skills/development.md");

/// How many stage transitions one run's history keeps (the audit trail a
/// sidepane shows; older ones fall off the front).
const KEEP_STEPS: usize = 100;

/// Finished runs kept in the ledger. An unfinished one is never pruned: it is
/// the position a restart has to find.
const KEEP_FINISHED: usize = 500;

/// Verdicts one run keeps. A verdict is spent by the move it allowed, so older
/// ones are the audit trail rather than state anything reads.
const KEEP_VERDICTS: usize = 100;

/// Deliverables one run keeps. A run that loops a handful of times has a
/// handful; the cap is so a pathological ledger cannot grow without bound.
const KEEP_ARTIFACTS: usize = 50;

/// How much of one deliverable the ledger accepts. It is a handover note, not
/// a transcript: the evidence lives in the file, and the next context reads it
/// from there.
const ARTIFACT_BYTES: usize = 64 * 1024;

/// One stage's contract: what it must hand over, and whether its completion
/// has to be judged in a separate context (issue #87). Both are workflow data
/// — the machine enforces the shape, the skill says what belongs in it.
#[derive(Debug, Clone, Copy)]
pub struct StageContract {
    pub stage: &'static str,
    /// Deliverable names this stage must record before it may move on. A name
    /// the contract does not declare is refused by name, so an artifact the
    /// next stage is not told about cannot be invented halfway through.
    pub produces: &'static [&'static str],
    /// Whether leaving this stage needs a [`WorkflowVerdict`] from a context
    /// other than the one that did the work.
    pub judged: bool,
}

/// One edge of the walk the machine counts. `limit` is the skill's documented
/// cap for a loop (`review-fix` ×3), and it is a guard rather than a note:
/// [`WorkflowStore::advance`] refuses a crossing that would pass it. An edge
/// crossed once — `implement-review`, `merge-done` — is declared with none,
/// because it is counted and a typo must not be able to invent a key.
#[derive(Debug, Clone, Copy)]
pub struct WorkflowLoop {
    pub edge: &'static str,
    pub limit: Option<u32>,
}

/// A bundled workflow: behaviour is the skill's, position is the ledger's.
#[derive(Debug, Clone, Copy)]
pub struct WorkflowTemplate {
    pub id: &'static str,
    pub title: &'static str,
    /// The stage a new run starts in.
    pub entry: &'static str,
    /// Every stage name the workflow knows.
    pub stages: &'static [&'static str],
    /// The stage that ends it: a run there does not move again.
    pub terminal: &'static str,
    /// The loops the machine counts, with the skill's documented limit.
    pub loops: &'static [WorkflowLoop],
    /// What each stage hands over and whether its completion is judged.
    pub contracts: &'static [StageContract],
    /// The procedure, as markdown (bundled data).
    pub skill: &'static str,
}

pub const DEVELOPMENT: WorkflowTemplate = WorkflowTemplate {
    id: "development",
    title: "Development",
    entry: "implement",
    stages: &["implement", "review", "fix", "merge-proposal", "done"],
    terminal: "done",
    loops: &[
        WorkflowLoop {
            edge: "implement-review",
            limit: None,
        },
        WorkflowLoop {
            edge: "review-fix",
            limit: Some(3),
        },
        WorkflowLoop {
            edge: "fix-review",
            limit: None,
        },
        WorkflowLoop {
            edge: "review-merge",
            limit: None,
        },
        WorkflowLoop {
            edge: "merge-done",
            limit: None,
        },
    ],
    // The deliverables are the handover between stages; the judgements are the
    // two places where the work is certified rather than done — the review of
    // what was built, and the review of the merge proposal. Both are performed
    // in a context the engine builds (a separate chat, read-only), never by the
    // chat that did the work (issue #87).
    contracts: &[
        StageContract {
            stage: "implement",
            produces: &["implementation-report"],
            judged: false,
        },
        StageContract {
            stage: "review",
            produces: &[],
            judged: true,
        },
        StageContract {
            stage: "fix",
            produces: &["fix-report"],
            judged: false,
        },
        StageContract {
            stage: "merge-proposal",
            produces: &["merge-proposal"],
            judged: true,
        },
        StageContract {
            stage: "done",
            produces: &[],
            judged: false,
        },
    ],
    skill: DEVELOPMENT_SKILL,
};

/// Every bundled workflow.
pub const TEMPLATES: &[WorkflowTemplate] = &[DEVELOPMENT];

/// The workflow a caller gets when it names none.
pub const DEFAULT_WORKFLOW: &str = DEVELOPMENT.id;

impl WorkflowTemplate {
    /// A bundled workflow by id, case-insensitively; `None` for one this engine
    /// does not bundle (refused by name rather than guessed at).
    pub fn get(id: &str) -> Option<&'static WorkflowTemplate> {
        let id = id.trim();
        TEMPLATES.iter().find(|template| template.id.eq_ignore_ascii_case(id))
    }

    pub fn default_template() -> &'static WorkflowTemplate {
        &DEVELOPMENT
    }

    /// Whether `stage` is one this workflow declares.
    pub fn knows(&self, stage: &str) -> bool {
        self.stages.iter().any(|known| known.eq_ignore_ascii_case(stage))
    }

    /// The name as the workflow spells it (so a caller's `Merge-Proposal`
    /// lands on the canonical `merge-proposal`).
    pub fn stage_name(&self, stage: &str) -> Option<&'static str> {
        self.stages
            .iter()
            .copied()
            .find(|known| known.eq_ignore_ascii_case(stage.trim()))
    }

    /// The traversals after which the skill stops looping, when the workflow
    /// documents one.
    pub fn loop_limit(&self, edge: &str) -> Option<u32> {
        self.loops
            .iter()
            .find(|looped| looped.edge.eq_ignore_ascii_case(edge.trim()))
            .and_then(|looped| looped.limit)
    }

    /// Whether `edge` is one this workflow counts: an `advance` naming anything
    /// else is refused, so a typo cannot add a key that no limit ever watches.
    pub fn knows_edge(&self, edge: &str) -> bool {
        self.edge_name(edge).is_some()
    }

    /// The edge as the workflow spells it (so a caller's `Review-Fix` counts
    /// under `review-fix`, the key its limit watches).
    pub fn edge_name(&self, edge: &str) -> Option<&'static str> {
        self.loops
            .iter()
            .map(|looped| looped.edge)
            .find(|known| known.eq_ignore_ascii_case(edge.trim()))
    }

    /// The edges this workflow counts, in the order the skill names them.
    pub fn edges(&self) -> Vec<&'static str> {
        self.loops.iter().map(|looped| looped.edge).collect()
    }

    /// The contract a stage declares, when it declares one.
    pub fn contract(&self, stage: &str) -> Option<&'static StageContract> {
        self.contracts
            .iter()
            .find(|contract| contract.stage.eq_ignore_ascii_case(stage.trim()))
    }

    /// What a stage must hand over before it may move on.
    pub fn produces(&self, stage: &str) -> &'static [&'static str] {
        self.contract(stage).map(|contract| contract.produces).unwrap_or(&[])
    }

    /// The deliverable as this workflow spells it, when `stage` declares it:
    /// the name an artifact is stored under, whatever case the caller used.
    pub fn artifact_name(&self, stage: &str, name: &str) -> Option<&'static str> {
        self.produces(stage)
            .iter()
            .copied()
            .find(|known| known.eq_ignore_ascii_case(name.trim()))
    }

    /// Whether leaving this stage needs a judgment from a separate context.
    pub fn is_judged(&self, stage: &str) -> bool {
        self.contract(stage).is_some_and(|contract| contract.judged)
    }

    /// The template as a caller reads it: what the stages are, and what the
    /// loops mean.
    pub fn view(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "title": self.title,
            "entry": self.entry,
            "terminal": self.terminal,
            "stages": self.stages,
            "loops": self.loops.iter().map(|looped| serde_json::json!({
                "edge": looped.edge,
                "limit": looped.limit,
            })).collect::<Vec<serde_json::Value>>(),
            // What each stage hands over and whether it is judged (issue #87):
            // the same data `advance` enforces, so a caller reads the contract
            // rather than inferring it from a refusal.
            "contracts": self.contracts.iter().map(|contract| serde_json::json!({
                "stage": contract.stage,
                "produces": contract.produces,
                "judged": contract.judged,
            })).collect::<Vec<serde_json::Value>>(),
        })
    }

    /// The whole thing, procedure included: what `workflow_skill` answers with.
    pub fn skill_view(&self) -> serde_json::Value {
        let mut view = self.view();
        if let Some(object) = view.as_object_mut() {
            object.insert("skill".into(), self.skill.into());
        }
        view
    }

    /// Whether a run in `stage` is finished.
    pub fn is_finished(&self, stage: &str) -> bool {
        stage.eq_ignore_ascii_case(self.terminal)
    }
}

/// The workflow a run's `workflow` id names, with the bundled default as the
/// fallback for a row written before the field mattered.
pub fn template_of(run: &WorkflowRun) -> &'static WorkflowTemplate {
    WorkflowTemplate::get(&run.workflow).unwrap_or_else(WorkflowTemplate::default_template)
}

/// What a caller handing the engine a new run gives it: the task, the chat
/// walking it, the workflow and the criteria as stated.
#[derive(Debug, Clone, Default)]
pub struct NewRun {
    pub task_id: String,
    pub chat_id: Option<String>,
    pub workflow: String,
    pub criteria: Vec<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    runs: Vec<WorkflowRun>,
}

/// The durable ledger. Every successful write is on disk before the method
/// returns, and a failed write is an error rather than a silent success.
#[derive(Clone)]
pub struct WorkflowStore {
    inner: Arc<Store>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl WorkflowStore {
    /// Open the ledger under a profile's store root. A file that cannot be read
    /// costs the rows, not the engine.
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("workflows.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "workflows couldn't be read; starting over");
                    None
                }
            })
            .unwrap_or_default();
        Self {
            inner: Arc::new(Store {
                path,
                state: Mutex::new(state),
            }),
        }
    }

    /// The file the ledger is written to (a person's, or a later sidepane's,
    /// way in — the same truth the tools read).
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Every run, oldest first.
    pub fn all(&self) -> Vec<WorkflowRun> {
        lock(&self.inner.state).runs.clone()
    }

    pub fn get(&self, id: &str) -> Option<WorkflowRun> {
        lock(&self.inner.state)
            .runs
            .iter()
            .find(|run| run.id == id)
            .cloned()
    }

    /// The run a task is in: its latest unfinished one, else its latest, so a
    /// finished task still answers "how did it go".
    pub fn of_task(&self, task_id: &str) -> Option<WorkflowRun> {
        self.latest(|run| run.task_id == task_id, true)
    }

    /// The run a chat is walking, by the same rule.
    pub fn of_chat(&self, chat_id: &str) -> Option<WorkflowRun> {
        self.latest(|run| run.chat_id.as_deref() == Some(chat_id), true)
    }

    fn latest(&self, matches: impl Fn(&WorkflowRun) -> bool, unfinished_first: bool) -> Option<WorkflowRun> {
        let runs = lock(&self.inner.state);
        let mut candidates: Vec<&WorkflowRun> = runs.runs.iter().filter(|run| matches(run)).collect();
        if unfinished_first {
            candidates.sort_by_key(|run| {
                (
                    template_of(run).is_finished(&run.stage),
                    std::cmp::Reverse(run.created_at),
                )
            });
        } else {
            candidates.sort_by_key(|run| std::cmp::Reverse(run.created_at));
        }
        candidates.first().map(|run| (*run).clone())
    }

    /// One run by id, a unique id prefix, or its task id — the same address the
    /// rest of the engine's ledgers take, so a caller that knows what a task is
    /// called can still find it.
    pub fn resolve(&self, named: &str) -> Result<WorkflowRun, String> {
        let named = named.trim();
        let runs = lock(&self.inner.state);
        if let Some(run) = runs.runs.iter().find(|run| run.id == named) {
            return Ok(run.clone());
        }
        let by_prefix: Vec<&WorkflowRun> = runs
            .runs
            .iter()
            .filter(|run| run.id.starts_with(named))
            .collect();
        match by_prefix.as_slice() {
            [only] => return Ok((*only).clone()),
            [] => {}
            many => {
                return Err(format!(
                    "`{named}` fits {} workflow runs: name one by its whole id",
                    many.len()
                ));
            }
        }
        let by_task: Vec<&WorkflowRun> = runs
            .runs
            .iter()
            .filter(|run| run.task_id == named || run.task_id.eq_ignore_ascii_case(named))
            .collect();
        match by_task.as_slice() {
            [only] => Ok((*only).clone()),
            [] => Err(format!("no such workflow run: {named}")),
            many => {
                let ids: Vec<String> = many.iter().map(|run| run.id.clone()).collect();
                Err(format!(
                    "task `{named}` has {} runs ({}): name one by id",
                    many.len(),
                    ids.join(", ")
                ))
            }
        }
    }

    /// Every run of one chat, or every unfinished one, newest first: what a
    /// sidepane's "this task is in review" reads.
    pub fn list(&self, chat_id: Option<&str>, active_only: bool) -> Vec<WorkflowRun> {
        let runs = lock(&self.inner.state);
        let mut rows: Vec<WorkflowRun> = runs
            .runs
            .iter()
            .filter(|run| chat_id.is_none_or(|chat| run.chat_id.as_deref() == Some(chat)))
            .filter(|run| !active_only || !template_of(run).is_finished(&run.stage))
            .cloned()
            .collect();
        rows.sort_by_key(|run| std::cmp::Reverse(run.created_at));
        rows
    }

    pub fn open_all(&self) -> Vec<WorkflowRun> {
        self.list(None, true)
    }

    /// Write a new run down and put it at the workflow's entry stage. Refused
    /// when the task already has an unfinished run: one task is one position.
    pub fn start(&self, new: NewRun, now: DateTime<Utc>) -> Result<WorkflowRun, String> {
        let workflow = new.workflow.trim();
        let template = if workflow.is_empty() {
            WorkflowTemplate::default_template()
        } else {
            WorkflowTemplate::get(workflow).ok_or_else(|| {
                format!(
                    "no such workflow `{workflow}`: this engine bundles {}",
                    TEMPLATES
                        .iter()
                        .map(|template| template.id)
                        .collect::<Vec<&str>>()
                        .join(", ")
                )
            })?
        };
        let task_id = new.task_id.trim();
        if task_id.is_empty() {
            return Err("a workflow run needs a task: which task it is walking".into());
        }
        let criteria = clean_criteria(&new.criteria);
        let note = clean_note(new.note);
        let chat_id = new.chat_id;
        self.update(move |state| {
            // One task is one position, and one chat is one position: the run a
            // read finds for a chat must be the run its agent was told about
            // (a named `task` cannot sneak a second one in behind it).
            if let Some(existing) = unfinished(state, |run| run.task_id == task_id) {
                return Err(format!(
                    "task `{task_id}` already has a run in `{}` ({}); advance or finish that one \
                     instead of starting a second",
                    existing.stage, existing.id
                ));
            }
            if let Some(chat) = chat_id.as_deref()
                && let Some(existing) =
                    unfinished(state, |run| run.chat_id.as_deref() == Some(chat))
            {
                return Err(format!(
                    "this chat already walks a run in `{}` ({}); advance or finish it before \
                     starting another",
                    existing.stage, existing.id
                ));
            }
            let run = WorkflowRun {
                id: format!("workflow-{}", crate::new_id()),
                task_id: task_id.to_string(),
                chat_id,
                workflow: template.id.to_string(),
                stage: template.entry.to_string(),
                criteria_frozen_at: (!criteria.is_empty()).then_some(now),
                criteria,
                loops: Default::default(),
                history: vec![WorkflowStep {
                    from: None,
                    to: template.entry.to_string(),
                    edge: None,
                    note,
                    verdict: None,
                    at: now,
                }],
                artifacts: Vec::new(),
                verdicts: Vec::new(),
                judgment: None,
                created_at: now,
                updated_at: now,
            };
            state.runs.push(run.clone());
            Ok(run)
        })
    }

    /// Freeze the acceptance criteria. Write-once: a run whose criteria are
    /// frozen refuses a second write by name, because the goal was agreed
    /// before the work started, not after it.
    pub fn freeze_criteria(
        &self,
        id: &str,
        criteria: &[String],
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let frozen = clean_criteria(criteria);
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            if let Some(frozen_at) = run.criteria_frozen_at {
                return Err(format!(
                    "workflow run {id} froze its acceptance criteria at {}: they are read-only \
                     (a changed goal is a new task, not a rewrite of this one)",
                    frozen_at.to_rfc3339()
                ));
            }
            if frozen.is_empty() {
                return Err(
                    "frozen criteria need at least one item: what makes this task done, one per \
                     item"
                        .into(),
                );
            }
            run.criteria = frozen;
            run.criteria_frozen_at = Some(now);
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Record a stage's declared deliverable: the content is written to the
    /// run's own directory first (durable, run-scoped) and the row joins the
    /// ledger, so a restart — and the judging context, and the next stage —
    /// reads what was handed over rather than a summary of it.
    ///
    /// Refused by name for a name the stage's contract does not declare, and
    /// for a deliverable this stage already handed over: the artifact is the
    /// record of what crossed the boundary, not a scratchpad.
    pub fn record_artifact(
        &self,
        id: &str,
        name: &str,
        summary: Option<&str>,
        content: &str,
        author: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        if content.trim().is_empty() {
            return Err(format!(
                "`{}` needs its content: the deliverable is the thing the next stage and the \
                 judgment read, not a note about it",
                name.trim()
            ));
        }
        let content = bound_artifact(content);
        let summary = clean_note(summary.map(str::to_string)).unwrap_or_default();
        let name = name.trim().to_string();
        let id = id.to_string();
        let author = author.trim().to_string();
        let path = self.artifact_root();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let template = template_of(run);
            if template.is_finished(&run.stage) {
                return Err(format!(
                    "workflow run {id} is in `{}`, which ends it: it hands nothing more over",
                    run.stage
                ));
            }
            let Some(canonical) = template.artifact_name(&run.stage, &name) else {
                let declared = template.produces(&run.stage);
                return Err(if declared.is_empty() {
                    format!(
                        "stage `{}` declares no deliverables: record one in a stage whose \
                         contract names it ({})",
                        run.stage,
                        template
                            .contracts
                            .iter()
                            .filter(|contract| !contract.produces.is_empty())
                            .map(|contract| contract.stage)
                            .collect::<Vec<&str>>()
                            .join(", ")
                    )
                } else {
                    format!(
                        "`{name}` is not a deliverable of stage `{}`: its contract declares {}",
                        run.stage,
                        declared.join(", ")
                    )
                });
            };
            let stage = run.stage.clone();
            let visit = run.visit_of(&stage);
            if let Some(existing) = run.owed_artifact(&stage, canonical) {
                return Err(format!(
                    "stage `{stage}` already handed over `{canonical}` at {} ({}): one \
                     deliverable per stage and visit — a later round records its own",
                    existing.at.to_rfc3339(),
                    existing.file
                ));
            }
            let file = format!("{}/{stage}-v{visit}-{canonical}.md", run.id);
            let full = path.join(&file);
            if let Some(parent) = full.parent()
                && let Err(error) = std::fs::create_dir_all(parent)
            {
                return Err(format!(
                    "the deliverable could not be written ({error}): nothing was recorded"
                ));
            }
            let bytes = content.into_bytes();
            let written = {
                let tmp = full.with_extension("md.tmp");
                std::fs::write(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, &full))
            };
            if let Err(error) = written {
                return Err(format!(
                    "the deliverable could not be written ({error}): nothing was recorded"
                ));
            }
            run.artifacts.push(WorkflowArtifact {
                name: canonical.to_string(),
                stage,
                visit,
                summary,
                file,
                bytes: bytes.len() as u64,
                author,
                at: now,
            });
            if run.artifacts.len() > KEEP_ARTIFACTS {
                let excess = run.artifacts.len() - KEEP_ARTIFACTS;
                run.artifacts.drain(..excess);
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Record a judgment of the stage the run is in, with the context that
    /// produced it, why, and which deliverables it rested on.
    ///
    /// Nothing here decides whether the work is good: it refuses a verdict on
    /// a stage that declares no judgment, one with no reason, one citing a
    /// deliverable the run never recorded, and one from the run's own chat —
    /// that last refusal is the primitive, not advice (issue #87).
    pub fn record_verdict(
        &self,
        id: &str,
        verdict: Verdict,
        reason: &str,
        inputs: &[String],
        judge: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let reason = reason.trim().to_string();
        if reason.is_empty() {
            return Err(
                "a verdict needs its reason: what the judging context checked, in its words"
                    .into(),
            );
        }
        let reason: String = reason.chars().take(4_000).collect();
        let judge = judge.trim().to_string();
        if judge.is_empty() {
            return Err("a verdict needs the context that produced it".into());
        }
        let id = id.to_string();
        let inputs: Vec<String> = inputs.iter().map(|input| input.trim().to_string()).collect();
        let inputs: Vec<String> = inputs.into_iter().filter(|input| !input.is_empty()).collect();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let template = template_of(run);
            if template.is_finished(&run.stage) {
                return Err(format!(
                    "workflow run {id} is in `{}`, which ends it: there is nothing left to judge",
                    run.stage
                ));
            }
            if !template.is_judged(&run.stage) {
                return Err(format!(
                    "stage `{}` declares no judgment: it hands its deliverables over and moves \
                     on ({}) — a stage that is judged says so in `workflow_skill`",
                    run.stage,
                    if template.produces(&run.stage).is_empty() {
                        "this one declares no deliverables either".to_string()
                    } else {
                        format!("it hands over {}", template.produces(&run.stage).join(", "))
                    }
                ));
            }
            if run.chat_id.as_deref() == Some(judge.as_str()) {
                return Err(format!(
                    "the context that did this work cannot judge it: run {} is walked by chat \
                     {judge} — the judgment has to come from a context built for it \
                     (`workflow_judgment` starts one)",
                    run.id
                ));
            }
            // The evidence references are the run's own deliverables: a verdict
            // citing something the run never handed over is refused by name.
            let recorded: Vec<String> = run
                .artifacts
                .iter()
                .map(|artifact| artifact.name.clone())
                .collect();
            let inputs = if inputs.is_empty() {
                recorded.clone()
            } else {
                for input in &inputs {
                    if run
                        .artifacts
                        .iter()
                        .any(|artifact| artifact.name.eq_ignore_ascii_case(input))
                    {
                        continue;
                    }
                    return Err(format!(
                        "`{input}` is not a deliverable of this run: it handed over {} — cite \
                         what it produced, or nothing to take them all",
                        if recorded.is_empty() {
                            "nothing yet".to_string()
                        } else {
                            recorded.join(", ")
                        }
                    ));
                }
                inputs
            };
            let stage = run.stage.clone();
            run.verdicts.push(WorkflowVerdict {
                id: format!("verdict-{}", crate::new_id()),
                stage,
                verdict,
                reason,
                inputs,
                judge,
                at: now,
            });
            if run.verdicts.len() > KEEP_VERDICTS {
                let excess = run.verdicts.len() - KEEP_VERDICTS;
                run.verdicts.drain(..excess);
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Write down the separate context built to judge the stage the run is in,
    /// before its brief is sent (the caller marks it sent). Refused by name
    /// when the stage declares no judgment, when a deliverable the stage must
    /// hand over is missing, and when a judgment for this stage is already
    /// running or already recorded — one stage, one judge.
    pub fn begin_judgment(
        &self,
        id: &str,
        chat_id: &str,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let chat_id = chat_id.trim().to_string();
        if chat_id.is_empty() {
            return Err("a judgment needs the context built for it".into());
        }
        let id = id.to_string();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let template = template_of(run);
            if template.is_finished(&run.stage) {
                return Err(format!(
                    "workflow run {id} is in `{}`, which ends it: there is nothing left to judge",
                    run.stage
                ));
            }
            if !template.is_judged(&run.stage) {
                return Err(format!(
                    "stage `{}` declares no judgment: it hands its deliverables over and moves \
                     on",
                    run.stage
                ));
            }
            if run.chat_id.as_deref() == Some(chat_id.as_str()) {
                return Err(format!(
                    "the context that did this work cannot judge it: {chat_id} is the chat \
                     walking run {id}"
                ));
            }
            let missing: Vec<&str> = template
                .produces(&run.stage)
                .iter()
                .copied()
                .filter(|name| run.owed_artifact(&run.stage, name).is_none())
                .collect();
            if !missing.is_empty() {
                return Err(format!(
                    "stage `{}` has not handed over {}: record {} with `workflow_artifact` \
                     before a judgment is asked for — the judge reads the deliverables",
                    run.stage,
                    missing.join(", "),
                    if missing.len() == 1 { "it" } else { "them" }
                ));
            }
            if let Some(verdict) = run.unspent_verdict(&run.stage) {
                return Err(format!(
                    "stage `{}` already has a verdict ({}, {}): advance on it or work it — \
                     another judgment would judge the same work twice",
                    run.stage,
                    verdict.verdict.as_str(),
                    verdict.id
                ));
            }
            if let Some(running) = run.live_judgment() {
                return Err(format!(
                    "a judgment of stage `{}` is already running in chat {}: read its verdict \
                     with `workflow_state`",
                    run.stage, running.chat_id
                ));
            }
            run.judgment = Some(WorkflowJudgment {
                id: format!("judgment-{}", crate::new_id()),
                stage: run.stage.clone(),
                chat_id,
                started_at: now,
                sent_at: None,
            });
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Mark a judgment's brief as handed to the durable queue: the row is
    /// written first, so a crash in the window is a judgment to send once
    /// rather than a chat nothing ever speaks in.
    pub fn mark_judgment_sent(&self, id: &str, now: DateTime<Utc>) -> Result<WorkflowRun, String> {
        let id = id.to_string();
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            if let Some(judgment) = run.judgment.as_mut() {
                judgment.sent_at = Some(now);
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// The run a chat is the judging context of, when it is one: what makes a
    /// judge session a judge (a session marker, and every answer scoped to the
    /// one run it was built for).
    pub fn of_judge(&self, chat_id: &str) -> Option<WorkflowRun> {
        let runs = lock(&self.inner.state);
        runs.runs
            .iter()
            .find(|run| {
                run.judgment
                    .as_ref()
                    .is_some_and(|judgment| judgment.chat_id == chat_id)
            })
            .cloned()
    }

    /// The directory a run's deliverables live in (not one per run: the caller
    /// joins the row's `file`, which already starts with the run id).
    pub fn artifact_root(&self) -> PathBuf {
        self.inner
            .path
            .parent()
            .map(|root| root.join("workflow-artifacts"))
            .unwrap_or_else(|| PathBuf::from("workflow-artifacts"))
    }

    /// Record a stage transition: the run moves to `to`, the edge it crossed
    /// (when it named one) is counted up, and the step joins the history.
    pub fn advance(
        &self,
        id: &str,
        to: &str,
        edge: Option<&str>,
        note: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<WorkflowRun, String> {
        let to = to.trim().to_string();
        if to.is_empty() {
            return Err("advance needs the stage to move to".into());
        }
        let edge = edge
            .map(str::trim)
            .filter(|edge| !edge.is_empty())
            .map(str::to_string);
        let note = clean_note(note.map(str::to_string));
        // The validation and the move happen under the ledger's one lock: two
        // callers that both read `review` cannot both be told their move landed.
        self.update(move |state| {
            let run = state
                .runs
                .iter_mut()
                .find(|run| run.id == id)
                .ok_or_else(|| format!("no such workflow run: {id}"))?;
            let template = template_of(run);
            let Some(stage) = template.stage_name(&to) else {
                return Err(format!(
                    "`{to}` is not a stage of the {} workflow: use {}",
                    template.id,
                    template.stages.join(", ")
                ));
            };
            if template.is_finished(&run.stage) {
                return Err(format!(
                    "workflow run {id} is in `{}`, which ends it: a finished run does not move \
                     again",
                    run.stage
                ));
            }
            if stage.eq_ignore_ascii_case(&run.stage) {
                return Err(format!(
                    "workflow run {id} is already in `{}`: advance names the stage it moves to",
                    run.stage
                ));
            }
            // Output contracts (issue #87): a stage hands over what it declared,
            // and the store refuses the move while one is missing — naming it —
            // so the next stage and the judge read a deliverable, not a summary.
            let declared = template.produces(&run.stage);
            let missing: Vec<&str> = declared
                .iter()
                .copied()
                .filter(|name| run.owed_artifact(&run.stage, name).is_none())
                .collect();
            if !missing.is_empty() {
                return Err(format!(
                    "stage `{}` has not handed over {}: record {} (`workflow_artifact`, the \
                     stage's declared deliverable) before advancing — the next stage reads it \
                     from the ledger, so a missing one is a refusal rather than a gap",
                    run.stage,
                    missing.join(", "),
                    if missing.len() == 1 { "it" } else { "them" }
                ));
            }
            // Separated judgment (issue #87): a stage that declares one moves
            // only on a verdict recorded for it by a context that is not this
            // run's chat. An `escalate` verdict is a durable wait, not a move.
            let mut verdict_id = None;
            if template.is_judged(&run.stage) {
                let Some(verdict) = run.unspent_verdict(&run.stage).cloned() else {
                    return Err(format!(
                        "stage `{}` needs a judgment verdict before it can move and has none: \
                         the context that did the work cannot judge it — start one with \
                         `workflow_judgment` and let it record `workflow_verdict`",
                        run.stage
                    ));
                };
                if !verdict.verdict.allows_a_move() {
                    return Err(format!(
                        "the judgment of stage `{}` escalated ({}): {} — this waits for the \
                         person, and the run does not move on an escalated verdict",
                        run.stage,
                        verdict.id,
                        verdict.reason
                    ));
                }
                verdict_id = Some(verdict.id);
            }
            // The edge is resolved to the workflow's own spelling before
            // anything reads or writes it (ADR 0023): a caller's `Review-Fix`
            // is the same edge as `review-fix`, so it must pass validation,
            // read the count the limit watches, and be stored under that same
            // key — otherwise a differently-cased edge would invent a key no
            // limit watches, which is exactly what `knows_edge` refuses.
            let edge = match edge.as_deref() {
                Some(named) => Some(template.edge_name(named).ok_or_else(|| {
                    format!(
                        "`{named}` is not an edge the {} workflow counts: use {}",
                        template.id,
                        template.edges().join(", ")
                    )
                })?),
                None => None,
            };
            // A cap the workflow declares is a guard, not a note (ADR 0023):
            // the crossing after the limit is refused here, before anything is
            // counted or moved, so `review-fix ×3` is the most a run records
            // however many turns and restarts it takes.
            if let Some(edge) = edge
                && let Some(limit) = template.loop_limit(edge)
                && run.loop_count(edge) >= limit
            {
                let count = run.loop_count(edge);
                return Err(format!(
                    "`{edge}` may be crossed at most {limit} times and this run has crossed \
                     it {count}: the loop is exhausted — read the procedure \
                     (`workflow_skill`) for what to do instead of another round (propose \
                     what is there, or stop and ask the person; another round is a new task, \
                     not a rewrite of this one)"
                ));
            }
            let from = run.stage.clone();
            if let Some(edge) = edge {
                let count = run.loop_count(edge);
                run.loops.insert(edge.to_string(), count.saturating_add(1));
            }
            run.stage = stage.to_string();
            run.history.push(WorkflowStep {
                from: Some(from),
                to: stage.to_string(),
                edge: edge.map(str::to_string),
                note,
                verdict: verdict_id,
                at: now,
            });
            if run.history.len() > KEEP_STEPS {
                let excess = run.history.len() - KEEP_STEPS;
                run.history.drain(..excess);
            }
            run.updated_at = now;
            Ok(run.clone())
        })
    }

    /// Apply a change under the ledger's one lock and write the whole state
    /// before the next caller sees it. A refused change and a failed write both
    /// leave the file and the in-memory rows as they were, so nobody is told a
    /// move landed that a restart would not find.
    fn update<T>(&self, change: impl FnOnce(&mut State) -> Result<T, String>) -> Result<T, String> {
        let mut state = lock(&self.inner.state);
        let mut next = state.clone();
        let out = change(&mut next)?;
        prune(&mut next);
        self.write(&next)?;
        *state = next;
        Ok(out)
    }

    fn write(&self, state: &State) -> Result<(), String> {
        let path = &self.inner.path;
        let written = serde_json::to_vec(state)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                let tmp = path.with_extension("json.tmp");
                std::fs::write(&tmp, bytes)?;
                std::fs::rename(&tmp, path)
            });
        written.map_err(|error| {
            tracing::error!(%error, "workflows weren't saved");
            format!("the workflow ledger could not be saved: {error}")
        })
    }
}

/// Trimmed, non-empty, bounded: what a criterion may be.
fn clean_criteria(criteria: &[String]) -> Vec<String> {
    criteria
        .iter()
        .map(|criterion| criterion.trim())
        .filter(|criterion| !criterion.is_empty())
        .take(50)
        .map(|criterion| criterion.chars().take(500).collect::<String>())
        .collect()
}

/// A deliverable's content, bounded: the ledger keeps a handover, not a
/// transcript, and the file is where the evidence actually lives.
fn bound_artifact(content: &str) -> String {
    if content.len() <= ARTIFACT_BYTES {
        return content.to_string();
    }
    let mut end = ARTIFACT_BYTES;
    while !content.is_char_boundary(end) {
        end -= 1;
    }
    content[..end].to_string()
}

fn clean_note(note: Option<String>) -> Option<String> {
    note.map(|note| note.trim().to_string())
        .filter(|note| !note.is_empty())
        .map(|note| note.chars().take(2_000).collect())
}

/// The first unfinished row a predicate matches, read straight from a state
/// that is already locked (what `start` refuses by).
fn unfinished<'a>(
    state: &'a State,
    matches: impl Fn(&WorkflowRun) -> bool,
) -> Option<&'a WorkflowRun> {
    state
        .runs
        .iter()
        .filter(|run| matches(run) && !template_of(run).is_finished(&run.stage))
        .next()
}

/// Keep the ledger bounded: unfinished runs always stay, finished ones go
/// oldest first past [`KEEP_FINISHED`].
fn prune(state: &mut State) {
    let finished: usize = state
        .runs
        .iter()
        .filter(|run| template_of(run).is_finished(&run.stage))
        .count();
    if finished <= KEEP_FINISHED {
        return;
    }
    let mut excess = finished - KEEP_FINISHED;
    state.runs.retain(|run| {
        if excess > 0 && template_of(run).is_finished(&run.stage) {
            excess -= 1;
            return false;
        }
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(dir: &Path) -> WorkflowStore {
        WorkflowStore::open(dir)
    }

    fn new_run(task: &str, chat: &str) -> NewRun {
        NewRun {
            task_id: task.into(),
            chat_id: Some(chat.into()),
            workflow: "development".into(),
            criteria: vec!["tests pass".into(), "the issue's list is covered".into()],
            note: None,
        }
    }

    /// Hand over every deliverable the run's current stage declares, as the
    /// work context does before it asks for a move.
    fn hand_over(store: &WorkflowStore, run: &WorkflowRun, now: DateTime<Utc>) -> WorkflowRun {
        let mut out = run.clone();
        for name in template_of(run).produces(&run.stage) {
            out = store
                .record_artifact(
                    &run.id,
                    name,
                    Some("what the stage produced"),
                    "the evidence, in full",
                    run.chat_id.as_deref().unwrap_or("chat"),
                    now,
                )
                .unwrap();
        }
        out
    }

    /// Ask for, and get, a pass from a context that is not this run's chat.
    fn judged(store: &WorkflowStore, run: &WorkflowRun, now: DateTime<Utc>) -> WorkflowRun {
        if !template_of(run).is_judged(&run.stage) {
            return run.clone();
        }
        store
            .begin_judgment(&run.id, "judge-chat", now)
            .expect("a judgment is allowed");
        store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                "checked every frozen criterion",
                &[],
                "judge-chat",
                now,
            )
            .unwrap()
    }

    /// One full move: hand the stage over, get it judged when it declares a
    /// judgment, then advance.
    fn step(
        store: &WorkflowStore,
        run: &WorkflowRun,
        to: &str,
        edge: Option<&str>,
        now: DateTime<Utc>,
    ) -> WorkflowRun {
        let run = hand_over(store, run, now);
        let run = judged(store, &run, now);
        store.advance(&run.id, to, edge, None, now).unwrap()
    }

    #[test]
    fn a_run_starts_at_the_entry_stage_with_its_criteria_frozen() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
        assert_eq!(run.stage, "implement");
        assert_eq!(run.workflow, "development");
        assert!(run.criteria_frozen());
        assert_eq!(run.criteria.len(), 2);
        assert_eq!(run.history.len(), 1);
        assert!(store.path().ends_with("workflows.json"));
    }

    #[test]
    fn a_frozen_run_refuses_to_rewrite_its_criteria() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
        let refused = store
            .freeze_criteria(&run.id, &["something easier".into()], now)
            .unwrap_err();
        assert!(refused.contains("read-only"), "{refused}");
        assert_eq!(store.get(&run.id).unwrap().criteria, run.criteria);
    }

    #[test]
    fn criteria_are_frozen_once_when_a_run_started_without_them() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let mut new = new_run("chat:t1", "t1");
        new.criteria = vec![];
        let run = store.start(new, now).unwrap();
        assert!(!run.criteria_frozen());
        let frozen = store
            .freeze_criteria(&run.id, &["tests pass".into()], now)
            .unwrap();
        assert!(frozen.criteria_frozen());
        assert!(store
            .freeze_criteria(&run.id, &["other".into()], now)
            .is_err());
    }

    #[test]
    fn loop_counts_only_go_up_and_stages_must_exist() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
        let run = step(&store, &run, "review", Some("implement-review"), now);
        let run = step(&store, &run, "fix", Some("review-fix"), now);
        let run = step(&store, &run, "review", Some("fix-review"), now);
        let run = step(&store, &run, "fix", Some("review-fix"), now);
        assert_eq!(run.loop_count("review-fix"), 2);
        assert_eq!(run.stage, "fix");
        // A stage the workflow does not declare is refused by name.
        let refused = store.advance(&run.id, "shipping", None, None, now).unwrap_err();
        assert!(refused.contains("is not a stage"), "{refused}");
        // The stage it is already in is not a move.
        assert!(store.advance(&run.id, "fix", None, None, now).is_err());
    }

    #[test]
    fn a_capped_loop_refuses_the_crossing_after_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let template = WorkflowTemplate::default_template();
        assert_eq!(template.loop_limit("review-fix"), Some(3));
        let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
        let mut run = step(&store, &run, "review", Some("implement-review"), now);
        // The skill's three rounds, and every one of them lands.
        for round in 1..=3 {
            run = step(&store, &run, "fix", Some("review-fix"), now);
            assert_eq!(run.loop_count("review-fix"), round);
            run = step(&store, &run, "review", Some("fix-review"), now);
        }
        // The fourth is refused by name, and nothing is counted or moved.
        let refused = store
            .advance(&run.id, "fix", Some("review-fix"), None, now)
            .unwrap_err();
        assert!(refused.contains("needs a judgment verdict"), "{refused}");
        assert!(refused.contains("workflow_judgment"), "{refused}");
        let unchanged = store.get(&run.id).unwrap();
        assert_eq!(unchanged.stage, "review");
        assert_eq!(unchanged.loop_count("review-fix"), 3);
        // The entry step, implement → review, and three fix rounds of two moves.
        assert_eq!(unchanged.history.len(), 1 + 1 + 6);
        // A fourth round now verdict-ed is refused by the cap, not counted.
        let judged_again = store
            .record_verdict(
                &run.id,
                Verdict::LoopBack,
                "the same finding is still open",
                &[],
                "judge-chat",
                now,
            )
            .unwrap();
        assert_eq!(judged_again.loop_count("review-fix"), 3);
        let refused = store
            .advance(&run.id, "fix", Some("review-fix"), None, now)
            .unwrap_err();
        assert!(refused.contains("may be crossed at most 3 times"), "{refused}");
        assert!(refused.contains("exhausted"), "{refused}");
        assert!(refused.contains("workflow_skill"), "{refused}");
        // The cap stops the loop, not the task: an uncapped edge still moves,
        // on the verdict that was recorded for this stage.
        let moved = store
            .advance(&run.id, "merge-proposal", Some("review-merge"), None, now)
            .unwrap();
        assert_eq!(moved.stage, "merge-proposal");
        assert_eq!(moved.loop_count("review-fix"), 3);
    }

    #[test]
    fn a_differently_cased_edge_counts_and_caps_on_the_workflows_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
        let mut run = step(&store, &run, "review", Some("Implement-Review"), now);
        assert_eq!(run.loop_count("implement-review"), 1);
        assert_eq!(run.history.last().unwrap().edge.as_deref(), Some("implement-review"));
        // Each round spelled the caller's way, stored the workflow's way: a
        // differently-cased edge is the same edge, so it is the one the cap
        // watches rather than a second key nothing limits.
        for round in 1..=3 {
            run = step(&store, &run, "fix", Some("Review-Fix"), now);
            assert_eq!(run.loop_count("review-fix"), round);
            assert!(!run.loops.contains_key("Review-Fix"), "{:?}", run.loops);
            assert_eq!(run.history.last().unwrap().edge.as_deref(), Some("review-fix"));
            run = step(&store, &run, "review", Some("Fix-Review"), now);
        }
        // A fourth round: the verdict is recorded (the judge spelled the edge
        // the caller's way) and the cap still refuses the crossing.
        store
            .record_verdict(&run.id, Verdict::LoopBack, "still open", &[], "judge-chat", now)
            .unwrap();
        let refused = store
            .advance(&run.id, "fix", Some("REVIEW-FIX"), None, now)
            .unwrap_err();
        assert!(refused.contains("may be crossed at most 3 times"), "{refused}");
        assert!(refused.contains("exhausted"), "{refused}");
        let unchanged = store.get(&run.id).unwrap();
        assert_eq!(unchanged.stage, "review");
        assert_eq!(unchanged.loop_count("review-fix"), 3);
        // Three canonical keys and nothing else: `implement-review`,
        // `review-fix`, `fix-review`.
        assert_eq!(unchanged.loops.len(), 3, "{:?}", unchanged.loops);
        assert_eq!(unchanged.history.len(), 1 + 1 + 6);
    }

    #[test]
    fn a_finished_run_does_not_move_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
        let run = step(&store, &run, "done", Some("review-merge"), now);
        assert!(template_of(&run).is_finished(&run.stage));
        let refused = store.advance(&run.id, "implement", None, None, now).unwrap_err();
        assert!(refused.contains("does not move again"), "{refused}");
    }

    #[test]
    fn a_task_has_one_unfinished_run_and_a_restart_finds_it() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now();
        {
            let store = store(dir.path());
            let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
            step(&store, &run, "review", Some("implement-review"), now);
        }
        let reopened = store(dir.path());
        let run = reopened.of_task("chat:t1").expect("the run survived");
        assert_eq!(run.stage, "review");
        assert_eq!(run.loop_count("implement-review"), 1);
        // The same task cannot be started twice while it is unfinished.
        let refused = reopened.start(new_run("chat:t1", "t1"), now).unwrap_err();
        assert!(refused.contains("already has a run"), "{refused}");
        // Another task is another position.
        assert!(reopened.start(new_run("chat:t2", "t2"), now).is_ok());
    }

    #[test]
    fn a_chat_walks_one_run_even_when_the_task_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        assert!(store.start(new_run("the invoice work", "t1"), now).is_ok());
        // A different task id in the same chat is a second position a read could
        // not tell apart: refused, so `of_chat` has one answer.
        let refused = store
            .start(new_run("another task entirely", "t1"), now)
            .unwrap_err();
        assert!(refused.contains("this chat already walks a run"), "{refused}");
        // The same task in another chat is a second position for one task too.
        let refused = store
            .start(new_run("the invoice work", "t2"), now)
            .unwrap_err();
        assert!(refused.contains("already has a run"), "{refused}");
    }

    #[test]
    fn an_edge_the_workflow_does_not_count_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
        let run = hand_over(&store, &run, now);
        let refused = store
            .advance(&run.id, "review", Some("implement-reveiw"), None, now)
            .unwrap_err();
        assert!(refused.contains("is not an edge"), "{refused}");
        assert!(refused.contains("implement-review"), "{refused}");
        // Nothing moved, and nothing was counted.
        let unchanged = store.get(&run.id).unwrap();
        assert_eq!(unchanged.stage, "implement");
        assert!(unchanged.loops.is_empty());
        // The declared edges are the skill's, and they all count.
        let template = WorkflowTemplate::default_template();
        for edge in template.edges() {
            assert!(template.knows_edge(edge), "{edge}");
        }
    }

    #[test]
    fn two_writers_racing_out_of_one_stage_move_it_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
        let run = hand_over(&store, &run, now);
        let store = std::sync::Arc::new(store);
        let moved = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut racers = Vec::new();
        for _ in 0..8 {
            let store = store.clone();
            let moved = moved.clone();
            let id = run.id.clone();
            racers.push(std::thread::spawn(move || {
                if store
                    .advance(&id, "review", Some("implement-review"), None, now)
                    .is_ok()
                {
                    moved.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }));
        }
        for racer in racers {
            racer.join().unwrap();
        }
        // Validation runs under the same lock as the move: exactly one caller
        // was told the stage moved, and the ledger holds one step and one count.
        assert_eq!(moved.load(std::sync::atomic::Ordering::SeqCst), 1);
        let run = store.get(&run.id).unwrap();
        assert_eq!(run.stage, "review");
        assert_eq!(run.loop_count("implement-review"), 1);
        assert_eq!(run.history.len(), 2);
        // And on disk, not only in memory.
        assert!(WorkflowStore::open(dir.path()).get(&run.id).is_some());
    }

    #[test]
    fn an_unknown_workflow_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let mut new = new_run("chat:t1", "t1");
        new.workflow = "release-train".into();
        let refused = store.start(new, Utc::now()).unwrap_err();
        assert!(refused.contains("no such workflow `release-train`"), "{refused}");
        assert!(refused.contains("development"), "{refused}");
    }

    #[test]
    fn a_run_resolves_by_id_prefix_and_task() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let run = store.start(new_run("the invoice work", "t1"), Utc::now()).unwrap();
        assert_eq!(store.resolve("the invoice work").unwrap().id, run.id);
        assert_eq!(store.resolve(&run.id[..12]).unwrap().id, run.id);
        assert_eq!(store.resolve(&run.id).unwrap().id, run.id);
        assert!(store.resolve("nothing like it").is_err());
    }

    #[test]
    fn the_bundled_development_skill_names_every_stage_it_has() {
        let template = WorkflowTemplate::default_template();
        assert_eq!(template.id, "development");
        assert_eq!(template.entry, "implement");
        assert_eq!(template.terminal, "done");
        for stage in template.stages {
            assert!(template.skill.contains(stage), "the skill never says `{stage}`");
        }
        assert!(template.skill.contains("workflow_state"));
        assert!(template.skill.contains("advance"));
        assert!(template.skill.contains("workflow_criteria"));
        // Issue #87: the procedure names the machine's contracts and the tools
        // that satisfy them, so the markdown and the ledger cannot drift apart
        // without a test saying so.
        assert!(template.skill.contains("workflow_artifact"));
        assert!(template.skill.contains("workflow_judgment"));
        assert!(template.skill.contains("workflow_verdict"));
        for contract in template.contracts {
            assert!(
                template.skill.contains(contract.stage),
                "the skill never says `{}`",
                contract.stage
            );
            for name in contract.produces {
                assert!(
                    template.skill.contains(name),
                    "the skill never says what `{}` hands over: `{name}`",
                    contract.stage
                );
            }
        }
        assert!(template.is_judged("review"));
        assert!(template.is_judged("merge-proposal"));
        assert!(!template.is_judged("implement"));
        assert_eq!(template.produces("implement"), ["implementation-report"]);
        assert_eq!(template.produces("fix"), ["fix-report"]);
    }

    #[test]
    fn a_stage_refuses_to_move_while_its_declared_deliverable_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
        let refused = store
            .advance(&run.id, "review", Some("implement-review"), None, now)
            .unwrap_err();
        assert!(refused.contains("has not handed over"), "{refused}");
        assert!(
            refused.contains("implementation-report"),
            "the refusal names the missing deliverable: {refused}"
        );
        assert_eq!(store.get(&run.id).unwrap().stage, "implement");
        // A name the contract does not declare is refused too, naming what it
        // does declare.
        let refused = store
            .record_artifact(&run.id, "notes", None, "scratch", "chat:t1", now)
            .unwrap_err();
        assert!(refused.contains("is not a deliverable"), "{refused}");
        assert!(refused.contains("implementation-report"), "{refused}");
        // The declared one is written to the run's directory, recorded, and read
        // back after a restart.
        let run = hand_over(&store, &run, now);
        let artifact = run.artifact("implement", "implementation-report").expect("recorded");
        assert!(artifact.file.starts_with(&run.id), "{}", artifact.file);
        assert!(artifact.bytes > 0);
        assert_eq!(artifact.author, "t1");
        let reopened = WorkflowStore::open(dir.path());
        let again = reopened.get(&run.id).unwrap();
        let artifact = again
            .artifact("implement", "implementation-report")
            .expect("the deliverable survived the restart");
        let path = reopened.artifact_root().join(&artifact.file);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "the evidence, in full");
        // One deliverable per stage and name: a second hand-over is refused.
        let refused = store
            .record_artifact(
                &run.id,
                "implementation-report",
                None,
                "a different story",
                "chat:t1",
                now,
            )
            .unwrap_err();
        assert!(refused.contains("already handed over"), "{refused}");
        // And the move is allowed now.
        let moved = store
            .advance(&run.id, "review", Some("implement-review"), None, now)
            .unwrap();
        assert_eq!(moved.stage, "review");
    }

    #[test]
    fn a_judged_stage_refuses_to_move_without_a_verdict_and_never_takes_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
        let run = step(&store, &run, "review", Some("implement-review"), now);
        assert_eq!(run.stage, "review");
        // No verdict: the move is refused and names how one is obtained.
        let refused = store
            .advance(&run.id, "fix", Some("review-fix"), None, now)
            .unwrap_err();
        assert!(refused.contains("needs a judgment verdict"), "{refused}");
        assert!(refused.contains("workflow_judgment"), "{refused}");
        // The context that did the work cannot produce it — not by instruction,
        // by identity.
        let refused = store
            .record_verdict(&run.id, Verdict::Advance, "looks good to me", &[], "t1", now)
            .unwrap_err();
        assert!(refused.contains("cannot judge it"), "{refused}");
        assert!(store.get(&run.id).unwrap().verdicts.is_empty());
        let judged = store
            .record_verdict(&run.id, Verdict::Advance, "every criterion checked", &[], "judge-chat", now)
            .unwrap();
        let verdict = judged.verdicts.last().unwrap();
        assert_eq!(verdict.stage, "review");
        assert_eq!(verdict.judge, "judge-chat");
        assert_eq!(verdict.verdict, Verdict::Advance);
        assert_eq!(verdict.inputs, ["implementation-report"], "the evidence it judged");
        // The move spends it, and the step records which verdict allowed it.
        let moved = store
            .advance(&run.id, "fix", Some("review-fix"), None, now)
            .unwrap();
        assert_eq!(moved.stage, "fix");
        assert_eq!(
            moved.history.last().unwrap().verdict.as_deref(),
            Some(verdict.id.as_str())
        );
        // A non-judged stage needs no verdict: the fix hands over its report and
        // moves.
        let run = hand_over(&store, &moved, now);
        let run = store
            .advance(&run.id, "review", Some("fix-review"), None, now)
            .unwrap();
        assert_eq!(run.stage, "review");
        assert_eq!(run.verdicts.len(), 1, "no verdict was needed for `fix`");
        // Entering review again needs a fresh one: the first was spent.
        let refused = store
            .advance(&run.id, "merge-proposal", Some("review-merge"), None, now)
            .unwrap_err();
        assert!(refused.contains("needs a judgment verdict"), "{refused}");
    }

    #[test]
    fn an_escalated_judgment_waits_for_the_person_and_a_person_verdict_moves_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
        let run = step(&store, &run, "review", Some("implement-review"), now);
        let escalated = store
            .record_verdict(
                &run.id,
                Verdict::Escalate,
                "the criterion about data loss cannot be checked here",
                &[],
                "judge-chat",
                now,
            )
            .unwrap();
        let escalation = escalated.verdicts.last().unwrap().id.clone();
        assert_eq!(escalated.verdicts.last().unwrap().verdict, Verdict::Escalate);
        let refused = store
            .advance(&run.id, "merge-proposal", Some("review-merge"), None, now)
            .unwrap_err();
        assert!(refused.contains("escalated"), "{refused}");
        assert!(refused.contains("waits for the person"), "{refused}");
        assert_eq!(store.get(&run.id).unwrap().stage, "review");
        // The person answers the escalation with their own verdict: that one is
        // the verdict the move reads, and the escalation stays in the ledger as
        // the record of what could not be judged here.
        let answered = store
            .record_verdict(
                &run.id,
                Verdict::Advance,
                "I read the report and accept it",
                &[],
                "person",
                now,
            )
            .unwrap();
        assert_eq!(answered.verdicts.len(), 2);
        assert_eq!(
            answered.unspent_verdict("review").map(|verdict| verdict.id.as_str()),
            answered.verdicts.last().map(|verdict| verdict.id.as_str()),
            "the person's answer is the one a move can be made on"
        );
        let moved = store
            .advance(&run.id, "merge-proposal", Some("review-merge"), None, now)
            .unwrap();
        assert_eq!(moved.stage, "merge-proposal");
        assert_eq!(
            moved.history.last().unwrap().verdict.as_deref(),
            answered.verdicts.last().map(|verdict| verdict.id.as_str())
        );
        let kept = moved
            .verdicts
            .iter()
            .find(|verdict| verdict.id == escalation)
            .expect("the escalation is still readable after the move");
        assert_eq!(kept.judge, "judge-chat");
    }

    #[test]
    fn a_judgment_is_built_for_one_stage_and_read_back_by_its_chat() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = Utc::now();
        let run = store.start(new_run("chat:t1", "t1"), now).unwrap();
        // `implement` declares no judgment: asking for one is refused by name.
        let refused = store
            .begin_judgment(&run.id, "judge-chat", now)
            .unwrap_err();
        assert!(refused.contains("declares no judgment"), "{refused}");
        let run = step(&store, &run, "review", Some("implement-review"), now);
        // The run's own chat is not a judging context.
        let refused = store.begin_judgment(&run.id, "t1", now).unwrap_err();
        assert!(refused.contains("cannot judge it"), "{refused}");
        let assigned = store.begin_judgment(&run.id, "judge-chat", now).unwrap();
        let judgment = assigned.judgment.as_ref().expect("assigned");
        assert_eq!(judgment.stage, "review");
        assert_eq!(judgment.chat_id, "judge-chat");
        assert!(judgment.sent_at.is_none());
        assert_eq!(store.of_judge("judge-chat").map(|run| run.id), Some(run.id.clone()));
        assert!(store.of_judge("t1").is_none());
        // One stage, one judge: a second assignment while the first runs is a
        // refusal that names the chat already working on it.
        let refused = store.begin_judgment(&run.id, "another-judge", now).unwrap_err();
        assert!(refused.contains("already running"), "{refused}");
        let sent = store.mark_judgment_sent(&run.id, now).unwrap();
        assert!(sent.judgment.as_ref().unwrap().sent_at.is_some());
    }
}
