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
use zeron_proto::workflow::{WorkflowRun, WorkflowStep};

/// The bundled `development` procedure, as data: the bot reads it with the
/// `workflow_skill` tool (or straight from this crate).
pub const DEVELOPMENT_SKILL: &str = include_str!("../skills/development.md");

/// How many stage transitions one run's history keeps (the audit trail a
/// sidepane shows; older ones fall off the front).
const KEEP_STEPS: usize = 100;

/// Finished runs kept in the ledger. An unfinished one is never pruned: it is
/// the position a restart has to find.
const KEEP_FINISHED: usize = 500;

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
                    at: now,
                }],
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
        let run = store.advance(&run.id, "review", Some("implement-review"), None, now).unwrap();
        let run = store.advance(&run.id, "fix", Some("review-fix"), None, now).unwrap();
        let run = store.advance(&run.id, "review", Some("fix-review"), None, now).unwrap();
        let run = store.advance(&run.id, "fix", Some("review-fix"), None, now).unwrap();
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
        let mut run = store
            .advance(&run.id, "review", Some("implement-review"), None, now)
            .unwrap();
        // The skill's three rounds, and every one of them lands.
        for round in 1..=3 {
            run = store.advance(&run.id, "fix", Some("review-fix"), None, now).unwrap();
            assert_eq!(run.loop_count("review-fix"), round);
            run = store.advance(&run.id, "review", Some("fix-review"), None, now).unwrap();
        }
        // The fourth is refused by name, and nothing is counted or moved.
        let refused = store
            .advance(&run.id, "fix", Some("review-fix"), None, now)
            .unwrap_err();
        assert!(refused.contains("may be crossed at most 3 times"), "{refused}");
        assert!(refused.contains("exhausted"), "{refused}");
        assert!(refused.contains("workflow_skill"), "{refused}");
        let unchanged = store.get(&run.id).unwrap();
        assert_eq!(unchanged.stage, "review");
        assert_eq!(unchanged.loop_count("review-fix"), 3);
        // The entry step, implement → review, and three fix rounds of two moves.
        assert_eq!(unchanged.history.len(), 1 + 1 + 6);
        // The cap stops the loop, not the task: an uncapped edge still moves.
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
        let mut run = store
            .advance(&run.id, "review", Some("Implement-Review"), None, now)
            .unwrap();
        assert_eq!(run.loop_count("implement-review"), 1);
        assert_eq!(run.history.last().unwrap().edge.as_deref(), Some("implement-review"));
        // Each round spelled the caller's way, stored the workflow's way: a
        // differently-cased edge is the same edge, so it is the one the cap
        // watches rather than a second key nothing limits.
        for round in 1..=3 {
            run = store.advance(&run.id, "fix", Some("Review-Fix"), None, now).unwrap();
            assert_eq!(run.loop_count("review-fix"), round);
            assert!(!run.loops.contains_key("Review-Fix"), "{:?}", run.loops);
            assert_eq!(run.history.last().unwrap().edge.as_deref(), Some("review-fix"));
            run = store.advance(&run.id, "review", Some("Fix-Review"), None, now).unwrap();
        }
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
        let run = store.advance(&run.id, "done", Some("review-merge"), None, now).unwrap();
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
            store
                .advance(&run.id, "review", Some("implement-review"), None, now)
                .unwrap();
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
    }
}
