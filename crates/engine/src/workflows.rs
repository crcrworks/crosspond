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
//! already in, a rewritten acceptance criterion, and a loop count going down are
//! all refused by name. Reading is free.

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

/// One loop edge a workflow counts, and the number of traversals after which
/// the skill says to stop looping and ask the person.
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
    loops: &[WorkflowLoop {
        edge: "review-fix",
        limit: Some(3),
    }],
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

/// The durable ledger. Every method writes before it returns, so a caller that
/// has an answer has it on disk.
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
        if let Some(existing) = self.of_task(task_id)
            && !template_of(&existing).is_finished(&existing.stage)
        {
            return Err(format!(
                "task `{task_id}` already has a run in `{}` ({}); advance or finish that one \
                 instead of starting a second",
                existing.stage, existing.id
            ));
        }
        let criteria = clean_criteria(&new.criteria);
        let note = clean_note(new.note);
        let run = WorkflowRun {
            id: format!("workflow-{}", crate::new_id()),
            task_id: task_id.to_string(),
            chat_id: new.chat_id,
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
        Ok(self.update(move |state| {
            state.runs.push(run.clone());
            run
        }))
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
        let Some(run) = self.get(id) else {
            return Err(format!("no such workflow run: {id}"));
        };
        if let Some(frozen_at) = run.criteria_frozen_at {
            return Err(format!(
                "workflow run {id} froze its acceptance criteria at {}: they are read-only \
                 (a changed goal is a new task, not a rewrite of this one)",
                frozen_at.to_rfc3339()
            ));
        }
        let frozen = clean_criteria(criteria);
        if frozen.is_empty() {
            return Err(
                "frozen criteria need at least one item: what makes this task done, one per \
                 item"
                    .into(),
            );
        }
        self.change(id, |run| {
            run.criteria = frozen;
            run.criteria_frozen_at = Some(now);
            run.updated_at = now;
        })
        .and_then(|()| self.get(id))
        .ok_or_else(|| format!("no such workflow run: {id}"))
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
        let Some(run) = self.get(id) else {
            return Err(format!("no such workflow run: {id}"));
        };
        let template = template_of(&run);
        let to = to.trim();
        if to.is_empty() {
            return Err("advance needs the stage to move to".into());
        }
        let Some(stage) = template.stage_name(to) else {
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
        let edge = edge
            .map(str::trim)
            .filter(|edge| !edge.is_empty())
            .map(str::to_string);
        let note = clean_note(note.map(str::to_string));
        let from = run.stage.clone();
        let changed = self.change(id, |run| {
            if let Some(edge) = edge.as_deref() {
                let count = run.loops.get(edge).copied().unwrap_or(0);
                run.loops.insert(edge.to_string(), count.saturating_add(1));
            }
            run.stage = stage.to_string();
            run.history.push(WorkflowStep {
                from: Some(from.clone()),
                to: stage.to_string(),
                edge: edge.clone(),
                note: note.clone(),
                at: now,
            });
            if run.history.len() > KEEP_STEPS {
                let excess = run.history.len() - KEEP_STEPS;
                run.history.drain(..excess);
            }
            run.updated_at = now;
        });
        changed
            .and_then(|()| self.get(id))
            .ok_or_else(|| format!("no such workflow run: {id}"))
    }

    fn change(&self, id: &str, change: impl FnOnce(&mut WorkflowRun)) -> Option<()> {
        self.update(|state| {
            let run = state.runs.iter_mut().find(|run| run.id == id)?;
            change(run);
            Some(())
        })
    }

    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = lock(&self.inner.state);
        let out = change(&mut state);
        prune(&mut state);
        let written = serde_json::to_vec(&*state)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                let tmp = self.inner.path.with_extension("json.tmp");
                std::fs::write(&tmp, bytes)?;
                std::fs::rename(&tmp, &self.inner.path)
            });
        if let Err(error) = written {
            tracing::error!(%error, "workflows weren't saved");
        }
        out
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
