//! Forge publication for workflow stages (issue #292).
//!
//! A template declares *what* the engine writes where, at which stage's gate
//! ([`zeron_proto::workflow::PublishStep`]); this module is the *how* — the one
//! seam between "a stage declared a forge step" and "a forge was written to", so
//! the engine's dispatch can be exercised without a network and the app can
//! substitute a reader for a fake checkout.
//!
//! Two rules the shape keeps:
//!
//! - **The engine writes, not the bot.** The step runs inside `advance`, from
//!   the run's own ledger row, so what was published and which verdict it
//!   carried are recorded facts rather than the model's account of them.
//! - **Publication is a gate, not advice.** A step that the forge refuses
//!   refuses the move that asked for it, and the refusal names the reason.
//!
//! The real implementation is [`crate::source_control::GitHubForge`]; the
//! composers here build the text it posts, so the same words can be checked
//! without a forge.

use std::path::PathBuf;

use async_trait::async_trait;
use zeron_proto::workflow::{
    PublishStep, WorkflowArtifact, WorkflowRun, WorkflowTemplate, WorkflowVerdict,
};

/// One forge write the engine was asked to make for a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishRequest {
    /// The declared step.
    pub step: PublishStep,
    /// The checkout the run works in. `None` for a run that names none (a task
    /// started in a bot's home): the real forge refuses that by name rather
    /// than guessing a repository.
    pub cwd: Option<PathBuf>,
    /// The run the step belongs to, and the stage visit it runs at: what the
    /// ledger row is recorded under.
    pub run_id: String,
    /// The workflow's id (`development`, or a bot's own).
    pub workflow: String,
    pub stage: String,
    pub visit: u32,
    /// The pull request's title, for `publish-pr`.
    pub title: String,
    /// The pull request's body, or the review's body: the composed text.
    pub body: String,
    /// The pull request a `post-review` writes to, when the run published one.
    pub pull_request: Option<String>,
}

/// What a forge answered: the URL of what it wrote, and one line for the ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishReceipt {
    pub url: String,
    pub detail: String,
}

/// Why a declared step did not produce a receipt.
///
/// The two are not the same question. **Unavailable** means the run has nowhere
/// to publish to — no checkout, a checkout that is not a Git repository, a
/// remote that names no GitHub repository, or no pull request to review — which
/// a template may accept (`on_unavailable: skip`, the default: ADR 0061). **Failed**
/// means the forge was reachable and refused, which no policy forgives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishFailure {
    /// There is no forge to write to for this run.
    Unavailable(String),
    /// The forge was asked and refused, or the call broke.
    Failed(String),
}

impl PublishFailure {
    /// Whether this is "nowhere to publish to" rather than a refusal.
    pub fn is_unavailable(&self) -> bool {
        matches!(self, PublishFailure::Unavailable(_))
    }

    /// The reason, without the classification.
    pub fn reason(&self) -> &str {
        match self {
            PublishFailure::Unavailable(reason) | PublishFailure::Failed(reason) => reason,
        }
    }
}

impl std::fmt::Display for PublishFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.reason())
    }
}

impl From<String> for PublishFailure {
    fn from(reason: String) -> Self {
        PublishFailure::Failed(reason)
    }
}

impl From<&str> for PublishFailure {
    fn from(reason: &str) -> Self {
        PublishFailure::Failed(reason.to_string())
    }
}

/// The seam a workflow's declared forge steps go through.
///
/// `publish` is the only write, because a step is a write and the engine does
/// not retry it: a failure is a refusal the move reports, not something to
/// attempt twice — the same rule `GitHubCli::post_comment` keeps for the rest
/// of source control.
///
/// `pull_request_merged` is the one *read* the engine makes here (issue #354):
/// a `mergeMode: confirm` run's last move waits for the person, and merging the
/// pull request the run published is that word already given — the person did
/// the thing the run was waiting to be allowed to record. It defaults to
/// `Unavailable`, so a forge that cannot answer (another provider, a scripted
/// one in a test) leaves the run waiting for a verdict exactly as before.
#[async_trait]
pub trait ForgePublisher: Send + Sync {
    async fn publish(
        &self,
        request: PublishRequest,
    ) -> Result<PublishReceipt, PublishFailure>;

    /// Whether the pull request at `url` has been merged.
    async fn pull_request_merged(&self, url: &str) -> Result<bool, PublishFailure> {
        Err(PublishFailure::Unavailable(format!(
            "this engine cannot read whether {url} was merged: it waits for the person's own \
             verdict instead"
        )))
    }
}

