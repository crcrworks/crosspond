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
    Integration, PublishStep, WorkflowArtifact, WorkflowRun, WorkflowTemplate, WorkflowVerdict,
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
    /// The pull request's title, for `publish-pr`, or the issue's title, for
    /// `publish-issue`.
    pub title: String,
    /// The pull request's body, or the review's body: the composed text.
    pub body: String,
    /// The run's **own words** for a `publish-issue`, never the engine's
    /// composition of them (issue #362, review round 1): the frozen criteria
    /// and the start `note`, which is where a person's existing reference
    /// lives. `title`/`body` are what the engine wrote *for* the forge and may
    /// carry provenance the run never said, so adoption reads this and nothing
    /// else — the engine's own words are not a reference.
    pub references: Vec<String>,
    /// The pull request a `post-review` writes to, when the run published one.
    pub pull_request: Option<String>,
}

/// What a forge answered: the URL of what it wrote, one line for the ledger,
/// and — for `publish-issue` — the number the pull request links with
/// `Closes #n` (issue #362).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishReceipt {
    pub url: String,
    pub detail: String,
    /// The issue number a `publish-issue` filed or adopted.
    pub number: Option<u64>,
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
/// of source control. A `merge-pr` step is one such write (issue #377), and it
/// is idempotent at the forge rather than retried here: a pull request that is
/// already merged is the receipt, so a gate that races the person's own merge
/// finishes instead of failing.
///
/// `pull_request_merged` is the one *read* the engine makes here (issue #354):
/// a `mergeMode: confirm` run's last move waits for the person, and merging the
/// pull request the run published is that word already given — the person did
/// the thing the run was waiting to be allowed to record. It defaults to
/// `Unavailable`, so a forge that cannot answer (another provider, a scripted
/// one in a test) leaves the run waiting for a verdict exactly as before.
#[async_trait]
pub trait ForgePublisher: Send + Sync {
    async fn publish(&self, request: PublishRequest) -> Result<PublishReceipt, PublishFailure>;

    /// Whether the pull request at `url` has been merged.
    async fn pull_request_merged(&self, url: &str) -> Result<bool, PublishFailure> {
        Err(PublishFailure::Unavailable(format!(
            "this engine cannot read whether {url} was merged: it waits for the person's own \
             verdict instead"
        )))
    }

