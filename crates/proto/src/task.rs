//! Tasks: the container that groups the thread(s) of one unit of work.
//!
//! A task is **pure data**, not a third executor (ADR 0022). Execution entities
//! stay exactly two — a [`crate::Bot`] and a chat (`Thread` is a chat with a
//! parent, [`crate::bot_thread::BotThread`]). A task names what a bot is trying
//! to get done, holds the threads doing it, and says where it stands; nothing
//! here runs anything, and no engine task drives it.
//!
//! Why the row exists at all: a bot already hands work to threads, and a
//! workflow already remembers a stage — but "these two threads, and the review
//! round they are in, are one piece of work called *fix the invoice import*"
//! lived only in the bot's prose, so a compaction lost it and a sidepane could
//! not draw it. The ledger is that sentence, made durable.
//!
//! Two shapes are deliberate:
//!
//! - **Workflow attachment is 0..1.** A task carries the id of a bundled
//!   workflow template ([`crate::Task::workflow`]) or none. Simple research is
//!   a workflowless task — the bot spawns a thread, the thread finishes, the
//!   task closes. A workflow-attached task (development) walks the stages
//!   ADR 0021 describes, in a [`crate::WorkflowRun`] whose `taskId` is this
//!   task's id.
//! - **Acceptance criteria belong to the task, frozen.** When a workflow is
//!   attached the criteria are required and written once, with
//!   [`Task::criteria_frozen_at`]. Nothing in the engine may rewrite them: the
//!   point is that the goal agreed before the work started cannot quietly get
//!   easier halfway through. A workflowless task needs no frozen criteria —
//!   there are no stages to judge it against.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// How many threads one task may hold. A task is one unit of work; a bot that
/// wants to fan out wider is really describing several tasks, and asking for
/// more is refused by name rather than silently trimmed.
pub const MAX_THREADS: usize = 12;

/// One thread a task holds: the row the engine started and the chat that is it.
///
/// Both ids are kept because both are used: the thread id is what
/// `bot_thread_status` and the engine's thread ledger answer to, and the chat id
/// is the whole of what the thread *is* (its title, diff, branch move as the
/// chat does). A closed task keeps these rows: closing a task never deletes the
/// work that made it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskThread {
    pub thread_id: String,
    pub chat_id: String,
    /// When it joined the task (a task starts with one and may gain more).
    pub added_at: DateTime<Utc>,
}

/// Where a task stands. The minimal set agreed for this slice: it is the
/// sidepane's word, not a state machine the engine adjudicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskStatus {
    /// Written down, before the work starts: `StartTask` creates a task whose
    /// thread is already started, so a fresh task is `inProgress`, and `open` is
    /// where `SetTaskStatus` puts work the bot records but has not begun.
    Open,
    /// Work is in flight.
    InProgress,
    /// Blocked on the person (a question, a decision, an approval).
    WaitingUser,
    /// Parked on a durable workflow wait the engine watches and will wake the
    /// run for (issue #845): nobody human is being asked, and it is not plain
    /// work in flight either.
    WaitingWorkflow,
    /// The work is done, and the bot said so.
    Done,
    /// Abandoned (superseded, no longer wanted, the work went elsewhere).
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::InProgress => "inProgress",
            Self::WaitingUser => "waitingUser",
            Self::WaitingWorkflow => "waitingWorkflow",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }

    /// The status a caller's spelling names (`in_progress`, `in-progress` and
    /// `inProgress` all land on [`TaskStatus::InProgress`]).
    pub fn parse(text: &str) -> Option<Self> {
        let folded: String = text
            .trim()
            .chars()
            .filter(|c| *c != '-' && *c != '_' && *c != ' ')
            .flat_map(char::to_lowercase)
            .collect();
        match folded.as_str() {
            "open" => Some(Self::Open),
            "inprogress" | "running" | "working" => Some(Self::InProgress),
            "waitinguser" | "waiting" | "blocked" => Some(Self::WaitingUser),
            "waitingworkflow" | "waitingcondition" => Some(Self::WaitingWorkflow),
            "done" | "completed" | "complete" => Some(Self::Done),
            "cancelled" | "canceled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    /// Done and cancelled end a task: the row stays, its status does not move
    /// again.
    pub fn is_closed(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }
}

/// One GitHub issue linked to a task (issue #861): the task's address in the
/// person's forge. Status (open/closed) is resolved from GitHub when shown, not
/// stored here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskIssue {
    /// The issue's canonical GitHub address.
    pub url: String,
    /// Its number in that repository.
    pub number: u64,
}