/// The pull request a stage's `publish-pr` opens: its title and body.
///
/// The body is the run's own record — the frozen criteria, the deliverables the
/// stage handed over, and where the walk stands — so the person's forge shows
/// what the reviewer was given rather than a summary of it. Deterministic: two
/// attempts at the same stage visit compose the same text, and the ledger keeps
/// the first one that landed.
pub fn pull_request_text(
    run: &WorkflowRun,
    template: &WorkflowTemplate,
    stage: &str,
) -> (String, String) {
    let report = template
        .produces(stage)
        .first()
        .and_then(|name| run.owed_artifact(stage, name));
    let title = report
        .map(|artifact| artifact.summary.trim())
        .filter(|summary| !summary.is_empty())
        .map(|summary| summary.lines().next().unwrap_or(summary).trim().to_string())
        .map(|summary| summary.chars().take(120).collect::<String>())
        .unwrap_or_else(|| format!("{}: {}", template.title, run.task_id));
    let mut body = String::new();
    body.push_str(&format!(
        "## Workflow\n\nRun `{}` walks the `{}` workflow (task `{}`), and this pull request is \
         what stage `{}` handed over.\n",
        run.id, run.workflow, run.task_id, stage
    ));
    if run.criteria.is_empty() {
        body.push_str("\nNo acceptance criteria were frozen for this task.\n");
    } else {
        body.push_str("\n### Acceptance criteria (frozen at the start)\n\n");
        for criterion in &run.criteria {
            body.push_str(&format!("- {criterion}\n"));
        }
    }
    let handed: Vec<&WorkflowArtifact> = run.artifacts_of(stage).collect();
    body.push_str("\n### Handed over\n\n");
    if handed.is_empty() {
        body.push_str("Stage `");
        body.push_str(stage);
        body.push_str("` declares no deliverables.\n");
    } else {
        for artifact in handed {
            body.push_str(&format!(
                "- `{}` (visit {}) — {}\n",
                artifact.name, artifact.visit, artifact.summary.trim()
            ));
        }
    }
    body.push_str("\n### Where the walk stands\n\n");
    for step in run.history.iter().rev().take(8).collect::<Vec<_>>().iter().rev() {
        let edge = step
            .edge
            .as_deref()
            .map(|edge| format!(" ({edge})"))
            .unwrap_or_default();
        body.push_str(&format!("- `{}`{edge}\n", step.to));
    }
    body.push_str(
        "\n_Published by crosspond's engine at the stage's gate (issue #292); the review on this \
         pull request is the reviewer thread's verdict._\n",
    );
    (title, body)
}

/// The body a stage's `post-review` posts: the reviewer's verdict, with the run,
/// the stage visit and the thread it came from — provenance a reader can check
/// against the ledger rather than take on the author's word.
pub fn review_text(
    run: &WorkflowRun,
    template: &WorkflowTemplate,
    stage: &str,
    visit: u32,
    verdict: &WorkflowVerdict,
) -> String {
    let mut body = String::new();
    body.push_str(&format!(
        "**`{stage}` verdict: `{}`** — workflow run `{}` (`{}`), stage visit {visit}\n\n{}\n",
        verdict.verdict.as_str(),
        run.id,
        template.title,
        verdict.reason.trim()
    ));
    if !verdict.scores.is_empty() {
        body.push_str("\n**Scored**\n\n");
        for score in &verdict.scores {
            let mark = match (score.pass, score.score) {
                (Some(pass), _) => {
                    if pass {
                        "pass".to_string()
                    } else {
                        "fail".to_string()
                    }
                }
                (None, Some(score)) => format!("{score}/100"),
                (None, None) => "—".to_string(),
            };
            let note = if score.note.trim().is_empty() {
                String::new()
            } else {
                format!(" — {}", score.note.trim())
            };
            body.push_str(&format!("- `{}`: {mark}{note}\n", score.criterion));
        }
    }
    if !verdict.inputs.is_empty() {
        body.push_str("\n**Judged on**\n\n");
        for input in &verdict.inputs {
            body.push_str(&format!("- `{input}`\n"));
        }
    }
    match (verdict.thread.as_deref(), verdict.subbot.as_deref()) {
        (Some(thread), Some(subbot)) => body.push_str(&format!(
            "\nRecorded by the reviewer thread `{thread}` (subbot `{subbot}`) at {}.\n",
            verdict.at.to_rfc3339()
        )),
        (Some(thread), None) => body.push_str(&format!(
            "\nRecorded by the reviewer thread `{thread}` at {}.\n",
            verdict.at.to_rfc3339()
        )),
        _ => body.push_str(&format!(
            "\nRecorded as the person's own verdict (`judge: {}`) at {}.\n",
            verdict.judge,
            verdict.at.to_rfc3339()
        )),
    }
    body.push_str(
        "\n_Posted by crosspond's engine at the stage's gate (issue #292): the verdict is the \
         reviewer's, and this pull request is where the person's forge reads it._\n",
    );
    body
}