    /// Land the work without a pull request (issue #1146): the local-ff
    /// counterpart of `merge-pr`, used when the template's `integration` is
    /// `local-ff`. It rebases the work branch onto the base branch and
    /// fast-forward pushes it, recording the same gate and decision as the PR
    /// path. A publisher that implements only GitHub PRs refuses this as
    /// `Failed` rather than letting the run finish unintegrated.
    async fn integrate_local(&self, request: PublishRequest) -> Result<PublishReceipt, PublishFailure> {
        let _ = request;
        Err(PublishFailure::Failed(
            "this forge cannot integrate locally: it publishes pull requests only, so the \
             template's `integration: local-ff` has nowhere to land the work"
                .into(),
        ))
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
    // The task's issue, when the run filed or adopted one (issue #362): the
    // pull request closes what the work was filed against, so the person's
    // forge has one thread rather than two that nobody joined up. Composed from
    // the ledger row — the browser is not asked to remember it.
    if let Some(number) = run.published_issue_number() {
        body.push_str(&format!("Closes #{number}\n\n"));
    }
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
                artifact.name,
                artifact.visit,
                artifact.summary.trim()
            ));
        }
    }
    // The same UI-screenshot check as `.github/pull_request_template.md`: a
    // pull request the engine opens through `gh api` does not pass through the
    // forge's template picker, so the composer carries the line itself.
    body.push_str(
        "\n### UI screenshots\n\n- [ ] UI screenshots attached (before/after), or noted why not \
         applicable / not capturable\n",
    );
    body.push_str("\n### Where the walk stands\n\n");
    for step in run
        .history
        .iter()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .iter()
        .rev()
    {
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

/// The issue a run's `publish-issue` files (issue #362): its title and body,
/// composed from the run's own record as the pull request's is.
///
/// The body is what the run already knows better than any caller: the frozen
/// criteria (the person's statement of done, written before the work started)
/// and the workflow walking them. Deterministic, so a retried start files the
/// same issue text rather than a paraphrase of it.
pub fn issue_text(run: &WorkflowRun, template: &WorkflowTemplate) -> (String, String) {
    // The task's first criterion is the closest thing the run has to a title
    // for the work: a task id (`chat:<id>`) says nothing to a reader, and an
    // empty start says nothing at all. The caller's own `note` is the next
    // best, and the workflow's title the last resort.
    let title = run
        .criteria
        .first()
        .map(|criterion| criterion.trim())
        .filter(|criterion| !criterion.is_empty())
        .or_else(|| {
            run.history
                .first()
                .and_then(|step| step.note.as_deref())
                .map(str::trim)
                .filter(|note| !note.is_empty())
        })
        .map(|line| line.lines().next().unwrap_or(line).trim().to_string())
        .map(|line| line.chars().take(120).collect::<String>())
        .unwrap_or_else(|| format!("{}: {}", template.title, run.task_id));
    let mut body = String::new();
    body.push_str(&format!(
        "Run `{}` walks the `{}` workflow for this task; the engine filed this issue when the \
         run started, from the criteria the person agreed before the work began.\n",
        run.id, run.workflow
    ));
    if run.criteria.is_empty() {
        body.push_str("\nNo acceptance criteria were frozen for this task.\n");
    } else {
        body.push_str("\n### Acceptance criteria (frozen at the start)\n\n");
        for criterion in &run.criteria {
            body.push_str(&format!("- {criterion}\n"));
        }
    }
    // The provenance footer names no `#N` (issue #362, review round 1): the
    // body this function composes is what the step hands the forge, and a
    // reference in it is indistinguishable from one the *run* wrote — the
    // first version ended `(issue #362)`, which the adoption scan read as a
    // bare reference and adopted, filing nothing. The engine's own words are
    // not the run's, so nothing the engine composed may look like a reference.
    body.push_str(&format!(
        "\nThe pull request this run publishes closes this issue, and the reviewer's verdicts \
         are posted there as reviews.\n\n_Published by crosspond's engine when the run started \
         (crosspond issue 362); the `{}` template declares `publish-issue` on `{}`._\n",
        template.id, template.entry
    ));
    (title, body)
}

/// The note a stage's `merge-pr` carries (issue #377): what the merge stands on,
/// composed from the run's own record.
///
/// The forge ignores a merge's body — GitHub merges on the pull request's
/// address, not on prose — so this is the ledger's account of the write: which
/// run, which stage visit, and the judgment the person's approval certified.
/// Deterministic, like the other composers, so a retried gate composes the same
/// text.
pub fn merge_text(run: &WorkflowRun, stage: &str) -> String {
    merge_text_for(run, stage, Integration::GitHubPullRequest)
}

/// The note a stage's local-ff integration carries (issue #1146): the same
/// decision provenance as [`merge_text`], with the local landing transport in
/// place of a pull-request merge.
pub fn local_merge_text(run: &WorkflowRun, stage: &str) -> String {
    merge_text_for(run, stage, Integration::LocalFastForward)
}

fn merge_text_for(run: &WorkflowRun, stage: &str, integration: Integration) -> String {
    let action = match integration {
        Integration::GitHubPullRequest => "so the pull request this run published is merged.",
        Integration::LocalFastForward => {
            "so the work is integrated locally: the branch is rebased onto the default branch \
             and fast-forward pushed, with no pull request."
        }
    };
    let mut body = format!(
        "## Merge\n\nRun `{}` walks the `{}` workflow (task `{}`) and is leaving stage \
         `{}`, {action}\n",
        run.id, run.workflow, run.task_id, stage
    );
    match run.unspent_person_verdict(stage) {
        Some(verdict) => body.push_str(&format!(
            "\nThe person's own verdict on the stage (`{}`) is what the move stands on: {}\n",
            verdict.id,
            verdict.reason.trim()
        )),
        None => body.push_str(
            "\nThe template does not wait for a person verdict here (`mergeMode: auto`), so \
             the stage's judgment is what the move stands on.\n",
        ),
    }
    if let Some(verdict) = run.published_verdict(stage) {
        body.push_str(&format!(
            "\nThe judgment that certified the work: `{}` by {} (`{}`).\n",
            verdict.word(),
            verdict.judge,
            verdict.id
        ));
    }
    body.push_str(match integration {
        Integration::GitHubPullRequest => {
            "\n_Merged by crosspond's engine at the stage's gate (issue #377). A pull request that \
             was already merged is left as it is._\n"
        }
        Integration::LocalFastForward => {
            "\n_Integrated by crosspond's engine at the stage's gate (issue #1146): the branch is \
             rebased and fast-forward pushed. A commit already contained in the base branch is \
             left as it is._\n"
        }
    });
    body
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
        verdict.word(),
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

/// A run started with `criteria` and (optionally) a `note`, in `implement`.
///
/// Test support, shared with the forge's tests: the point of issue #362's fix
/// is that the *composed* text and the *run's* words are different things, so a
/// test that checks the forge has to hand it a run composed by `issue_text`
/// rather than a hand-written body.
#[cfg(test)]
pub(crate) fn started_run(criteria: &[&str], note: Option<&str>) -> WorkflowRun {
    use zeron_proto::workflow::WorkflowStep;

    let now = chrono::Utc::now();
    WorkflowRun {
        id: "workflow-1".into(),
        task_id: "chat:ada".into(),
        chat_id: Some("ada".into()),
        cwd: None,
        workflow: "development".into(),
        path: None,
        template: None,
        stage: "implement".into(),
        criteria: criteria.iter().map(|c| c.to_string()).collect(),
        criteria_frozen_at: Some(now),
        loops: Default::default(),
        history: vec![WorkflowStep {
            from: None,
            to: "implement".into(),
            edge: None,
            note: note.map(str::to_string),
            verdict: None,
            at: now,
        }],
        artifacts: Vec::new(),
        verdicts: Vec::new(),
        threads: Vec::new(),
        fanouts: Vec::new(),
        publications: Vec::new(),
        attention: None,
        created_at: now,
        updated_at: now,
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::workflows::development_template;
    use zeron_proto::workflow::{
        PublishDeclaration, PublishStep, StageContract, Verdict, WorkflowPublication, WorkflowRun,
        WorkflowStep, WorkflowTemplate, WorkflowVerdict,
    };

    fn issue_row(number: u64) -> WorkflowPublication {
        WorkflowPublication {
            step: PublishStep::Issue,
            stage: "implement".into(),
            visit: 1,
            published: true,
            skipped: false,
            url: Some(format!("https://github.com/acme/zeron/issues/{number}")),
            number: Some(number),
            detail: "filed".into(),
            by: None,
            verdict: None,
            at: Utc::now(),
        }
    }

    /// The issue's text is the run's own record (issue #362): the criteria the
    /// person agreed, in the order they agreed them, titled by the first.
    #[test]
    fn the_issue_text_is_the_runs_frozen_criteria() {
        let run = started_run(
            &["the rate limiter drops requests", "the drop is logged"],
            None,
        );
        let (title, body) = issue_text(&run, &development_template());
        assert_eq!(title, "the rate limiter drops requests");
        assert!(body.contains("- the rate limiter drops requests"), "{body}");
        assert!(body.contains("- the drop is logged"), "{body}");
        assert!(body.contains("workflow-1"), "the run is named: {body}");
        assert!(body.contains("development"), "{body}");
        assert!(body.contains("publish-issue"), "{body}");
    }

    /// A run started with no criteria falls back to the note it was started
    /// with, and to the workflow's title when it has neither.
    #[test]
    fn an_issue_with_no_criteria_takes_its_title_from_the_note() {
        let run = started_run(&[], Some("wire the rate limiter"));
        let (title, body) = issue_text(&run, &development_template());
        assert_eq!(title, "wire the rate limiter");
        assert!(
            body.contains("No acceptance criteria were frozen"),
            "{body}"
        );

        let bare = started_run(&[], None);
        let (title, _) = issue_text(&bare, &development_template());
        assert_eq!(title, "Development: chat:ada");
    }

    /// `publish-pr` closes the run's issue, composed from the ledger row rather
    /// than from anything the work chat remembered (issue #362) — and writes
    /// nothing about an issue when the run has none.
    #[test]
    fn the_pull_request_closes_the_issue_the_run_filed() {
        let mut run = started_run(&["the gate holds"], None);
        let (_, without) = pull_request_text(&run, &development_template(), "implement");
        assert!(!without.contains("Closes #"), "{without}");

        run.publications.push(issue_row(9));
        assert_eq!(run.published_issue_number(), Some(9));
        let (_, with) = pull_request_text(&run, &development_template(), "implement");
        assert!(with.starts_with("Closes #9\n"), "{with}");
        assert!(with.contains("the gate holds"), "{with}");
    }

    /// Issue #839: an engine-composed pull request body carries the UI
    /// screenshot check too, because `gh api` does not apply the forge's PR
    /// template; the line keeps the N/A / not-capturable escape hatch.
    #[test]
    fn the_pull_request_body_carries_the_ui_screenshot_check() {
        let run = started_run(&["the screen changed"], None);
        let (_, body) = pull_request_text(&run, &development_template(), "implement");
        assert!(body.contains("### UI screenshots"), "{body}");
        assert!(
            body.contains(
                "- [ ] UI screenshots attached (before/after), or noted why not applicable / not capturable"
            ),
            "{body}"
        );
    }

    /// A skipped issue row is not a published one: a run with no forge files
    /// nothing, so its pull request closes nothing.
    #[test]
    fn a_skipped_issue_row_links_no_pull_request() {
        let mut run = started_run(&["the gate holds"], None);
        let mut row = issue_row(9);
        row.published = false;
        row.skipped = true;
        row.url = None;
        row.number = None;
        run.publications.push(row);
        assert_eq!(run.published_issue(), None);
        let (_, body) = pull_request_text(&run, &development_template(), "implement");
        assert!(!body.contains("Closes #"), "{body}");
    }

    /// A run at `merge-proposal`, with one published pull request and the two
    /// verdicts a `confirm` workflow has there: the reviewer's certification and
    /// the person's approval (ADR 0058).
    fn run_with_verdicts() -> WorkflowRun {
        let now = Utc::now();
        WorkflowRun {
            id: "workflow-1".into(),
            task_id: "chat:ada".into(),
            chat_id: Some("ada".into()),
            cwd: None,
            workflow: "development".into(),
            path: None,
            stage: "merge-proposal".into(),
            criteria: vec!["the merge is the person's".into()],
            criteria_frozen_at: Some(now),
            loops: Default::default(),
            history: vec![WorkflowStep {
                from: Some("review".into()),
                to: "merge-proposal".into(),
                edge: Some("review-merge".into()),
                note: None,
                verdict: None,
                at: now,
            }],
            artifacts: Vec::new(),
            verdicts: vec![
                WorkflowVerdict {
                    id: "verdict-reviewer".into(),
                    stage: "merge-proposal".into(),
                    verdict: Verdict::Advance,
                    outcome: None,
                    reason: "the proposal matches what was reviewed".into(),
                    inputs: Vec::new(),
                    scores: Vec::new(),
                    judge: "reviewer".into(),
                    thread: Some("review-chat".into()),
                    subbot: None,
                    at: now,
                },
                WorkflowVerdict {
                    id: "verdict-person".into(),
                    stage: "merge-proposal".into(),
                    verdict: Verdict::Advance,
                    outcome: None,
                    reason: "approved: merge it".into(),
                    inputs: Vec::new(),
                    scores: Vec::new(),
                    judge: "person".into(),
                    thread: None,
                    subbot: None,
                    at: now,
                },
            ],
            threads: Vec::new(),
            fanouts: Vec::new(),
            publications: Vec::new(),
            attention: None,
            template: None,
            created_at: now,
            updated_at: now,
        }
    }

    fn template() -> WorkflowTemplate {
        WorkflowTemplate {
            id: "development".into(),
            title: "Development".into(),
            description: "Development".into(),
            entry: "implement".into(),
            terminal: "done".into(),
            stages: ["implement", "merge-proposal", "done"]
                .iter()
                .map(|stage| stage.to_string())
                .collect(),
            merge_mode: Default::default(),
            integration: Default::default(),
            loops: Vec::new(),
            paths: Vec::new(),
            transitions: Vec::new(),
            contracts: vec![StageContract {
                stage: "merge-proposal".into(),
                role: None,
                produces: vec!["merge-proposal".into()],
                judged: true,
                fanout: false,
                outcomes: Vec::new(),
                publishes: vec![
                    PublishDeclaration::skip(PublishStep::Review),
                    PublishDeclaration::skip(PublishStep::Merge),
                ],
            }],
        }
    }

    /// The merge's note names the decision it stands on (issue #377): the
    /// person's own verdict when there is one, the judgment the template
    /// finishes on when it is `auto`. Deterministic, so a retried gate composes
    /// the same text.
    #[test]
    fn the_merge_note_names_the_decision_it_stands_on() {
        let run = run_with_verdicts();
        let body = merge_text(&run, "merge-proposal");
        assert!(body.contains("workflow-1"), "{body}");
        assert!(
            body.contains("`verdict-person`"),
            "the person's verdict is the decision: {body}"
        );
        assert!(body.contains("approved: merge it"), "{body}");
        assert!(
            body.contains("`verdict-reviewer`"),
            "and the certification: {body}"
        );
        assert_eq!(body, merge_text(&run, "merge-proposal"), "deterministic");

        // An `auto` template has no person verdict to name, and says what it
        // stands on instead of claiming one.
        let mut auto = run_with_verdicts();
        auto.verdicts
            .retain(|verdict| verdict.id != "verdict-person");
        let body = merge_text(&auto, "merge-proposal");
        assert!(!body.contains("verdict-person"), "{body}");
        assert!(body.contains("mergeMode: auto"), "{body}");
    }

    /// A `merge-pr` step is the one step that does not run before the person's
    /// decision (issue #377): the others publish the evidence they decide on.
    #[test]
    fn only_the_merge_step_waits_for_the_decision() {
        assert!(!PublishStep::PullRequest.waits_for_the_decision());
        assert!(!PublishStep::Review.waits_for_the_decision());
        assert!(PublishStep::Merge.waits_for_the_decision());
    }

    /// The step is data the template spells, and a name the engine does not
    /// take is `None` rather than a silent no-op (issue #377).
    #[test]
    fn the_merge_step_round_trips_through_its_template_spelling() {
        assert_eq!(PublishStep::Merge.as_str(), "merge-pr");
        assert_eq!(PublishStep::named("merge-pr"), Some(PublishStep::Merge));
        assert_eq!(
            PublishStep::named(" Merge-PR "),
            Some(PublishStep::Merge),
            "case and space are forgiven"
        );
        assert_eq!(PublishStep::named("merge"), None);
        assert!(PublishStep::all().contains(&PublishStep::Merge));
        assert_eq!(
            serde_json::to_value(PublishStep::Merge).unwrap(),
            serde_json::json!("merge-pr")
        );
        let declared: PublishDeclaration =
            serde_json::from_value(serde_json::json!({ "step": "merge-pr" })).unwrap();
        assert_eq!(declared.step, PublishStep::Merge);
        assert!(declared.on_unavailable.is_skip());
        let strict: PublishDeclaration = serde_json::from_value(serde_json::json!({
            "step": "merge-pr",
            "on_unavailable": "fail",
        }))
        .unwrap();
        assert_eq!(
            strict.on_unavailable,
            zeron_proto::workflow::PublishAvailability::Fail
        );

        // The template's own spelling of the whole gate: the name alone is
        // `skip`, the mapping may say `fail`.
        let gate = template();
        assert_eq!(
            gate.publishes("merge-proposal"),
            [
                PublishDeclaration::skip(PublishStep::Review),
                PublishDeclaration::skip(PublishStep::Merge)
            ]
        );
    }
}