impl TaskIssue {
    /// Read an issue reference a caller gave: a GitHub issue URL
    /// (`https://github.com/owner/repo/issues/N`) or `owner/repo#N`. A bare
    /// `#N` is refused because the task does not know which repository it is
    /// in; a workflow's filed issue already carries its URL.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("name the GitHub issue: its URL, or owner/repo#N".into());
        }
        let (owner, repo, number) = if let Some(rest) = text
            .strip_prefix("https://github.com/")
            .or_else(|| text.strip_prefix("http://github.com/"))
        {
            let rest = rest.split(['?', '#']).next().unwrap_or(rest);
            let parts: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
            if parts.len() != 4 || parts[2] != "issues" {
                return Err(format!(
                    "`{text}` is not a GitHub issue URL: use https://github.com/owner/repo/issues/N or owner/repo#N"
                ));
            }
            let number = parse_issue_number(parts[3])?;
            (parts[0], parts[1], number)
        } else if let Some((repo_part, number_part)) = text.split_once('#') {
            let parts: Vec<&str> = repo_part.split('/').collect();
            if parts.len() != 2 {
                return Err(format!(
                    "`{text}` is not a GitHub issue reference: use https://github.com/owner/repo/issues/N or owner/repo#N"
                ));
            }
            let number = parse_issue_number(number_part)?;
            (parts[0], parts[1], number)
        } else {
            return Err(format!(
                "`{text}` is not a GitHub issue reference: use https://github.com/owner/repo/issues/N or owner/repo#N"
            ));
        };
        let valid = |part: &str| {
            !part.is_empty()
                && part.len() <= 100
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                && part != "."
                && part != ".."
        };
        if !valid(owner) || !valid(repo) {
            return Err(format!(
                "`{text}` does not name a GitHub repository (owner/repo)"
            ));
        }
        Ok(Self {
            url: format!("https://github.com/{owner}/{repo}/issues/{number}"),
            number,
        })
    }
}

fn parse_issue_number(text: &str) -> Result<u64, String> {
    let number = text
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("`{text}` is not an issue number"))?;
    if number == 0 {
        return Err("an issue number is 1 or more".into());
    }
    Ok(number)
}

/// One task: a bot's unit of work, with the threads doing it and where it
/// stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    /// The row's id (`task-…`). A workflow run started for this task carries it
    /// as its `taskId`, which is how a stage read finds the work.
    pub task_id: String,
    /// Whose work this is: the bot the user talks to.
    pub bot_id: String,
    /// The bot's conversation the task belongs to (and where its threads'
    /// results come back to).
    pub parent_chat_id: String,
    /// The turn of that conversation that started it, when it had one: the
    /// cohort rule threads follow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_turn_id: Option<String>,
    /// What it is, in the person's or the bot's words. One line: this is the
    /// header a sidepane draws.
    pub title: String,
    pub status: TaskStatus,
    /// The bundled workflow attached to this task (`development`), or none for
    /// a plain task with no stages to walk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    /// The run in the workflow ledger (`workflows.json`) this task walks, when
    /// one is attached: where its stage and loop counts live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_run_id: Option<String>,
    /// The acceptance criteria, as agreed before the work started. Written once
    /// with the task when a workflow is attached; never rewritten.
    #[serde(default)]
    pub criteria: Vec<String>,
    /// When the criteria were frozen. `None` on a workflowless task (it has
    /// none to freeze) and on a workflow task that somehow carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub criteria_frozen_at: Option<DateTime<Utc>>,
    /// Whether the status standing on this row is the run's word rather than the
    /// bot's (issue #339): the engine put the task in `waitingUser` because the
    /// run is waiting on the person — a `confirm` workflow's last move, an
    /// escalated judgment — and only a wait it put there is a wait it takes back
    /// when the run moves on. A status a caller set is left alone.
    #[serde(default)]
    pub run_waiting: bool,
    /// The GitHub issue this task is working on (issue #861), when linked.
    /// Explicit links are kept; a workflow's filed issue fills it only when it
    /// is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<TaskIssue>,
    /// The threads doing this task's work, oldest first. Closing the task keeps
    /// them.
    #[serde(default)]
    pub threads: Vec<TaskThread>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// When it was closed (`done`/`cancelled`), once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<DateTime<Utc>>,
}

impl Task {
    /// Still a piece of work the bot owes: open, in progress, or waiting on the
    /// person.
    pub fn is_open(&self) -> bool {
        !self.status.is_closed()
    }

    /// Whether this task walks a workflow.
    pub fn has_workflow(&self) -> bool {
        self.workflow.as_deref().is_some_and(|id| !id.trim().is_empty())
    }

    /// Whether the criteria are frozen (a workflow task always is; a plain task
    /// has none).
    pub fn criteria_frozen(&self) -> bool {
        self.criteria_frozen_at.is_some()
    }

    /// The chat the task's work is in right now: its newest thread's. What a
    /// sidepane opens when the person clicks the task.
    pub fn current_chat(&self) -> Option<&str> {
        self.threads.last().map(|thread| thread.chat_id.as_str())
    }

    /// Whether this task holds that chat (one of its threads).
    pub fn holds_chat(&self, chat_id: &str) -> bool {
        self.threads.iter().any(|thread| thread.chat_id == chat_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task() -> Task {
        let now = Utc::now();
        Task {
            task_id: "task-1".into(),
            bot_id: "ada".into(),
            parent_chat_id: "ada-chat".into(),
            parent_turn_id: None,
            title: "fix the invoice import".into(),
            status: TaskStatus::Open,
            workflow: Some("development".into()),
            workflow_run_id: Some("workflow-1".into()),
            criteria: vec!["the importer accepts the sample file".into()],
            criteria_frozen_at: Some(now),
            run_waiting: false,
            issue: Some(TaskIssue {
                url: "https://github.com/acme/crosspond/issues/861".into(),
                number: 861,
            }),
            threads: vec![TaskThread {
                thread_id: "t-1".into(),
                chat_id: "child".into(),
                added_at: now,
            }],
            created_at: now,
            updated_at: now,
            closed_at: None,
        }
    }

    #[test]
    fn a_task_round_trips_and_knows_what_it_holds() {
        let task = task();
        let bytes = serde_json::to_vec(&task).unwrap();
        let back: Task = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back, task);
        assert!(back.is_open());
        assert!(back.has_workflow());
        assert!(back.criteria_frozen());
        assert_eq!(back.current_chat(), Some("child"));
        assert!(back.holds_chat("child"));
        assert!(!back.holds_chat("another"));
        assert_eq!(back.issue.as_ref().map(|issue| issue.number), Some(861));
    }

    #[test]
    fn a_task_issue_parses_from_a_url_or_owner_repo_shorthand() {
        let url = TaskIssue::parse("https://github.com/acme/crosspond/issues/861").unwrap();
        let short = TaskIssue::parse("acme/crosspond#861").unwrap();
        assert_eq!(url, short);
        assert_eq!(url.url, "https://github.com/acme/crosspond/issues/861");
        assert_eq!(url.number, 861);
        assert!(TaskIssue::parse("#861").is_err());
        assert!(TaskIssue::parse("https://github.com/acme/crosspond/pull/861").is_err());
        assert!(TaskIssue::parse("acme/crosspond#0").is_err());
    }

    #[test]
    fn a_workflowless_task_needs_no_frozen_criteria() {
        let mut task = task();
        task.workflow = None;
        task.workflow_run_id = None;
        task.criteria.clear();
        task.criteria_frozen_at = None;
        assert!(!task.has_workflow());
        assert!(!task.criteria_frozen());
        let back: Task = serde_json::from_slice(&serde_json::to_vec(&task).unwrap()).unwrap();
        assert_eq!(back, task);
    }

    #[test]
    fn statuses_parse_from_the_spellings_a_caller_might_use() {
        assert_eq!(TaskStatus::parse("in_progress"), Some(TaskStatus::InProgress));
        assert_eq!(TaskStatus::parse("In-Progress"), Some(TaskStatus::InProgress));
        assert_eq!(TaskStatus::parse("waiting user"), Some(TaskStatus::WaitingUser));
        assert_eq!(TaskStatus::parse("Done"), Some(TaskStatus::Done));
        assert_eq!(TaskStatus::parse("shipped"), None);
        assert!(TaskStatus::Done.is_closed());
        assert!(TaskStatus::Cancelled.is_closed());
        assert!(!TaskStatus::Open.is_closed());
        assert_eq!(TaskStatus::WaitingUser.as_str(), "waitingUser");
    }
}
