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

/// The role the bundled workflow's `implement` and `fix` stages name (ADR 0046
/// §5, issue #240): a template declares the roles its stages need and never a
/// subbot, so the same template runs under whatever binding each bot has.
pub const IMPLEMENTER_ROLE: &str = "implementer";

/// The role its `review` and `merge-proposal` stages name: the thread whose
/// verdict is the only one a judged stage accepts.
pub const REVIEWER_ROLE: &str = "reviewer";

/// The deliverable the agent's verified merge receipt is recorded under (issue
/// #844): a stage whose contract produces it is the merge stage.
pub const MERGE_RECEIPT: &str = "merge-receipt";

/// One stage's contract: what it hands over, and whether leaving it needs a
/// judgment from another context (issue #87). Data on the template, so a bot's
/// own YAML and the bundled `development` say the same thing the same way
/// (issue #145).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StageContract {
    /// The stage it belongs to.
    pub stage: String,
    /// The role that runs this stage (ADR 0046, issue #240): `implementer` or
    /// `reviewer` in the bundled workflow. A role is filled by a subbot the bot
    /// binds to it, and the template never names a subbot — the same template
    /// runs under whatever binding each bot has. A stage that names no role is
    /// walked by the run's own chat, as every stage was before subbots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The role whose thread decides this stage when it is judged (issue #810
    /// follow-up): a template may send a judged stage to a dedicated decision
    /// role (for example `decision`, which a bot can bind to a fast model such
    /// as Gemini) instead of the default `reviewer`. The role resolves through
    /// the same per-bot role binding as every other role: a configured binding
    /// answers with its subbot and model, an unbound decision role falls back
    /// to `reviewer`, and an unbroken reviewer fallback therefore still runs the
    /// bot itself when the bot has no reviewer binding either. Unjudged stages
    /// cannot declare it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_role: Option<String>,
    /// Deliverable names the stage must record before it may move on. A name
    /// the contract does not declare is refused by name, so an artifact the
    /// next stage is not told about cannot be invented halfway through.
    pub produces: Vec<String>,
    /// Whether leaving this stage needs a [`WorkflowVerdict`] from a context
    /// other than the one that did the work.
    pub judged: bool,
    /// Whether this stage may fan out into independent child executions
    /// (issue #89).
    pub fanout: bool,
    /// The named outcomes this stage's judgment may name (issue #419): `fixed`,
    /// `no-change`, `needs-more-evidence`. A judged stage that declares none is
    /// judged with the three words the machine has always known (`advance`,
    /// `loopBack`, `escalate`); one that declares them is judged with those
    /// names, each routed by a transition of its own. A name the stage does not
    /// declare is refused by name with nothing moved or counted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outcomes: Vec<String>,
    /// The forge steps the engine takes for this stage (issue #292, #362):
    /// declared here rather than remembered by the skill, so publication is
    /// part of the workflow's contract and not a habit. A step declared on the
    /// **entry** stage runs when the run starts (the issue a task is filed
    /// as); every other stage's steps run when it is left.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub publishes: Vec<PublishDeclaration>,
}

impl StageContract {
    /// Whether this stage's judgment may name `outcome` (issue #419): an
    /// outcome it declares, or — on a stage that declares none — one of the
    /// three words the machine has always routed (`advance`, `loopBack`,
    /// `escalate`). A verdict naming anything else is refused by name without
    /// moving or counting anything.
    pub fn knows_outcome(&self, outcome: &str) -> bool {
        let outcome = outcome.trim();
        if self.outcomes.is_empty() {
            return Verdict::parse(outcome).is_some();
        }
        self.outcomes
            .iter()
            .any(|declared| declared.eq_ignore_ascii_case(outcome))
    }
}

/// One forge write the engine runs at a stage's gate (issue #292, #362).
///
/// The steps are the evidence-publishing writes a reader of the task needs: the
/// task has to exist as an issue before the work is filed against it, the work
/// has to exist where the forge can see it, and the verdict has to land there
/// rather than only in this engine's ledger. Merge execution is **not** one of
/// them (issue #844): the agent merges in its `merge` stage with the forge CLI
/// its checkout's remote uses, and records a verified receipt (`workflow_merge`).
/// A template declares these steps per stage, so which forge writes happen, and
/// at which stage's gate, is data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PublishStep {
    /// File the run's own words as an issue, or adopt the issue they already
    /// name (issue #362): the **entry** stage declares it, so the task has an
    /// address in the person's forge before anything is implemented.
    #[serde(rename = "publish-issue")]
    Issue,
    /// Push the work's branch and open its pull request: the implementer's
    /// stage declares it, so the move into review happens on a published
    /// branch, not on a local one. When the run published an issue, the pull
    /// request closes it (`Closes #n`).
    #[serde(rename = "publish-pr")]
    PullRequest,
    /// Post the reviewer's verdict to that pull request as a review: the
    /// judged stage declares it, so the person's forge shows the judgment the
    /// ledger holds, with the thread it came from.
    #[serde(rename = "post-review")]
    Review,
}

impl PublishStep {
    /// The step as a template spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            PublishStep::Issue => "publish-issue",
            PublishStep::PullRequest => "publish-pr",
            PublishStep::Review => "post-review",
        }
    }

    /// The step a caller named, when it is one the engine knows.
    pub fn named(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "publish-issue" => Some(PublishStep::Issue),
            "publish-pr" => Some(PublishStep::PullRequest),
            "post-review" => Some(PublishStep::Review),
            _ => None,
        }
    }

    /// Whether this step belongs to a run's **start** rather than to a stage
    /// being left (issue #362): the issue a task is filed as exists before the
    /// work does, so the entry stage runs it out of `StartWorkflow`; every
    /// other step runs at its stage's gate.
    pub fn at_start(self) -> bool {
        matches!(self, PublishStep::Issue)
    }

    /// Every step, for a refusal that lists them.
    pub fn all() -> &'static [PublishStep] {
        &[
            PublishStep::Issue,
            PublishStep::PullRequest,
            PublishStep::Review,
        ]
    }
}

/// One row's step in the workflow ledger ([`WorkflowPublication`]): the
/// engine-executed evidence writes plus the agent's verified merge receipt
/// (issue #844). Kept separate from [`PublishStep`] because `merge` is not a
/// forge step the engine executes — it is a receipt the agent records, and a
/// template declaration naming `merge-pr` is refused at load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PublicationStep {
    #[serde(rename = "publish-issue")]
    Issue,
    #[serde(rename = "publish-pr")]
    PullRequest,
    #[serde(rename = "post-review")]
    Review,
    /// The agent-merged receipt recorded in the `merge` stage: the URL, head
    /// and approval verdict the ledger stands on.
    #[serde(rename = "merge", alias = "merge-pr")]
    Merge,
}

impl PublicationStep {
    pub fn as_str(self) -> &'static str {
        match self {
            PublicationStep::Issue => "publish-issue",
            PublicationStep::PullRequest => "publish-pr",
            PublicationStep::Review => "post-review",
            PublicationStep::Merge => "merge",
        }
    }
}

impl From<PublishStep> for PublicationStep {
    fn from(step: PublishStep) -> Self {
        match step {
            PublishStep::Issue => PublicationStep::Issue,
            PublishStep::PullRequest => PublicationStep::PullRequest,
            PublishStep::Review => PublicationStep::Review,
        }
    }
}

impl PartialEq<PublishStep> for PublicationStep {
    fn eq(&self, other: &PublishStep) -> bool {
        matches!(
            (self, other),
            (PublicationStep::Issue, PublishStep::Issue)
                | (PublicationStep::PullRequest, PublishStep::PullRequest)
                | (PublicationStep::Review, PublishStep::Review)
        )
    }
}

impl PartialEq<PublicationStep> for PublishStep {
    fn eq(&self, other: &PublicationStep) -> bool {
        other == self
    }
}

/// One declared forge step and what the gate does when the run has nowhere to
/// publish to (issue #292, ADR 0061).
///
/// A run without a checkout is a legitimate run — an investigation, a piece of
/// work that never becomes a pull request — so the template says what happens
/// rather than the engine being silently strict. `skip` (the default) records
/// the omission and lets the stage move; `fail` refuses the move.
///
/// A template spells a step either as its name alone (`publishes:
/// [publish-pr]`, which means `skip`) or as a mapping that names the policy:
/// `publishes: [{step: publish-pr, on_unavailable: fail}]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PublishDeclaration {
    /// The declared step.
    pub step: PublishStep,
    /// What the gate does when the run cannot reach a forge.
    #[serde(
        rename = "on_unavailable",
        alias = "onUnavailable",
        skip_serializing_if = "PublishAvailability::is_skip"
    )]
    pub on_unavailable: PublishAvailability,
}

impl PublishDeclaration {
    /// A step that is skipped when the run has nowhere to publish to: what a
    /// bare name in a template means.
    pub fn skip(step: PublishStep) -> Self {
        Self {
            step,
            on_unavailable: PublishAvailability::Skip,
        }
    }
}

impl<'de> Deserialize<'de> for PublishDeclaration {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        /// A step written as its name, or as a mapping naming the policy.
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Written {
            Name(PublishStep),
            Declared {
                step: PublishStep,
                #[serde(default, rename = "on_unavailable", alias = "onUnavailable")]
                on_unavailable: PublishAvailability,
            },
        }
        Ok(match Written::deserialize(deserializer)? {
            Written::Name(step) => PublishDeclaration::skip(step),
            Written::Declared {
                step,
                on_unavailable,
            } => PublishDeclaration {
                step,
                on_unavailable,
            },
        })
    }
}

/// What a declared forge step does when the run has nowhere to publish to
/// (issue #292, ADR 0061): skip the step and record it, or fail the gate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PublishAvailability {
    /// Record the omission in the ledger and let the stage move: the default,
    /// because a run without a repository is a legitimate run.
    #[default]
    #[serde(rename = "skip")]
    Skip,
    /// Refuse the move: the template says the stage is not done until the
    /// forge has its copy.
    #[serde(rename = "fail")]
    Fail,
}

impl PublishAvailability {
    /// The policy as a template spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            PublishAvailability::Skip => "skip",
            PublishAvailability::Fail => "fail",
        }
    }

    /// The policy a caller named, when it is one the engine knows.
    pub fn named(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "skip" => Some(PublishAvailability::Skip),
            "fail" => Some(PublishAvailability::Fail),
            _ => None,
        }
    }

    /// Whether this is the default policy (kept out of a serialized row that
    /// says nothing the reader does not already know).
    pub fn is_skip(&self) -> bool {
        matches!(self, PublishAvailability::Skip)
    }

    /// Every policy, for a refusal that lists them.
    pub fn all() -> &'static [PublishAvailability] {
        &[PublishAvailability::Skip, PublishAvailability::Fail]
    }
}

/// How a run makes its last move (issue #298): whether the person's own word is
/// what ends the task, or the reviewer's verdict on the last judged stage is.
///
/// The procedure says `done` needs the person, and this is the part of that
/// sentence the engine can keep: the template declares which contract a run
/// walks, so the guard is data like every other shape `advance` checks rather
/// than a rule the skill hopes the bot remembers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MergeMode {
    /// The move into the terminal stage waits for a verdict the person
    /// recorded: a reviewer certifies the work, it does not say the work is
    /// finished. A template declares this when it wants the cautious reading.
    Confirm,
    /// The reviewer's verdict on the last judged stage is the merge word too: a
    /// run walks to the terminal stage on it, as every run did before the mode
    /// was declared. This is the default, so a template that says nothing says
    /// what the reviewer's judgment already said.
    #[default]
    Auto,
}

impl MergeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            MergeMode::Confirm => "confirm",
            MergeMode::Auto => "auto",
        }
    }
}

/// How approved work is integrated into the repository (issue #1146): the
/// workflow's core (frozen criteria, independent reviewer, loop caps, durable
/// ledger) is independent of the transport that lands the change.
///
/// The template declares the strategy, and a path may override it, so the same
/// stage graph can land work either through a GitHub pull request or locally
/// with no pull request at all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Integration {
    /// Publish a branch and pull request, post reviews there, and merge the
    /// pull request on the last move. This is the existing path and the default
    /// for templates that say nothing.
    #[default]
    #[serde(rename = "github-pr")]
    GitHubPullRequest,
    /// No pull request: `publish-pr` and `post-review` are recorded as skipped,
    /// and the last move rebases the work branch onto the default branch and
    /// fast-forward pushes it to the remote.
    #[serde(rename = "local-ff")]
    LocalFastForward,
}

impl Integration {
    /// The strategy as a template spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Integration::GitHubPullRequest => "github-pr",
            Integration::LocalFastForward => "local-ff",
        }
    }

    /// The strategy a caller named, when it is one the engine knows.
    pub fn named(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "github-pr" => Some(Integration::GitHubPullRequest),
            "local-ff" => Some(Integration::LocalFastForward),
            _ => None,
        }
    }

    /// Every strategy, for a refusal that lists them.
    pub fn all() -> &'static [Integration] {
        &[Integration::GitHubPullRequest, Integration::LocalFastForward]
    }
}

/// What makes a declared transition fire (issue #301): the trigger the engine
/// watches, so a template can say where the walk goes without the run's chat
/// narrating each move.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TransitionOn {
    /// The stage's declared deliverables are all recorded: the engine moves the
    /// run to [`WorkflowTransition::to`]. This is the handover edge, and it is
    /// the only one an unjudged stage has.
    #[default]
    Deliverables,
    /// The judged stage's verdict was `advance`.
    Advance,
    /// The judged stage's verdict was `loopBack`: the work goes back a round.
    LoopBack,
    /// The judged stage's verdict named one of its declared `outcomes` (issue
    /// #419): the transition carries that name, and the engine takes it because
    /// the template routed it. It is the vocabulary's one addition over the two
    /// words a binary judgment had, and it routes a name, never a predicate.
    Outcome,
}

impl TransitionOn {
    pub fn as_str(self) -> &'static str {
        match self {
            TransitionOn::Deliverables => "deliverables",
            TransitionOn::Advance => "advance",
            TransitionOn::LoopBack => "loopBack",
            TransitionOn::Outcome => "outcome",
        }
    }

    /// The trigger a template's spelling names: `deliverables`, `advance` or
    /// `loopBack` (case and a hyphen are forgiven, `loop-back` included), or
    /// `outcome` — the transition a judged stage's *named* outcome takes (issue
    /// #419). No other spelling loads — an alias would let `on: fix` mean a loop
    /// its author did not write, and the load error names the words instead.
    pub fn parse(text: &str) -> Option<TransitionOn> {
        match text.trim().to_ascii_lowercase().replace('-', "").as_str() {
            "deliverables" => Some(TransitionOn::Deliverables),
            "advance" => Some(TransitionOn::Advance),
            "loopback" => Some(TransitionOn::LoopBack),
            "outcome" => Some(TransitionOn::Outcome),
            _ => None,
        }
    }
}

/// One transition a template declares as data (issue #301): from a stage, on a
/// trigger, to a stage. The engine executes it when the trigger happens — the
/// run's chat is no longer the thing that carries the happy path — and it does
/// not decide anything the template does not say.
///
/// A template that declares none is walked as templates were before this row
/// existed: the bot reads its procedure and calls `advance` itself. So adding a
/// transition is what hands a move to the engine, one edge at a time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkflowTransition {
    /// The stage the run leaves.
    pub from: String,
    /// The trigger a template's spelling names: `deliverables`, `advance`,
    /// `loopBack` or `outcome` (issue #419).
    pub on: TransitionOn,
    /// The declared outcome this transition routes, on `on: outcome` (issue
    /// #419): `fixed`, `no-change`, `budget-met`. Refused at load when the
    /// stage it leaves does not declare it, or when it is set on any other
    /// trigger where it would mean nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// The stage it lands on.
    pub to: String,
    /// The counted edge the crossing is, when the workflow counts it
    /// (`review-fix`). One the template does not declare is refused at load, so
    /// a typo cannot invent a key no limit watches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<String>,
    /// The path modifier (issue #653): the transition is a candidate for this
    /// declared path, and unmodified transitions are the fallback a run without
    /// a matching modifier takes. The path has to be one the template declares
    /// and contain both `from` and `to`; validation refuses anything else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// A small declarative condition over ledger facts (issue #653): loop
    /// counts, artifacts, the chosen path, visits or join state. The edge is
    /// eligible only when it holds; no runtime script runs and no evidence
    /// content is read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<WorkflowWhen>,
}

impl WorkflowTransition {
    /// The transition fired by `on` out of `from`, when this is it.
    fn fires(&self, from: &str, on: TransitionOn) -> bool {
        self.on == on && self.from.eq_ignore_ascii_case(from.trim())
    }

    /// Whether this is the transition an `outcome` verdict takes: the same
    /// trigger, and the outcome named exactly as the template spells it (issue
    /// #419).
    pub fn routes(&self, from: &str, outcome: &str) -> bool {
        self.fires(from, TransitionOn::Outcome)
            && self
                .outcome
                .as_deref()
                .is_some_and(|declared| declared.eq_ignore_ascii_case(outcome.trim()))
    }
}

/// One edge of the walk the machine counts. `limit` is the skill's documented
/// cap for a loop (`review-fix` ×3), and it is a guard rather than a note:
/// `advance` refuses a crossing that would pass it (ADR 0023). An edge crossed
/// once — `implement-review`, `merge-done` — is declared with none, because it
/// is counted and a typo must not be able to invent a key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkflowLoop {
    /// `<from>-<to>`, both halves declared stages (`review-fix`).
    pub edge: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// The declared fallback transition to take when a crossing of this edge
    /// reaches `limit` (issue #653): a transition from the same stage on a
    /// different counter (or none), so the engine can move automatically
    /// instead of stopping at the cap. An uncapped edge cannot have one.
    #[serde(default, alias = "on_exhaust", skip_serializing_if = "Option::is_none")]
    pub on_exhaust: Option<WorkflowLoopExhaust>,
}

/// Where a loop goes when it has used its cap (issue #653): a declared
/// transition, named by its edge id (`review-merge`) or, as a convenience, by
/// the destination stage it lands on from the same stage. The loader resolves
/// and validates it; the engine takes only the declared transition.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowLoopExhaust {
    /// The fallback transition's edge id, or its destination stage.
    pub edge: String,
}

impl<'de> Deserialize<'de> for WorkflowLoopExhaust {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Named {
            edge: String,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Written {
            Name(String),
            Named(Named),
        }
        Ok(match Written::deserialize(deserializer)? {
            Written::Name(edge) => WorkflowLoopExhaust {
                edge: edge.trim().to_string(),
            },
            Written::Named(Named { edge }) => WorkflowLoopExhaust {
                edge: edge.trim().to_string(),
            },
        })
    }
}

/// How a `when` condition compares a ledger count (issue #653): a closed set
/// of arithmetic comparisons, never a script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenComparison {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl WhenComparison {
    pub fn as_str(self) -> &'static str {
        match self {
            WhenComparison::Eq => "==",
            WhenComparison::Ne => "!=",
            WhenComparison::Lt => "<",
            WhenComparison::Le => "<=",
            WhenComparison::Gt => ">",
            WhenComparison::Ge => ">=",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "==" | "=" | "eq" | "equals" => Some(WhenComparison::Eq),
            "!=" | "ne" | "not-equal" | "not_equal" => Some(WhenComparison::Ne),
            "<" | "lt" => Some(WhenComparison::Lt),
            "<=" | "le" | "at-most" | "at_most" => Some(WhenComparison::Le),
            ">" | "gt" => Some(WhenComparison::Gt),
            ">=" | "ge" | "at-least" | "at_least" => Some(WhenComparison::Ge),
            _ => None,
        }
    }

    pub fn compare(self, actual: u32, expected: u32) -> bool {
        match self {
            WhenComparison::Eq => actual == expected,
            WhenComparison::Ne => actual != expected,
            WhenComparison::Lt => actual < expected,
            WhenComparison::Le => actual <= expected,
            WhenComparison::Gt => actual > expected,
            WhenComparison::Ge => actual >= expected,
        }
    }
}

/// A small declarative condition over durable ledger facts (issue #653).
///
/// It is intentionally not a predicate language over the work: it may read the
/// chosen path, loop counts, whether an artifact was recorded, the current
/// visit and fan-out join state — never artifact text, verdict prose or a
/// clock. The engine evaluates the same condition against the same ledger row
/// the same way every time, and the loader validates every name it mentions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowWhen {
    /// Every inner condition holds (the default reading of a mapping's keys).
    All(Vec<WorkflowWhen>),
    /// At least one inner condition holds.
    Any(Vec<WorkflowWhen>),
    /// The inner condition does not hold.
    Not(Box<WorkflowWhen>),
    /// The run walks this declared path.
    PathEquals(String),
    /// The run walks a different path (or none).
    PathNotEquals(String),
    /// A loop counter compares to a count.
    Loop {
        edge: String,
        comparison: WhenComparison,
        count: u32,
    },
    /// A loop counter has (or has not) reached its cap.
    LoopExhausted { edge: String, exhausted: bool },
    /// An artifact is present (or absent). With `stage`, it is that stage's
    /// deliverable; without, any stage's.
    Artifact {
        stage: Option<String>,
        name: String,
        present: bool,
    },
    /// Visits to the current stage compare to a count.
    Visit {
        comparison: WhenComparison,
        count: u32,
    },
    /// Fan-out join state of the current visit.
    Fanout {
        joined: Option<bool>,
        satisfied: Option<bool>,
        succeeded_at_least: Option<u32>,
    },
}

impl WorkflowWhen {
    /// The path condition, as an ergonomic constructor for callers and tests.
    pub fn path(name: &str) -> Self {
        WorkflowWhen::PathEquals(name.trim().to_string())
    }

    /// A loop-count condition, as an ergonomic constructor.
    pub fn loop_count(edge: &str, comparison: WhenComparison, count: u32) -> Self {
        WorkflowWhen::Loop {
            edge: edge.trim().to_string(),
            comparison,
            count,
        }
    }

    /// Whether `name` is a deliverable recorded on the run.
    pub fn artifact(stage: Option<&str>, name: &str) -> Self {
        WorkflowWhen::Artifact {
            stage: stage.map(|stage| stage.trim().to_string()),
            name: name.trim().to_string(),
            present: true,
        }
    }

    /// Evaluate this condition against the run's ledger facts only. A reference
    /// to a name the template does not declare is an error rather than a silent
    /// false, so a hand-built template cannot route on a phantom fact.
    pub fn evaluate(&self, run: &WorkflowRun, template: &WorkflowTemplate) -> Result<bool, String> {
        match self {
            WorkflowWhen::All(parts) => {
                for part in parts {
                    if !part.evaluate(run, template)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            WorkflowWhen::Any(parts) => {
                for part in parts {
                    if part.evaluate(run, template)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            WorkflowWhen::Not(inner) => Ok(!inner.evaluate(run, template)?),
            WorkflowWhen::PathEquals(name) => Ok(run
                .path
                .as_deref()
                .is_some_and(|path| path.trim().eq_ignore_ascii_case(name.trim()))),
            WorkflowWhen::PathNotEquals(name) => Ok(!run
                .path
                .as_deref()
                .is_some_and(|path| path.trim().eq_ignore_ascii_case(name.trim()))),
            WorkflowWhen::Loop {
                edge,
                comparison,
                count,
            } => {
                let canonical = template.edge_name(edge).ok_or_else(|| {
                    format!(
                        "`{edge}` is not a loop edge of the {} workflow: its edges are {}",
                        template.id,
                        template.edges().join(", ")
                    )
                })?;
                Ok(comparison.compare(run.loop_count(canonical), *count))
            }
            WorkflowWhen::LoopExhausted { edge, exhausted } => {
                let canonical = template.edge_name(edge).ok_or_else(|| {
                    format!(
                        "`{edge}` is not a loop edge of the {} workflow: its edges are {}",
                        template.id,
                        template.edges().join(", ")
                    )
                })?;
                let reached = template
                    .loop_limit(canonical)
                    .is_some_and(|limit| run.loop_count(canonical) >= limit);
                Ok(reached == *exhausted)
            }
            WorkflowWhen::Artifact {
                stage,
                name,
                present,
            } => {
                let found = match stage.as_deref() {
                    Some(stage) => {
                        let canonical = template.stage_name(stage).ok_or_else(|| {
                            format!(
                                "`{stage}` is not a stage of the {} workflow: its stages are {}",
                                template.id,
                                template.stages.join(", ")
                            )
                        })?;
                        let artifact = template
                            .artifact_name(canonical, name)
                            .unwrap_or(name.as_str());
                        run.artifacts.iter().rev().any(|recorded| {
                            recorded.stage.eq_ignore_ascii_case(canonical)
                                && recorded.name.eq_ignore_ascii_case(artifact)
                        })
                    }
                    None => run
                        .artifacts
                        .iter()
                        .rev()
                        .any(|recorded| recorded.name.eq_ignore_ascii_case(name)),
                };
                Ok(found == *present)
            }
            WorkflowWhen::Visit { comparison, count } => {
                Ok(comparison.compare(run.visit_of(&run.stage), *count))
            }
            WorkflowWhen::Fanout {
                joined,
                satisfied,
                succeeded_at_least,
            } => {
                let visit = run.visit_of(&run.stage);
                let fanout = run.fanouts.iter().rev().find(|fanout| {
                    fanout.stage.eq_ignore_ascii_case(run.stage.trim()) && fanout.visit == visit
                });
                let actual_joined = fanout.is_some_and(|fanout| fanout.joined_at.is_some());
                let actual_satisfied = fanout.is_some_and(WorkflowFanOut::satisfied);
                let succeeded = fanout.map(WorkflowFanOut::succeeded).unwrap_or(0) as u32;
                Ok(joined.is_none_or(|wanted| actual_joined == wanted)
                    && satisfied.is_none_or(|wanted| actual_satisfied == wanted)
                    && succeeded_at_least.is_none_or(|minimum| succeeded >= minimum))
            }
        }
    }
}

fn when_truth(value: &serde_json::Value, at: &str) -> Result<bool, String> {
    value
        .as_bool()
        .ok_or_else(|| format!("{at} must be true or false, not {value}"))
}

fn when_u32(value: &serde_json::Value, at: &str) -> Result<u32, String> {
    let Some(number) = value.as_u64() else {
        return Err(format!("{at} must be a non-negative integer, not {value}"));
    };
    u32::try_from(number).map_err(|_| format!("{at} must fit in 32 bits, not {number}"))
}

fn when_unquote(text: &str) -> String {
    let text = text.trim();
    if text.len() >= 2
        && ((text.starts_with('"') && text.ends_with('"'))
            || (text.starts_with('\'') && text.ends_with('\'')))
    {
        text[1..text.len() - 1].to_string()
    } else {
        text.to_string()
    }
}

fn when_comparison_fields(
    map: &serde_json::Map<String, serde_json::Value>,
    at: &str,
) -> Result<Vec<(WhenComparison, u32)>, String> {
    let mut out = Vec::new();
    if let (Some(op), Some(value)) = (
        map.get("op").or_else(|| map.get("comparison")),
        map.get("count").or_else(|| map.get("value")),
    ) {
        let op_text = op
            .as_str()
            .ok_or_else(|| format!("{at}.op must be a comparison string, not {op}"))?;
        let comparison = WhenComparison::parse(op_text).ok_or_else(|| {
            format!("{at}.op `{op_text}` is not a comparison: use ==, !=, <, <=, > or >=")
        })?;
        out.push((comparison, when_u32(value, &format!("{at}.count"))?));
    }
    for (key, value) in map {
        let (comparison, key_used) = match key.as_str() {
            "equals" | "eq" | "exactly" => (Some(WhenComparison::Eq), true),
            "not_equal" | "notEqual" | "ne" => (Some(WhenComparison::Ne), true),
            "at_least" | "atLeast" | "min" | "gte" => (Some(WhenComparison::Ge), true),
            "at_most" | "atMost" | "max" | "lte" => (Some(WhenComparison::Le), true),
            "greater_than" | "greaterThan" | "gt" => (Some(WhenComparison::Gt), true),
            "less_than" | "lessThan" | "lt" => (Some(WhenComparison::Lt), true),
            _ => (None, false),
        };
        if key_used {
            let comparison = comparison.unwrap();
            let expected = when_u32(value, &format!("{at}.{key}"))?;
            if !out
                .iter()
                .any(|(op, count)| *op == comparison && *count == expected)
            {
                out.push((comparison, expected));
            }
        }
    }
    if out.is_empty() {
        return Err(format!(
            "{at} has no comparison: use equals, at_least, at_most, less_than, greater_than, not_equal, or op with count"
        ));
    }
    Ok(out)
}

fn when_from_value(value: serde_json::Value, at: &str) -> Result<WorkflowWhen, String> {
    match value {
        serde_json::Value::String(text) => {
            parse_when_string(&text).map_err(|error| format!("{at}: {error}"))
        }
        serde_json::Value::Object(map) => when_from_object(map, at),
        other => Err(format!(
            "{at} must be a condition string or mapping, not {other}"
        )),
    }
}

fn when_from_object(
    map: serde_json::Map<String, serde_json::Value>,
    at: &str,
) -> Result<WorkflowWhen, String> {
    if map.is_empty() {
        return Err(format!("{at} is an empty condition"));
    }
    let mut parts = Vec::new();
    for (key, value) in map {
        let key_at = format!("{at}.{key}");
        match key.as_str() {
            "all" => {
                let Some(array) = value.as_array() else {
                    return Err(format!("{key_at} must be a list of conditions"));
                };
                let mut inner = Vec::new();
                for (index, item) in array.iter().enumerate() {
                    inner.push(when_from_value(
                        item.clone(),
                        &format!("{key_at}[{index}]"),
                    )?);
                }
                parts.push(WorkflowWhen::All(inner));
            }
            "any" => {
                let Some(array) = value.as_array() else {
                    return Err(format!("{key_at} must be a list of conditions"));
                };
                let mut inner = Vec::new();
                for (index, item) in array.iter().enumerate() {
                    inner.push(when_from_value(
                        item.clone(),
                        &format!("{key_at}[{index}]"),
                    )?);
                }
                parts.push(WorkflowWhen::Any(inner));
            }
            "not" => parts.push(WorkflowWhen::Not(Box::new(when_from_value(
                value, &key_at,
            )?))),
            "path" => match value {
                serde_json::Value::String(name) => {
                    parts.push(WorkflowWhen::PathEquals(name.trim().to_string()))
                }
                serde_json::Value::Object(path_map) => {
                    for (path_key, path_value) in path_map {
                        match path_key.as_str() {
                            "equals" | "eq" | "name" => parts.push(WorkflowWhen::PathEquals(
                                path_value
                                    .as_str()
                                    .ok_or_else(|| format!("{key_at}.{path_key} must be a string"))?
                                    .trim()
                                    .to_string(),
                            )),
                            "not" | "not_equals" | "notEquals" => {
                                parts.push(WorkflowWhen::PathNotEquals(
                                    path_value
                                        .as_str()
                                        .ok_or_else(|| {
                                            format!("{key_at}.{path_key} must be a string")
                                        })?
                                        .trim()
                                        .to_string(),
                                ))
                            }
                            other => {
                                return Err(format!(
                                    "{key_at} has unknown key `{other}`: use equals or not"
                                ));
                            }
                        }
                    }
                }
                other => {
                    return Err(format!(
                        "{key_at} must be a path name or mapping, not {other}"
                    ));
                }
            },
            "path_not" | "pathNot" => {
                let name = value
                    .as_str()
                    .ok_or_else(|| format!("{key_at} must be a path name"))?;
                parts.push(WorkflowWhen::PathNotEquals(name.trim().to_string()));
            }
            "loop" => parts.push(when_loop(value, None, &key_at)?),
            "loops" => {
                let Some(loop_map) = value.as_object() else {
                    return Err(format!("{key_at} must map loop edges to conditions"));
                };
                for (edge, condition) in loop_map {
                    if edge.contains(' ') || edge.contains('>') || edge.contains('<') {
                        return Err(format!("{key_at}.{edge} is not a loop edge name"));
                    }
                    parts.push(when_loop(
                        condition.clone(),
                        Some(edge),
                        &format!("{key_at}.{edge}"),
                    )?);
                }
            }
            "artifact" => parts.push(when_artifact(value, &key_at)?),
            "visit" | "visits" => {
                if let Some(number) = value.as_u64() {
                    parts.push(WorkflowWhen::Visit {
                        comparison: WhenComparison::Eq,
                        count: u32::try_from(number)
                            .map_err(|_| format!("{key_at} must fit in 32 bits"))?,
                    });
                } else if let Some(visit_map) = value.as_object() {
                    for (comparison, count) in when_comparison_fields(visit_map, &key_at)? {
                        parts.push(WorkflowWhen::Visit { comparison, count });
                    }
                } else {
                    return Err(format!("{key_at} must be a number or comparison mapping"));
                }
            }
            "fanout" => {
                let Some(fanout_map) = value.as_object() else {
                    return Err(format!("{key_at} must be a mapping of join facts"));
                };
                let mut joined = None;
                let mut satisfied = None;
                let mut succeeded_at_least = None;
                for (fact, fact_value) in fanout_map {
                    match fact.as_str() {
                        "joined" => {
                            joined = Some(when_truth(fact_value, &format!("{key_at}.joined"))?)
                        }
                        "satisfied" => {
                            satisfied =
                                Some(when_truth(fact_value, &format!("{key_at}.satisfied"))?)
                        }
                        "succeeded_at_least" | "succeededAtLeast" | "succeeded_atleast" => {
                            succeeded_at_least =
                                Some(when_u32(fact_value, &format!("{key_at}.{fact}"))?)
                        }
                        other => {
                            return Err(format!(
                                "{key_at} has unknown fact `{other}`: use joined, satisfied or succeeded_at_least"
                            ));
                        }
                    }
                }
                parts.push(WorkflowWhen::Fanout {
                    joined,
                    satisfied,
                    succeeded_at_least,
                });
            }
            other => {
                return Err(format!(
                    "{at} has unknown condition `{other}`: use path, loop, loops, artifact, visit, fanout, all, any or not"
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(format!("{at} has no condition"));
    }
    Ok(if parts.len() == 1 {
        parts.pop().unwrap()
    } else {
        WorkflowWhen::All(parts)
    })
}

fn when_loop(
    value: serde_json::Value,
    edge: Option<&str>,
    at: &str,
) -> Result<WorkflowWhen, String> {
    if let Some(number) = value.as_u64() {
        let Some(edge) = edge else {
            return Err(format!("{at} needs an `edge` name"));
        };
        return Ok(WorkflowWhen::Loop {
            edge: edge.trim().to_string(),
            comparison: WhenComparison::Eq,
            count: u32::try_from(number).map_err(|_| format!("{at} must fit in 32 bits"))?,
        });
    }
    let serde_json::Value::Object(map) = value else {
        return Err(format!("{at} must be a number or a condition mapping"));
    };
    let named_edge = match map.get("edge").or_else(|| map.get("loop")) {
        Some(edge_value) => Some(
            edge_value
                .as_str()
                .ok_or_else(|| format!("{at}.edge must be a string"))?
                .trim()
                .to_string(),
        ),
        None => edge.map(str::to_string),
    };
    if let Some(exhausted_value) = map.get("exhausted") {
        let Some(edge) = named_edge else {
            return Err(format!("{at} needs an `edge` name"));
        };
        return Ok(WorkflowWhen::LoopExhausted {
            edge,
            exhausted: when_truth(exhausted_value, &format!("{at}.exhausted"))?,
        });
    }
    let Some(edge) = named_edge else {
        // `loop: { review-fix: { at_least: 2 } }` is shorthand for one loop.
        if map.len() == 1 {
            let (edge, condition) = map.iter().next().unwrap();
            return when_loop(condition.clone(), Some(edge), at);
        }
        return Err(format!("{at} needs an `edge` name"));
    };
    let mut comparisons = when_comparison_fields(&map, at)?;
    if comparisons.len() == 1 {
        let (comparison, count) = comparisons.pop().unwrap();
        Ok(WorkflowWhen::Loop {
            edge,
            comparison,
            count,
        })
    } else {
        Ok(WorkflowWhen::All(
            comparisons
                .into_iter()
                .map(|(comparison, count)| WorkflowWhen::Loop {
                    edge: edge.clone(),
                    comparison,
                    count,
                })
                .collect(),
        ))
    }
}

fn when_artifact(value: serde_json::Value, at: &str) -> Result<WorkflowWhen, String> {
    match value {
        serde_json::Value::String(name) => Ok(WorkflowWhen::Artifact {
            stage: None,
            name: when_unquote(&name),
            present: true,
        }),
        serde_json::Value::Object(map) => {
            let name = map
                .get("name")
                .or_else(|| map.get("artifact"))
                .and_then(|value| value.as_str())
                .ok_or_else(|| format!("{at} needs a `name`"))?
                .trim()
                .to_string();
            let stage = map
                .get("stage")
                .and_then(|value| value.as_str())
                .map(|stage| stage.trim().to_string());
            let present = if let Some(present) = map.get("present") {
                when_truth(present, &format!("{at}.present"))?
            } else if let Some(absent) = map.get("absent") {
                !when_truth(absent, &format!("{at}.absent"))?
            } else {
                true
            };
            for key in map.keys() {
                if !matches!(
                    key.as_str(),
                    "name" | "artifact" | "stage" | "present" | "absent"
                ) {
                    return Err(format!(
                        "{at} has unknown key `{key}`: use name, stage, present or absent"
                    ));
                }
            }
            Ok(WorkflowWhen::Artifact {
                stage,
                name,
                present,
            })
        }
        other => Err(format!(
            "{at} must be an artifact name or mapping, not {other}"
        )),
    }
}

/// Split an expression on a top-level operator, respecting parentheses. Used
/// only for the optional condition string form; the mapping form is canonical.
fn when_split_top<'a>(text: &'a str, op: &str, word: Option<&str>) -> Vec<&'a str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let bytes = text.as_bytes();
    let lower = text.to_ascii_lowercase();
    let mut index = 0usize;
    while index < bytes.len() {
        let ch = bytes[index] as char;
        if ch == '(' {
            depth += 1;
            index += 1;
            continue;
        }
        if ch == ')' {
            depth -= 1;
            index += 1;
            continue;
        }
        if depth == 0 {
            if text[index..].starts_with(op) {
                parts.push(text[start..index].trim());
                index += op.len();
                start = index;
                continue;
            }
            if let Some(word) = word {
                let remaining = &lower[index..];
                if remaining.starts_with(word) {
                    let before_ok = index == 0 || !bytes[index - 1].is_ascii_alphanumeric();
                    let after = index + word.len();
                    let after_ok = after >= bytes.len() || !bytes[after].is_ascii_alphanumeric();
                    if before_ok && after_ok {
                        parts.push(text[start..index].trim());
                        index = after;
                        start = index;
                        continue;
                    }
                }
            }
        }
        index += 1;
    }
    if !parts.is_empty() {
        parts.push(text[start..].trim());
    }
    parts
}

fn when_strip_outer_parens(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim();
        if !(trimmed.starts_with('(') && trimmed.ends_with(')')) {
            return trimmed;
        }
        let mut depth = 0i32;
        let mut wraps = true;
        for (index, ch) in trimmed.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && index != trimmed.len() - 1 {
                        wraps = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if !wraps {
            return trimmed;
        }
        text = &trimmed[1..trimmed.len() - 1];
    }
}

fn parse_when_string(text: &str) -> Result<WorkflowWhen, String> {
    let text = when_strip_outer_parens(text.trim());
    if text.is_empty() {
        return Err("an empty when condition".into());
    }
    let or_parts = when_split_top(text, "||", Some("or"));
    if or_parts.len() > 1 {
        let mut parts = Vec::new();
        for part in or_parts {
            parts.push(parse_when_string(part)?);
        }
        return Ok(WorkflowWhen::Any(parts));
    }
    let and_parts = when_split_top(text, "&&", Some("and"));
    if and_parts.len() > 1 {
        let mut parts = Vec::new();
        for part in and_parts {
            parts.push(parse_when_string(part)?);
        }
        return Ok(WorkflowWhen::All(parts));
    }
    if let Some(rest) = text.strip_prefix('!') {
        return Ok(WorkflowWhen::Not(Box::new(parse_when_string(rest)?)));
    }
    let lower = text.to_ascii_lowercase();
    for (prefix, present) in [
        ("has_artifact(", true),
        ("artifact_present(", true),
        ("artifact_absent(", false),
        ("artifact(", true),
    ] {
        if lower.starts_with(prefix) && text.ends_with(')') {
            let inner = &text[prefix.len()..text.len() - 1];
            let name = when_unquote(inner);
            if name.is_empty() {
                return Err("an artifact condition needs a name".into());
            }
            return Ok(WorkflowWhen::Artifact {
                stage: None,
                name,
                present,
            });
        }
    }
    // Find the first comparison operator.
    let mut found: Option<(usize, &str)> = None;
    for op in [">=", "<=", "==", "!=", ">", "<"] {
        if let Some(position) = text.find(op) {
            if found.is_none_or(|(existing, existing_op)| {
                position < existing || (position == existing && op.len() > existing_op.len())
            }) {
                found = Some((position, op));
            }
        }
    }
    if let Some((position, op)) = found {
        let left = text[..position].trim();
        let right = when_unquote(text[position + op.len()..].trim());
        let comparison =
            WhenComparison::parse(op).ok_or_else(|| format!("`{op}` is not a comparison"))?;
        let left_lower = left.to_ascii_lowercase();
        if left_lower == "path" {
            return match comparison {
                WhenComparison::Eq => Ok(WorkflowWhen::PathEquals(right)),
                WhenComparison::Ne => Ok(WorkflowWhen::PathNotEquals(right)),
                _ => Err(format!("path supports == and !=, not `{op}`")),
            };
        }
        if matches!(left_lower.as_str(), "visit" | "visits" | "stage.visit") {
            let count: u32 = right
                .parse()
                .map_err(|_| format!("`{right}` is not a non-negative integer"))?;
            return Ok(WorkflowWhen::Visit { comparison, count });
        }
        if matches!(
            left_lower.as_str(),
            "fanout.joined" | "joined" | "fanout.satisfied" | "satisfied"
        ) {
            let wanted = match right.to_ascii_lowercase().as_str() {
                "true" => true,
                "false" => false,
                _ => return Err(format!("`{right}` is not true or false")),
            };
            let wanted = if matches!(comparison, WhenComparison::Eq) {
                wanted
            } else if matches!(comparison, WhenComparison::Ne) {
                !wanted
            } else {
                return Err(format!("boolean conditions support == and !=, not `{op}`"));
            };
            return Ok(if left_lower.ends_with("joined") {
                WorkflowWhen::Fanout {
                    joined: Some(wanted),
                    satisfied: None,
                    succeeded_at_least: None,
                }
            } else {
                WorkflowWhen::Fanout {
                    joined: None,
                    satisfied: Some(wanted),
                    succeeded_at_least: None,
                }
            });
        }
        if left_lower == "fanout.succeeded" || left_lower == "fanout.succeeded_count" {
            let count: u32 = right
                .parse()
                .map_err(|_| format!("`{right}` is not a non-negative integer"))?;
            if !matches!(comparison, WhenComparison::Ge) {
                return Err("fanout.succeeded supports >= only".into());
            }
            return Ok(WorkflowWhen::Fanout {
                joined: None,
                satisfied: None,
                succeeded_at_least: Some(count),
            });
        }
        if let Some(rest) = left_lower
            .strip_prefix("loops.")
            .or_else(|| left_lower.strip_prefix("loop."))
            .or_else(|| left_lower.strip_prefix("loop_count."))
        {
            if let Some(edge) = rest.strip_suffix(".exhausted") {
                let wanted = match right.to_ascii_lowercase().as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return Err(format!("`{right}` is not true or false")),
                };
                let wanted = match comparison {
                    WhenComparison::Eq => wanted,
                    WhenComparison::Ne => !wanted,
                    _ => return Err("exhausted supports == and != only".into()),
                };
                return Ok(WorkflowWhen::LoopExhausted {
                    edge: edge.to_string(),
                    exhausted: wanted,
                });
            }
            let edge = rest.strip_suffix(".count").unwrap_or(rest);
            let count: u32 = right
                .parse()
                .map_err(|_| format!("`{right}` is not a non-negative integer"))?;
            return Ok(WorkflowWhen::Loop {
                edge: edge.to_string(),
                comparison,
                count,
            });
        }
        if left_lower == "artifact" {
            return match comparison {
                WhenComparison::Eq => Ok(WorkflowWhen::Artifact {
                    stage: None,
                    name: right,
                    present: true,
                }),
                WhenComparison::Ne => Ok(WorkflowWhen::Artifact {
                    stage: None,
                    name: right,
                    present: false,
                }),
                _ => Err("artifact supports == and != only".into()),
            };
        }
        if let Some(rest) = left
            .strip_prefix("artifact:")
            .or_else(|| left.strip_prefix("artifact."))
        {
            let (stage, name) = match rest.split_once(':') {
                Some((stage, name)) => (Some(stage.trim().to_string()), name.trim().to_string()),
                None => (None, rest.trim().to_string()),
            };
            let present = match right.to_ascii_lowercase().as_str() {
                "true" => true,
                "false" => false,
                _ => {
                    return Err(format!(
                        "`{right}` is not true or false for artifact `{name}`"
                    ));
                }
            };
            let present = match comparison {
                WhenComparison::Eq => present,
                WhenComparison::Ne => !present,
                _ => return Err("artifact presence supports == and != only".into()),
            };
            return Ok(WorkflowWhen::Artifact {
                stage,
                name,
                present,
            });
        }
        return Err(format!(
            "unknown condition left side `{left}`: use path, loop.<edge>, artifact, visit or fanout"
        ));
    }
    if let Some(rest) = lower
        .strip_prefix("fanout.joined")
        .or_else(|| lower.strip_prefix("fanout.satisfied"))
    {
        if rest.trim().is_empty() {
            let joined = lower.starts_with("fanout.joined");
            return Ok(if joined {
                WorkflowWhen::Fanout {
                    joined: Some(true),
                    satisfied: None,
                    succeeded_at_least: None,
                }
            } else {
                WorkflowWhen::Fanout {
                    joined: None,
                    satisfied: Some(true),
                    succeeded_at_least: None,
                }
            });
        }
    }
    if let Some(rest) = lower
        .strip_prefix("loops.")
        .or_else(|| lower.strip_prefix("loop."))
    {
        if let Some(edge) = rest.strip_suffix(".exhausted") {
            return Ok(WorkflowWhen::LoopExhausted {
                edge: edge.to_string(),
                exhausted: true,
            });
        }
    }
    for prefix in ["artifact:", "artifact."] {
        if let Some(rest) = text.strip_prefix(prefix) {
            let (stage, name) = match rest.split_once(':') {
                Some((stage, name)) => (Some(stage.trim().to_string()), name.trim().to_string()),
                None => (None, rest.trim().to_string()),
            };
            if name.is_empty() {
                return Err("an artifact condition needs a name".into());
            }
            return Ok(WorkflowWhen::Artifact {
                stage,
                name,
                present: true,
            });
        }
    }
    Err(format!(
        "could not read when condition `{text}`: use `path == <name>`, `loops.<edge> >= <n>`, `artifact:<name>`, `visit >= <n>`, `fanout.joined`, or a mapping"
    ))
}

impl Serialize for WorkflowWhen {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let value = match self {
            WorkflowWhen::All(parts) => serde_json::json!({
                "all": parts.iter().map(WorkflowWhen::as_json).collect::<Vec<_>>()
            }),
            WorkflowWhen::Any(parts) => serde_json::json!({
                "any": parts.iter().map(WorkflowWhen::as_json).collect::<Vec<_>>()
            }),
            WorkflowWhen::Not(inner) => serde_json::json!({ "not": inner.as_json() }),
            WorkflowWhen::PathEquals(name) => serde_json::json!({ "path": name }),
            WorkflowWhen::PathNotEquals(name) => serde_json::json!({ "path_not": name }),
            WorkflowWhen::Loop {
                edge,
                comparison,
                count,
            } => serde_json::json!({
                "loop": { "edge": edge, "op": comparison.as_str(), "count": count }
            }),
            WorkflowWhen::LoopExhausted { edge, exhausted } => serde_json::json!({
                "loop": { "edge": edge, "exhausted": exhausted }
            }),
            WorkflowWhen::Artifact {
                stage,
                name,
                present,
            } => {
                let mut artifact = serde_json::Map::new();
                artifact.insert("name".into(), serde_json::json!(name));
                if let Some(stage) = stage {
                    artifact.insert("stage".into(), serde_json::json!(stage));
                }
                artifact.insert("present".into(), serde_json::json!(present));
                serde_json::json!({ "artifact": artifact })
            }
            WorkflowWhen::Visit { comparison, count } => serde_json::json!({
                "visit": { "op": comparison.as_str(), "count": count }
            }),
            WorkflowWhen::Fanout {
                joined,
                satisfied,
                succeeded_at_least,
            } => {
                let mut fanout = serde_json::Map::new();
                if let Some(joined) = joined {
                    fanout.insert("joined".into(), serde_json::json!(joined));
                }
                if let Some(satisfied) = satisfied {
                    fanout.insert("satisfied".into(), serde_json::json!(satisfied));
                }
                if let Some(count) = succeeded_at_least {
                    fanout.insert("succeeded_at_least".into(), serde_json::json!(count));
                }
                serde_json::json!({ "fanout": fanout })
            }
        };
        value.serialize(serializer)
    }
}

impl WorkflowWhen {
    fn as_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

impl<'de> Deserialize<'de> for WorkflowWhen {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        when_from_value(value, "when").map_err(serde::de::Error::custom)
    }
}

/// One named route through a template (issue #419): `feature`, `bug-fix`,
/// `perf`, `why`, `refactoring`, `swarm-race`, `prototype`, `spec`, `eval`,
/// `visual-parity`. It names where the run starts and the stages it normally
/// walks; the routes themselves are still the template's transitions, so a path
/// is a name over stages that already exist rather than a graph of its own.
///
/// It is a closed vocabulary: a name and a stage set, never a predicate over
/// scores or artifact text (ADR 0021 rejected that compiler on purpose). The
/// path's stage set filters what `next_stages` offers and which declared
/// transitions belong to the route; a dynamic move by the working AI may still
/// enter any declared stage (issue #1206).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkflowPath {
    /// The name a caller starts a run on (`bug-fix`).
    pub name: String,
    /// The stage a run on this path starts in.
    pub entry: String,
    /// The stages the route normally walks. One the template does not declare
    /// is a load error; the path's stage set filters declared transitions and
    /// `next_stages`, while dynamic moves may still enter other declared stages
    /// (issue #1206).
    pub stages: Vec<String>,
    /// Who says done on this path, when the path differs from the template:
    /// `confirm` waits for the person's verdict before the terminal stage and
    /// `auto` takes the reviewer's. Absent means the template's `mergeMode`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_mode: Option<MergeMode>,
    /// How this path integrates approved work, when it differs from the
    /// template (issue #1146): `github-pr` or `local-ff`. Absent means the
    /// template's `integration`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integration: Option<Integration>,
}

/// A workflow template as data: the whole vocabulary the machine interprets —
/// the stage set, each stage's contract, the counted edges, the entry and the
/// terminal stage (issues #46, #145).
///
/// `development` is the engine's shipped `workflows/development.yaml` (seeded
/// into a bot's home, issue #420) and a bot's own templates are parsed from
/// `<home>/workflows/*.yaml`; both are this type, so `advance` validates one
/// shape. A run freezes its copy at birth
/// ([`WorkflowRun::template`]), which is why this is owned rather than
/// `&'static`: editing the YAML afterwards does not change a run in flight.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkflowTemplate {
    /// The id a caller names (`development`, or a file stem).
    pub id: String,
    /// What the workflow is called, in words (`Development`).
    pub title: String,
    /// One line saying when to use this workflow, for a parent choosing one
    /// (issue #838). Defaults to [`Self::title`] when a template omits it, so
    /// hand-written templates stay readable in the prompt index.
    #[serde(default)]
    pub description: String,
    /// The stage a new run starts in.
    pub entry: String,
    /// The stage that ends it: a run there does not move again.
    pub terminal: String,
    /// Every stage name the workflow knows.
    pub stages: Vec<String>,
    /// Who says the last word (issue #298): a `confirm` workflow refuses the
    /// move into its terminal stage until the person's own verdict is
    /// recorded, and an `auto` one takes the reviewer's. Defaults to `auto`,
    /// which is what a template that says nothing means and what every run did
    /// before the field existed; `confirm` is kept for a template that declares
    /// it.
    #[serde(default)]
    pub merge_mode: MergeMode,
    /// How approved work is integrated (issue #1146): `github-pr` (default) or
    /// `local-ff`. A path's own `integration` overrides this for runs on it.
    #[serde(default)]
    pub integration: Integration,
    /// The edges the machine counts, with the skill's documented limit.
    pub loops: Vec<WorkflowLoop>,
    /// The named routes a run may take (issue #419): a path names an entry
    /// stage and the stages it normally walks. A run started on one freezes it
    /// beside the criteria; its stage set filters what `next_stages` offers and
    /// which declared transitions are eligible, while a dynamic move may still
    /// enter any declared stage (issue #1206). Empty means the template has one
    /// route, its own `entry` and every stage it declares — what every template
    /// was before paths existed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<WorkflowPath>,
    /// The transitions this template hands to the engine (issue #301): taken
    /// when their trigger happens, not when a chat asks for them. A template
    /// with none is walked by the run's chat, as every template was before.
    pub transitions: Vec<WorkflowTransition>,
    /// What each stage hands over and whether its completion is judged.
    pub contracts: Vec<StageContract>,
}

impl WorkflowTemplate {
    /// Whether `stage` is one this workflow declares.
    pub fn knows(&self, stage: &str) -> bool {
        self.stage_name(stage).is_some()
    }

    /// The path `name` names, when the template declares it (issue #419).
    pub fn path(&self, name: &str) -> Option<&WorkflowPath> {
        self.paths
            .iter()
            .find(|path| path.name.eq_ignore_ascii_case(name.trim()))
    }

    /// The name of a path as the template spells it (`Bug-Fix` lands on
    /// `bug-fix`).
    pub fn path_name(&self, name: &str) -> Option<&str> {
        self.path(name).map(|path| path.name.as_str())
    }

    /// Every path's name, for a refusal that lists them.
    pub fn path_names(&self) -> Vec<&str> {
        self.paths.iter().map(|path| path.name.as_str()).collect()
    }

    /// Where a run on this path starts: the path's own entry stage, or — with
    /// no path named and no `entry` for it — the template's entry.
    pub fn entry_of(&self, path: Option<&str>) -> Option<&str> {
        match path.map(str::trim).filter(|path| !path.is_empty()) {
            Some(name) => self.path(name).map(|path| path.entry.as_str()),
            None => Some(self.entry.as_str()),
        }
    }

    /// Whether `stage` is one the named path lists (issue #419): its stage set
    /// filters what `next_stages` offers and which declared transitions belong
    /// to the route, though a dynamic move may still enter any declared stage
    /// (issue #1206). With no path named every stage the template declares is
    /// included, which is what a run did before paths existed.
    pub fn path_includes(&self, path: Option<&str>, stage: &str) -> bool {
        let Some(name) = path.map(str::trim).filter(|path| !path.is_empty()) else {
            return true;
        };
        self.path(name)
            .map(|path| {
                path.stages
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(stage.trim()))
            })
            .unwrap_or(false)
    }

    /// The stages a run on `path` may occupy, as the template spells them; empty
    /// when it names no path (the whole stage list).
    pub fn stages_of(&self, path: Option<&str>) -> Vec<&str> {
        match path.map(str::trim).filter(|path| !path.is_empty()) {
            Some(name) => self
                .path(name)
                .map(|path| path.stages.iter().map(String::as_str).collect())
                .unwrap_or_default(),
            None => self.stages.iter().map(String::as_str).collect(),
        }
    }

    /// The name as the workflow spells it (so a caller's `Merge-Proposal`
    /// lands on the canonical `merge-proposal`).
    pub fn stage_name(&self, stage: &str) -> Option<&str> {
        self.stages
            .iter()
            .map(String::as_str)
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
    pub fn edge_name(&self, edge: &str) -> Option<&str> {
        self.loops
            .iter()
            .map(|looped| looped.edge.as_str())
            .find(|known| known.eq_ignore_ascii_case(edge.trim()))
    }

    /// The edges this workflow counts, in the order the skill names them.
    pub fn edges(&self) -> Vec<&str> {
        self.loops
            .iter()
            .map(|looped| looped.edge.as_str())
            .collect()
    }

    /// The contract a stage declares, when it declares one.
    pub fn contract(&self, stage: &str) -> Option<&StageContract> {
        self.contracts
            .iter()
            .find(|contract| contract.stage.eq_ignore_ascii_case(stage.trim()))
    }

    /// What a stage must hand over before it may move on.
    pub fn produces(&self, stage: &str) -> &[String] {
        self.contract(stage)
            .map(|contract| contract.produces.as_slice())
            .unwrap_or(&[])
    }

    /// The deliverable as this workflow spells it, when `stage` declares it:
    /// the name an artifact is stored under, whatever case the caller used.
    pub fn artifact_name(&self, stage: &str, name: &str) -> Option<&str> {
        self.produces(stage)
            .iter()
            .map(String::as_str)
            .find(|known| known.eq_ignore_ascii_case(name.trim()))
    }

    /// The role that runs `stage`, when the template names one.
    pub fn role_of(&self, stage: &str) -> Option<&str> {
        self.contract(stage)
            .and_then(|contract| contract.role.as_deref())
            .map(str::trim)
            .filter(|role| !role.is_empty())
    }

    /// The role that decides `stage`: the contract's `decisionRole`, or the
    /// reviewer role when it names none. A judged stage uses this role to pick
    /// the decision thread's subbot and model; an unjudged stage has no
    /// decision role the engine consults.
    pub fn decision_role_of(&self, stage: &str) -> &str {
        self.contract(stage)
            .and_then(|contract| contract.decision_role.as_deref())
            .map(str::trim)
            .filter(|role| !role.is_empty())
            .unwrap_or(REVIEWER_ROLE)
    }

    /// The decision role exactly as the contract declares it, when it names one.
    pub fn declared_decision_role(&self, stage: &str) -> Option<&str> {
        self.contract(stage)
            .and_then(|contract| contract.decision_role.as_deref())
            .map(str::trim)
            .filter(|role| !role.is_empty())
    }

    /// Whether leaving this stage needs a judgment from a separate context.
    pub fn is_judged(&self, stage: &str) -> bool {
        self.contract(stage).is_some_and(|contract| contract.judged)
    }

    /// Whether `stage` is the delivery stage that hands the merge receipt over
    /// (issue #844): the stage whose contract produces `merge-receipt`. A
    /// method names its merge stage this way rather than by spelling `merge`,
    /// so a template whose delivery gate has another name still gets the same
    /// gate and receipt validation.
    pub fn is_merge_stage(&self, stage: &str) -> bool {
        self.produces(stage)
            .iter()
            .any(|name| name.eq_ignore_ascii_case(MERGE_RECEIPT))
    }

    /// The forge steps this stage declares, in the order it declares them
    /// (issue #292). Empty for a stage that publishes nothing.
    pub fn publishes(&self, stage: &str) -> &[PublishDeclaration] {
        self.contract(stage)
            .map(|contract| contract.publishes.as_slice())
            .unwrap_or(&[])
    }

    /// Whether a stage's declared `step` runs when the run leaves it by the
    /// move `on` that lands on `to` (issue #377).
    ///
    /// Every step is part of leaving a stage — the evidence the next stage (or
    /// the person) reads. The one narrowing is a **conclusion**: a named
    /// outcome the template routes into the terminal stage (issue #419:
    /// `budget-met`, `no-change`, `conclusion`) is the run ending on the
    /// artifact it handed over, not a change being proposed. A `publish-pr`
    /// here would open an orphan pull request for a change nobody made, so
    /// that step alone is skipped; a judged stage's `post-review` still
    /// certifies the work it judged. Merge execution is no longer a publish
    /// step at all (issue #844): the agent merges in the `merge` stage and
    /// records its receipt there.
    pub fn publishes_on(&self, step: PublishStep, on: TransitionOn, to: &str) -> bool {
        let concludes = on == TransitionOn::Outcome && self.is_finished(to);
        !(concludes && step == PublishStep::PullRequest)
    }

    /// Whether this stage may fan out into independent children (issue #89).
    pub fn fans_out(&self, stage: &str) -> bool {
        self.contract(stage).is_some_and(|contract| contract.fanout)
    }

    /// The stages that do fan out: what a refusal names as the alternative.
    pub fn fanout_stages(&self) -> Vec<&str> {
        self.contracts
            .iter()
            .filter(|contract| contract.fanout)
            .map(|contract| contract.stage.as_str())
            .collect()
    }

    /// The transition this template declares out of `from` on `on`, when it
    /// declares one: the engine's cue to move the run itself (issue #301).
    /// This is the unqualified lookup; a run with a path resolves through
    /// [`WorkflowTemplate::transition_candidates`] so its modified edge wins.
    pub fn transition(&self, from: &str, on: TransitionOn) -> Option<&WorkflowTransition> {
        self.transition_candidates(from, on, None, None)
            .into_iter()
            .next()
    }

    /// The transitions out of `from` on `on` that may be candidates for a run
    /// on `path` (issue #653): filtered by the path's stage set, then by the
    /// path-modifier rule — a matching `path` modifier wins, otherwise
    /// unqualified transitions are the fallback, and edges for another path are
    /// never candidates. On `on: outcome`, `outcome` filters to that name.
    ///
    /// Conditions (`when`) are intentionally not evaluated here: the caller
    /// has the ledger row, and selection refuses when zero or more than one
    /// candidate is eligible rather than silently picking declaration order.
    pub fn transition_candidates<'a>(
        &'a self,
        from: &str,
        on: TransitionOn,
        path: Option<&str>,
        outcome: Option<&str>,
    ) -> Vec<&'a WorkflowTransition> {
        let path = path.map(str::trim).filter(|path| !path.is_empty());
        let matching: Vec<&WorkflowTransition> = self
            .transitions
            .iter()
            .filter(|step| {
                step.from.eq_ignore_ascii_case(from.trim())
                    && step.on == on
                    && match (on, outcome) {
                        (TransitionOn::Outcome, Some(outcome)) => step.routes(from, outcome),
                        (TransitionOn::Outcome, None) => false,
                        _ => true,
                    }
            })
            .collect();
        if let Some(named) = path {
            let on_path: Vec<&WorkflowTransition> = matching
                .iter()
                .copied()
                .filter(|step| {
                    step.path
                        .as_deref()
                        .is_some_and(|modifier| modifier.trim().eq_ignore_ascii_case(named))
                })
                .collect();
            if !on_path.is_empty() {
                on_path
            } else {
                matching
                    .into_iter()
                    .filter(|step| step.path.is_none())
                    .collect()
            }
        } else {
            matching
                .into_iter()
                .filter(|step| step.path.is_none())
                .collect()
        }
    }

    /// The path-qualified transition lookup for a run on `path`: the exact
    /// modifier when one exists, otherwise the unqualified fallback.
    pub fn transition_on_path(
        &self,
        from: &str,
        on: TransitionOn,
        path: Option<&str>,
    ) -> Option<&WorkflowTransition> {
        self.transition_candidates(from, on, path, None)
            .into_iter()
            .next()
    }

    /// The stages a run may move to from `from`, as the template declares them:
    /// the transitions' targets, or — for a template that declares none — every
    /// other stage, which is how it was walked before.
    pub fn next_stages(&self, from: &str) -> Vec<&str> {
        self.next_stages_on(None, from)
    }

    /// The stages a run **on `path`** is offered from `from` (issue #419): the
    /// template's transitions resolved through
    /// [`WorkflowTemplate::transition_candidates`], so a path modifier wins
    /// over an unqualified fallback and another path's modifier is never
    /// offered, and targets are filtered to the path's stage set. Without a path
    /// every declared target is offered, which is what a run did before paths
    /// existed. This lists declared transitions only: a dynamic move may still
    /// enter any declared stage (issue #1206).
    pub fn next_stages_on(&self, path: Option<&str>, from: &str) -> Vec<&str> {
        // Whether the template declares any step out of this stage at all: a
        // template that declares none is walked by its bot, and only then is
        // every other declared stage the right answer. A stage whose steps all
        // land outside the path offers nothing, which is the truth rather than
        // a list the run cannot take.
        let declared_here = self
            .transitions
            .iter()
            .any(|step| step.from.eq_ignore_ascii_case(from.trim()));
        if declared_here {
            return self.transition_targets_on(from, path);
        }
        self.stages
            .iter()
            .map(String::as_str)
            .filter(|stage| !stage.eq_ignore_ascii_case(from.trim()))
            .collect()
    }

    /// The declared transition targets offered from `from` on `path`, resolved
    /// through [`WorkflowTemplate::transition_candidates`] so path modifiers
    /// win over unqualified fallbacks and the path's stage set filters targets.
    /// Empty for a template that declares no transitions from `from`.
    pub fn transition_targets_on(&self, from: &str, path: Option<&str>) -> Vec<&str> {
        let mut targets = Vec::new();
        for step in &self.transitions {
            if !step.from.eq_ignore_ascii_case(from.trim()) {
                continue;
            }
            let candidate = self
                .transition_candidates(from, step.on, path, step.outcome.as_deref())
                .iter()
                .any(|candidate| std::ptr::eq(*candidate, step));
            if !candidate {
                continue;
            }
            let target = self.stage_name(&step.to).unwrap_or(step.to.as_str());
            if !targets
                .iter()
                .any(|known: &&str| known.eq_ignore_ascii_case(target))
            {
                targets.push(target);
            }
        }
        targets
    }

    /// The transition an `outcome` verdict named on `from` takes (issue #419):
    /// the declared route for that name, when the stage declares it. This is
    /// the unqualified lookup; a run on a path resolves through
    /// [`WorkflowTemplate::outcome_transition_on_path`].
    pub fn outcome_transition(&self, from: &str, outcome: &str) -> Option<&WorkflowTransition> {
        self.transition_candidates(from, TransitionOn::Outcome, None, Some(outcome))
            .into_iter()
            .next()
    }

    /// The outcome route for a run on `path` (issue #653): an edge modified for
    /// that path wins over the unqualified fallback.
    pub fn outcome_transition_on_path(
        &self,
        from: &str,
        outcome: &str,
        path: Option<&str>,
    ) -> Option<&WorkflowTransition> {
        self.transition_candidates(from, TransitionOn::Outcome, path, Some(outcome))
            .into_iter()
            .next()
    }

    /// The outcomes a judged stage declares (issue #419), empty for one that
    /// declares none and is judged with `advance`/`loopBack`/`escalate`.
    pub fn outcomes(&self, stage: &str) -> &[String] {
        self.contract(stage)
            .map(|contract| contract.outcomes.as_slice())
            .unwrap_or(&[])
    }

    /// Whether a stage's judgment may name `outcome`.
    pub fn knows_outcome(&self, stage: &str, outcome: &str) -> bool {
        match self.contract(stage) {
            Some(contract) => contract.knows_outcome(outcome),
            None => Verdict::parse(outcome).is_some(),
        }
    }

    /// The declared moves out of `stage` on `path` that end the run (issue
    /// #578): an `advance` or a named outcome routed into the terminal stage. A
    /// `loopBack` is not one — it is the judgment rejecting the stage.
    ///
    /// A branching stage can have one move to the terminal and other moves that
    /// continue the walk: `root-cause` ends only on `no-change`, while `defect`
    /// goes to `fix`. The list is therefore the words that finish, not a claim
    /// that every completion of the stage does.
    ///
    /// Path-aware (issue #648): eligibility follows
    /// [`WorkflowTemplate::transition_candidates`], so a path modifier wins
    /// over an unqualified fallback and another path's modifier is not a
    /// candidate. A `review -> done` edge declared only for `tiny` therefore
    /// does not make `review` a finishing stage on `feature`.
    ///
    /// This is the template's own shape, not a stage name: a method whose last
    /// gate is called `jury` gets the same answer as `development`'s
    /// `merge-proposal` or `tiny`'s `review`.
    pub fn finishing_transitions(
        &self,
        stage: &str,
        path: Option<&str>,
    ) -> Vec<&WorkflowTransition> {
        self.transitions
            .iter()
            .filter(|step| {
                step.from.eq_ignore_ascii_case(stage.trim())
                    && matches!(step.on, TransitionOn::Advance | TransitionOn::Outcome)
                    && (self.is_finished(&step.to) || self.is_merge_stage(&step.to))
                    && self
                        .transition_candidates(stage, step.on, path, step.outcome.as_deref())
                        .iter()
                        .any(|candidate| std::ptr::eq(*candidate, *step))
            })
            .collect()
    }

    /// The merge mode a run on `path` uses: the path's own `mergeMode` when it
    /// sets one, otherwise the template's.
    pub fn merge_mode_for(&self, path: Option<&str>) -> MergeMode {
        path.map(str::trim)
            .filter(|path| !path.is_empty())
            .and_then(|name| self.path(name))
            .and_then(|path| path.merge_mode)
            .unwrap_or(self.merge_mode)
    }

    /// How a run on `path` integrates approved work (issue #1146): the path's
    /// own `integration` when it sets one, otherwise the template's.
    pub fn integration_for(&self, path: Option<&str>) -> Integration {
        path.map(str::trim)
            .filter(|path| !path.is_empty())
            .and_then(|name| self.path(name))
            .and_then(|path| path.integration)
            .unwrap_or(self.integration)
    }

    /// Who says the last word for the moves out of `stage` on `path` that end
    /// the run: `auto` takes the judgment, `confirm` waits for the person. `None`
    /// when no declared move from this stage reaches the terminal stage on that
    /// path.
    pub fn finishing_mode(&self, stage: &str, path: Option<&str>) -> Option<MergeMode> {
        (!self.finishing_transitions(stage, path).is_empty()).then(|| self.merge_mode_for(path))
    }

    /// Whether a run in `stage` is finished.
    pub fn is_finished(&self, stage: &str) -> bool {
        stage.eq_ignore_ascii_case(self.terminal.trim())
    }

    /// The template as a caller reads it: what the stages are, and what the
    /// loops mean (the procedure markdown is a separate document).
    pub fn view(&self) -> serde_json::Value {
        let description = if self.description.trim().is_empty() {
            self.title.as_str()
        } else {
            self.description.as_str()
        };
        serde_json::json!({
            "id": self.id,
            "title": self.title,
            "description": description,
            "entry": self.entry,
            "terminal": self.terminal,
            // Who says done (issue #298): read back rather than inferred from
            // a refusal, so a caller knows whether it still owes a person.
            "mergeMode": self.merge_mode.as_str(),
            "integration": self.integration.as_str(),
            "stages": self.stages,
            // The named routes a run may take (issue #419): read back so a
            // caller choosing one sees where each starts and what it covers.
            "paths": self.paths.iter().map(|path| {
                let mut view = serde_json::json!({
                    "name": path.name,
                    "entry": path.entry,
                    "stages": path.stages,
                });
                if let Some(mode) = path.merge_mode {
                    view["mergeMode"] = serde_json::json!(mode.as_str());
                }
                if let Some(integration) = path.integration {
                    view["integration"] = serde_json::json!(integration.as_str());
                }
                view
            }).collect::<Vec<serde_json::Value>>(),
            "loops": self.loops.iter().map(|looped| {
                let mut view = serde_json::json!({
                    "edge": looped.edge,
                    "limit": looped.limit,
                });
                if let Some(exhaust) = &looped.on_exhaust {
                    view["onExhaust"] = serde_json::json!({ "edge": exhaust.edge });
                }
                view
            }).collect::<Vec<serde_json::Value>>(),
            // Where the engine walks the run itself (issue #301): read back so
            // a caller knows which moves it no longer has to make.
            "transitions": self.transitions.iter().map(|step| {
                let mut view = serde_json::json!({
                    "from": step.from,
                    "on": step.on.as_str(),
                    "to": step.to,
                });
                if let Some(outcome) = &step.outcome {
                    view["outcome"] = serde_json::json!(outcome);
                }
                if let Some(edge) = &step.edge {
                    view["edge"] = serde_json::json!(edge);
                }
                if let Some(path) = &step.path {
                    view["path"] = serde_json::json!(path);
                }
                if let Some(when) = &step.when {
                    view["when"] = serde_json::to_value(when).unwrap_or(serde_json::Value::Null);
                }
                view
            }).collect::<Vec<serde_json::Value>>(),
            // What each stage hands over and whether it is judged (issue #87):
            // the same data `advance` enforces, so a caller reads the contract
            // rather than inferring it from a refusal.
            "contracts": self.contracts.iter().map(|contract| {
                let mut view = serde_json::json!({
                    "stage": contract.stage,
                    "produces": contract.produces,
                    "judged": contract.judged,
                    "fanout": contract.fanout,
                    // What the engine does at the forge when this stage is left
                    // (issue #292): the same list it executes.
                    "publishes": contract.publishes.iter()
                        .map(|declared| serde_json::json!({
                            "step": declared.step.as_str(),
                            "onUnavailable": declared.on_unavailable.as_str(),
                        }))
                        .collect::<Vec<serde_json::Value>>(),
                });
                // The role is shown only where one is named: a workflow that
                // names none is walked by the run's own chat, as before.
                if let Some(role) = &contract.role {
                    view["role"] = serde_json::json!(role);
                }
                // The named outcomes a judged stage may be given (issue #419):
                // read back so a reviewer names one the stage declares rather
                // than meeting the refusal.
                if !contract.outcomes.is_empty() {
                    view["outcomes"] = serde_json::json!(contract.outcomes);
                }
                view
            }).collect::<Vec<serde_json::Value>>(),
        })
    }
}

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
            "advance" | "pass" | "done" | "ok" => Some(Verdict::Advance),
            "loopback" | "loop-back" | "loop_back" | "loop" | "fix" | "ng" => {
                Some(Verdict::LoopBack)
            }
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

/// One criterion's result inside a judgment (issue #144): the criterion, what
/// the judge found for it, and — because a rubric either passes/fails or grades
/// — either a pass flag or a score.
///
/// A verdict's prose lets a judge say it scored the work without the ledger
/// being able to show a score; this row is what makes the claim checkable, and
/// what arena's per-criterion rubric, interrogate's agreement map and swarm's
/// rank-all read back. It is optional on the verdict, so every verdict written
/// before this row existed still reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowScore {
    /// The criterion, in the judge's words (a frozen criterion, or its short
    /// name when the judge restated it).
    pub criterion: String,
    /// Pass or fail, for a criterion that is a condition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass: Option<bool>,
    /// A grade from 0 to 100, for a rubric that scores rather than passes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<u32>,
    /// What the judge found for this criterion, in its own words.
    #[serde(default)]
    pub note: String,
}

/// A judgment of one stage's completion, recorded in the ledger with the
/// context that produced it, why, and which deliverables it rested on.
///
/// It is produced in a **separate thread** (ADR 0025, revised by ADR 0046): the
/// run's reviewer thread, run as the reviewer subbot, and the engine refuses a
/// verdict from the chat that did the work. The separation is identity — the
/// ledger records the reviewer thread and the subbot, and the implementer is
/// not offered the verdict tools at all (issue #240).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowVerdict {
    pub id: String,
    /// The stage judged.
    pub stage: String,
    pub verdict: Verdict,
    /// The named outcome the stage declared and the judgment named (issue #419):
    /// `fixed`, `no-change`, `budget-met`. `None` on a stage that declares none,
    /// whose judgment is the three words the machine has always known. The word
    /// is routed by the template's `on: outcome` transition of that name, and an
    /// undeclared name is refused before anything is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// What the judging context checked, in its own words.
    pub reason: String,
    /// The artifacts it judged, by contract name — evidence references, never
    /// the artifact bodies themselves.
    #[serde(default)]
    pub inputs: Vec<String>,
    /// The per-criterion results, when the judge scored a rubric (issue #144).
    /// Empty for a verdict given as one line, which stays valid: scores are
    /// optional, never a condition of the move.
    #[serde(default)]
    pub scores: Vec<WorkflowScore>,
    /// The judging context's identity: the reviewer subbot that wrote it, or
    /// `person` for a verdict the person recorded. An older row names the chat
    /// the engine built to judge with; the fields below are the structural half
    /// that replaced it.
    pub judge: String,
    /// The reviewer thread the verdict was written from (ADR 0046 §8, issue
    /// #240). Absent on a verdict the person recorded, and on a row written
    /// before the reviewer had a thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    /// The reviewer subbot whose thread wrote it: what makes the separation an
    /// identity rather than a comparison of chat ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subbot: Option<String>,
    pub at: DateTime<Utc>,
}

impl WorkflowVerdict {
    /// Whether the person recorded this verdict rather than an agent chat
    /// (issue #298). It is the structural half, not the `judge` label: an
    /// agent's verdict always names the chat it was written from, and the app
    /// records the person's with no thread at all.
    pub fn is_person(&self) -> bool {
        self.thread.is_none()
    }

    /// The word the move is made on (issue #419): the named outcome when the
    /// stage declared one, and the judgment's own word otherwise.
    pub fn word(&self) -> &str {
        self.outcome
            .as_deref()
            .unwrap_or_else(|| self.verdict.as_str())
    }

    /// Whether a move may be made on this verdict (issue #419): a named
    /// outcome permits one unless it is the person's `escalate`, and a bare
    /// judgment permits one unless it escalated.
    pub fn allows_a_move(&self) -> bool {
        match self.outcome.as_deref() {
            Some(outcome) => !outcome.eq_ignore_ascii_case("escalate"),
            None => self.verdict.allows_a_move(),
        }
    }
}

/// One thread a run works in, by role (ADR 0046 §7, issue #240): the thread the
/// implementer works in, the thread the reviewer judges in.
///
/// One thread per role per run: it persists across rounds (a reviewer has to
/// remember its own findings to verify a fix), and a task's threads are its own
/// — across tasks the role is a fresh thread. The row is what makes the
/// separation structural: a verdict counts only from the reviewer thread the
/// ledger recorded, and the implementer's chat is not a reviewer for any run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowThread {
    /// The role the thread fills (`implementer`, `reviewer`).
    pub role: String,
    /// The chat the role works in — its own thread, never another role's.
    pub chat_id: String,
    /// The subbot the thread runs as. `None` is the bot's implicit `worker`,
    /// which is what a thread that names none has always been.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subbot_id: Option<String>,
    pub started_at: DateTime<Utc>,
    /// When the brief for the stage it was started for was handed to the durable
    /// queue. `None` on a crash between the row and the send, so a retry sends
    /// it once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<DateTime<Utc>>,
    /// The stage whose brief the thread was last sent, and that stage's visit.
    /// The review loop revisits `review`, so the stage name alone cannot tell a
    /// new round from a repeat request (issue #240): a stage and visit the
    /// thread has not been briefed for is a brief to send, and a pair it has is
    /// a duplicate request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub briefed_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub briefed_visit: Option<u32>,
    /// The stage visit a settle watchdog has already re-woken this thread for:
    /// one reminder per brief, so a thread that keeps settling without a
    /// verdict is not woken in an unbounded loop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nudged_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nudged_visit: Option<u32>,
    /// The durable message id of the brief this thread was last sent for the
    /// current stage visit. The settle watchdog compares a settling turn's
    /// message id with this one, so the previous stage's turn settling after a
    /// re-brief cannot nudge the new stage before its own brief has run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief_message_id: Option<String>,
}

/// How a fan-out's children are joined (issue #89). The machine only counts
/// outcomes and compares them to the rule; what a `succeeded` child means is
/// still the parent stage's business.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JoinRule {
    /// Every child has to succeed: one failure leaves the join unsatisfied.
    All,
    /// The first success is enough: the other children are cancelled by the
    /// join itself, and that cancellation is recorded, not silent.
    Any,
    /// At least `quorum` successes: the rest are cancelled the same way.
    Quorum,
}

impl JoinRule {
    pub fn as_str(self) -> &'static str {
        match self {
            JoinRule::All => "all",
            JoinRule::Any => "any",
            JoinRule::Quorum => "quorum",
        }
    }

    pub fn parse(text: &str) -> Option<JoinRule> {
        match text.trim().to_ascii_lowercase().as_str() {
            "all" | "every" => Some(JoinRule::All),
            "any" | "first" => Some(JoinRule::Any),
            "quorum" | "most" => Some(JoinRule::Quorum),
            _ => None,
        }
    }

    /// Whether `succeeded` successes satisfy this rule on their own. `all`
    /// needs the child count, so it is answered by `WorkflowFanOut::satisfied`
    /// rather than here.
    pub fn satisfied_by(self, succeeded: usize, quorum: u32) -> bool {
        match self {
            JoinRule::All => false,
            JoinRule::Any => succeeded >= 1,
            JoinRule::Quorum => succeeded >= quorum.max(1) as usize,
        }
    }
}

/// What a child execution ended with. Every child that stops has one of these
/// in the ledger: a failure or a cancellation is an outcome the join reads, not
/// a silence the parent hangs on (issue #89).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChildOutcome {
    /// It handed its work over.
    Succeeded,
    /// It could not: the reason says what it hit.
    Failed,
    /// It was stopped — by the join that no longer needed it, or by the parent
    /// that gave up on it.
    Cancelled,
}

impl ChildOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            ChildOutcome::Succeeded => "succeeded",
            ChildOutcome::Failed => "failed",
            ChildOutcome::Cancelled => "cancelled",
        }
    }

    pub fn parse(text: &str) -> Option<ChildOutcome> {
        match text.trim().to_ascii_lowercase().as_str() {
            "succeeded" | "succeed" | "success" | "ok" | "done" => Some(ChildOutcome::Succeeded),
            "failed" | "fail" | "error" => Some(ChildOutcome::Failed),
            "cancelled" | "canceled" | "cancel" | "stopped" => Some(ChildOutcome::Cancelled),
            _ => None,
        }
    }

    /// Whether this outcome is the work the join was waiting for.
    pub fn succeeded(self) -> bool {
        matches!(self, ChildOutcome::Succeeded)
    }
}

/// What a child's report says about its own work, beyond whether it ran to the
/// end (issue #144): the structured status a join reads without re-reading the
/// prose — swarm's `PASS`/`ISSUES`/`BLOCKED`, interrogate's findings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChildStatus {
    /// The work is done and nothing is outstanding.
    Pass,
    /// The work was handed over, with findings the parent has to read.
    Issues,
    /// It could not finish the work: what blocked it is in the reason or the
    /// findings.
    Blocked,
}

impl ChildStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ChildStatus::Pass => "pass",
            ChildStatus::Issues => "issues",
            ChildStatus::Blocked => "blocked",
        }
    }

    pub fn parse(text: &str) -> Option<ChildStatus> {
        match text.trim().to_ascii_lowercase().as_str() {
            "pass" | "passed" | "ok" | "clean" => Some(ChildStatus::Pass),
            "issues" | "issue" | "findings" => Some(ChildStatus::Issues),
            "blocked" | "block" | "blocker" | "stuck" => Some(ChildStatus::Blocked),
            _ => None,
        }
    }
}

/// What one child handed back, recorded in the parent's run: the outcome, why,
/// and where its content lives (a file in the run's own directory — an
/// immutable reference once the join has read it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowChildOutcomeRow {
    pub outcome: ChildOutcome,
    /// The child's own words about what it produced or what it hit.
    #[serde(default)]
    pub reason: String,
    /// The structured verdict on the work, when the child gave one (issue
    /// #144). `None` for an outcome reported as `succeeded`/`failed`/
    /// `cancelled` plus prose, which stays valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ChildStatus>,
    /// What the child found, one item each, so the parent reads the findings
    /// rather than re-reading the prose (issue #144). Empty when it reported
    /// none.
    #[serde(default)]
    pub findings: Vec<String>,
    /// The content it handed over, relative to the profile's `workflow-artifacts`
    /// directory. `None` when it produced nothing (a failure, a cancellation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default)]
    pub bytes: u64,
    /// The context that recorded it: the child itself, or the parent reporting a
    /// child that could not report.
    pub by: String,
    pub at: DateTime<Utc>,
}

/// One independent child execution of a stage (issue #89): a chat the engine
/// built for it, what it was told, and what it ended with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowChild {
    pub id: String,
    /// Its position in the fan-out, 1-based: what a replacement reuses.
    pub slot: u32,
    /// The caller's short name for it (`verifier-a`): how the join names it.
    pub label: String,
    /// The context that runs it — never the run's own chat.
    pub chat_id: String,
    /// Built read-only: the child can read and report, and cannot edit. This is
    /// the construction, not an instruction it is asked to follow.
    pub read_only: bool,
    /// The checkout this child ran in (issue #143): a path the caller named —
    /// usually a worktree it made with `git worktree add`, which is its job and
    /// not the engine's — or the work chat's own when the caller named none,
    /// which is what every child got before. Recorded, so "two children wrote
    /// in parallel" is a fact of the ledger rather than a claim in prose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// What it was told to do, kept so a restart resumes the same brief.
    pub brief: String,
    pub started_at: DateTime<Utc>,
    /// When its brief reached the durable queue. `None` on a crash between the
    /// row and the send, so a retry sends it once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<DateTime<Utc>>,
    /// Its outcome, once it stopped — the one thing the join reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<WorkflowChildOutcomeRow>,
}

impl WorkflowChild {
    /// Whether the child is still running (nothing has been recorded for it).
    pub fn running(&self) -> bool {
        self.outcome.is_none()
    }

    /// Whether its work is the work the join waits for.
    pub fn succeeded(&self) -> bool {
        self.outcome
            .as_ref()
            .is_some_and(|outcome| outcome.outcome.succeeded())
    }
}

/// The children one stage of one visit spawned, and the join that collects
/// them (issue #89). A fan-out is a row of its own rather than a flag on the
/// stage, so its children, their identities and their outcomes survive a
/// restart as data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowFanOut {
    pub id: String,
    /// The stage that fanned out.
    pub stage: String,
    /// Which visit to it: a loop revisits `review`, and its second round fans
    /// out its own children rather than reusing the first round's.
    #[serde(default = "one_visit")]
    pub visit: u32,
    pub join: JoinRule,
    /// The successes a `quorum` join needs (ignored by the other rules).
    #[serde(default)]
    pub quorum: u32,
    pub children: Vec<WorkflowChild>,
    /// When the join was satisfied: after it, the outcomes are read-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined_at: Option<DateTime<Utc>>,
    /// Why the parent gave up on it instead of joining: a child that will never
    /// report must not hang the stage, and a join that timed out silently would
    /// be the silence the ledger exists to prevent. `Some` only with
    /// `joined_at`, and then the abandonment is what the stage moved on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abandoned: Option<String>,
    pub started_at: DateTime<Utc>,
}

impl WorkflowFanOut {
    /// The children that produced the work the join waits for.
    pub fn succeeded(&self) -> usize {
        self.children
            .iter()
            .filter(|child| child.succeeded())
            .count()
    }

    /// The children still running: the ones a refusal names as missing.
    pub fn running(&self) -> Vec<&WorkflowChild> {
        self.children
            .iter()
            .filter(|child| child.running())
            .collect()
    }

    /// The children that stopped without the work (failed or cancelled).
    pub fn failed(&self) -> Vec<&WorkflowChild> {
        self.children
            .iter()
            .filter(|child| {
                child
                    .outcome
                    .as_ref()
                    .is_some_and(|outcome| !outcome.outcome.succeeded())
            })
            .collect()
    }

    /// Whether the rule is satisfied by what has been recorded so far.
    pub fn satisfied(&self) -> bool {
        match self.join {
            JoinRule::All => self.children.iter().all(WorkflowChild::succeeded),
            JoinRule::Any => self.succeeded() >= 1,
            JoinRule::Quorum => self.succeeded() >= self.quorum.max(1) as usize,
        }
    }

    /// Whether it is still collecting children (`joined_at` unset).
    pub fn open(&self) -> bool {
        self.joined_at.is_none()
    }

    /// The child `chat_id` is running, when it is one of these.
    pub fn child_of_chat(&self, chat_id: &str) -> Option<&WorkflowChild> {
        self.children.iter().find(|child| child.chat_id == chat_id)
    }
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
    /// The checkout the run works in (issue #297): the working directory the
    /// turn that started it carried, kept durably rather than read back from
    /// the chat row — a bot's conversation row is its home, and the work is
    /// rarely there. The run's threads run here (the reviewer's, and every
    /// fan-out child that names no checkout of its own), and a turn revived
    /// after a restart lands here too. `None` for a row written before this
    /// field and for a run whose caller had no working folder: those read the
    /// chat row, as they always did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The workflow's id (`development`, or a template the bot wrote).
    pub workflow: String,
    /// The named route the run walks (issue #419): `feature`, `bug-fix`,
    /// `perf`, `why`, `refactoring`, `swarm-race`, `prototype`, `spec`, `eval`,
    /// `visual-parity`. Frozen with the
    /// criteria at start. `None` for a
    /// run that named none (the template's own default route) and for a row
    /// written before paths existed: those walk every stage, as they always did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The destination the parent work thread deposited with the engine for
    /// the current judged gate (issue #1206). It is held here rather than shown
    /// to the reviewer, so the reviewer judges only the criteria and the diff;
    /// an `OK` verdict advances to this stage and an `NG` returns the work to
    /// the parent. Cleared when the run moves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    /// The template as it stood when the run started (issue #145): the stages,
    /// the counted edges, the contracts. It is a copy rather than a lookup, so
    /// editing the YAML afterwards does not change a run in flight. `None` for a
    /// row written before templates were data; those read as the bundled
    /// `development`, which is what they were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<WorkflowTemplate>,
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
    /// The threads the run works in, one per role (ADR 0046 §7, issue #240).
    /// The implementer's is recorded at start; the reviewer's when the review
    /// is asked for. A row written before subbots has none, and its own chat is
    /// read as the implementer's.
    #[serde(default)]
    pub threads: Vec<WorkflowThread>,
    /// The fan-outs this run spawned, oldest first (issue #89).
    #[serde(default)]
    pub fanouts: Vec<WorkflowFanOut>,
    /// The forge writes the engine made for this run, oldest first (issue
    /// #292): one row per step per stage visit, successful or refused, with the
    /// URL it produced — the provenance a person reads to check that the pull
    /// request and the review exist rather than being told they do.
    #[serde(default)]
    pub publications: Vec<WorkflowPublication>,
    /// The exception the engine put in the run's own chat and has not been
    /// answered on yet (issue #301): a declared transition it could not take —
    /// a loop cap, a `confirm` workflow waiting for the person, a forge step
    /// that refused — or a verdict that escalated. `None` is the happy path,
    /// where nobody had to be woken. It is also the guard against saying the
    /// same thing twice: a stage with an attention row is one the parent
    /// already heard about, and a move clears it so a later visit can raise
    /// its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<WorkflowAttention>,
    /// The durable external waits this run declared (issue #845), oldest
    /// first: open rows plus the closed evidence they left behind. A move
    /// supersedes open waits from the stage it left.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waits: Vec<WorkflowWait>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One forge write the engine made on a run's behalf, or the agent's verified
/// merge receipt (issue #292, issue #844).
///
/// The row is the trace: which step ran, at which stage visit, on whose word
/// (the chat that moved the run or recorded the receipt), whether the write
/// landed, and what was answered. A refused step is recorded too — the move it
/// was gating did not happen, and the ledger says why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowPublication {
    /// The step (`publish-issue`, `publish-pr`, `post-review`, or the agent's
    /// `merge` receipt).
    pub step: PublicationStep,
    /// The stage whose gate it ran at.
    pub stage: String,
    /// Which visit to that stage: a loop publishes again, and the second
    /// round's review is its own rather than an edit of the first.
    pub visit: u32,
    /// Whether the forge took it. A step that did not is recorded with its
    /// reason; the move it gated was refused, unless the step was skipped.
    pub published: bool,
    /// Whether the gate skipped the step because the run had nowhere to
    /// publish to (issue #292, ADR 0061): a run without a checkout, or with
    /// one that is not a GitHub repository. The stage still moved — this row is
    /// how the ledger says the forge write did not happen and why.
    #[serde(default)]
    pub skipped: bool,
    /// What the forge answered, when it took it: the pull request's, the
    /// review's or the issue's URL. `None` for a refusal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The head commit a pull request publication covered, or the head the
    /// agent pinned on a merge receipt (issue #844): what lets a later receipt
    /// tell a covering publication from one the branch has moved past.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_oid: Option<String>,
    /// The issue number a `publish-issue` filed or adopted (issue #362): what a
    /// `publish-pr` composes `Closes #n` from. `None` for every other step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    /// One line for a reader: what was written where, or why nothing was.
    pub detail: String,
    /// The chat whose move ran the step: the implementer's turn, or the
    /// person's own advance from the app. Provenance is identity, not a claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// The verdict this step carried, for `post-review`: the reviewer thread's
    /// judgment the forge write stands on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    pub at: DateTime<Utc>,
}

/// Why the engine woke the run's own chat (issue #301): the parent leaves the
/// happy path, so the one thing it is told about is the exception that stopped
/// the machine. The row is the durable fact — a restart reads that the parent
/// already heard it — and the message in the chat is the delivery.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkflowAttention {
    /// The stage the run could not leave.
    pub stage: String,
    /// What the engine could not do, in the refusal's own words: the loop cap
    /// it reached, the person's word a `confirm` workflow waits for, the forge
    /// step that refused, or the verdict that escalated.
    pub reason: String,
    /// Whether the step only a person can take (issue #353): a `confirm`
    /// workflow's last word, an escalated judgment, an exhausted loop. The
    /// task this run belongs to stands `waitingUser` for as long as such a row
    /// is unspent (issue #339), so whose wait it is has to be on the record.
    #[serde(default)]
    pub for_person: bool,
    /// The durable input/approval ledger card this wait is shown on (issue
    /// #745). The attention row stays the workflow's navigation/task mark; the
    /// ledger row is the decision's state, so the sidebar can point at one card
    /// instead of keeping a second answer state of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub at: DateTime<Utc>,
}

/// The closed vocabulary of conditions a durable workflow wait watches (issue
/// #845). Each is a named kind over engine facts, never a forge call: a
/// provider lands by extending the resolver behind the facts, not by adding a
/// kind here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WaitKind {
    /// A change request's CI checks for a pinned head OID.
    ChangeRequestCi,
    /// A change request's own state (`merged`, `closed`).
    ChangeRequestState,
    /// A wall-clock instant (`due`).
    At,
    /// An outside event routed through the automation intake.
    Event,
    /// Only a person or agent message / cancel clears it.
    Manual,
    /// An engine-managed retry of a rate-limited `publish-pr` (issue #911):
    /// the wait is declared by the gate itself, carries the move it gates and
    /// retries automatically when its window passes. Not declared by an agent.
    PublishRetry,
}

impl WaitKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ChangeRequestCi => "changeRequestCi",
            Self::ChangeRequestState => "changeRequestState",
            Self::At => "at",
            Self::Event => "event",
            Self::Manual => "manual",
            Self::PublishRetry => "publishRetry",
        }
    }

    /// Parse the names the tool surface accepts, including short aliases for
    /// the provider-neutral change-request kinds.
    pub fn parse(text: &str) -> Option<Self> {
        let folded: String = text
            .trim()
            .chars()
            .filter(|c| !matches!(c, '-' | '_' | ' '))
            .flat_map(char::to_lowercase)
            .collect();
        match folded.as_str() {
            "changerequestci" | "ci" | "prci" => Some(Self::ChangeRequestCi),
            "changerequeststate" | "changerequest" | "prstate" | "state" => {
                Some(Self::ChangeRequestState)
            }
            "at" | "time" | "timer" => Some(Self::At),
            "event" => Some(Self::Event),
            "manual" => Some(Self::Manual),
            _ => None,
        }
    }
}

/// Where a wait stands. A closed row is the durable record of why it ended,
/// with one line of evidence the wake carried (issue #845).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WaitStatus {
    Open,
    /// The declared expectation was met.
    Satisfied,
    /// A terminal failure contradicted the expectation (CI failed on the
    /// pinned head), distinct from satisfaction.
    Failed,
    TimedOut,
    Cancelled,
    Superseded,
}

impl WaitStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Satisfied => "satisfied",
            Self::Failed => "failed",
            Self::TimedOut => "timedOut",
            Self::Cancelled => "cancelled",
            Self::Superseded => "superseded",
        }
    }

    pub fn is_open(self) -> bool {
        matches!(self, Self::Open)
    }
}

/// The subject a wait is pinned to, as data: only the fields the kind reads
/// are set. It carries no provider-specific vocabulary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WaitSubject {
    /// Checkout the watcher reads the branch in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Branch of the change request (or checkout branch).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The URL of a specific change request, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Pinned head commit: green checks for another commit never satisfy it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_oid: Option<String>,
    /// For `At`: the instant that is due.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<DateTime<Utc>>,
    /// For `Event`: the intake source (`ci`, `deploy`, …).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// For `Event`: declarative filters, all of which must match.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<crate::automation::EventFilter>,
}

/// The move an engine-managed `publishRetry` wait gates (issue #911): what
/// the gate was trying to publish, and the transition it will take once the
/// rate-limit window has passed. Kept on the wait row so a restart re-arms the
/// retry and finishes the same move without asking the agent or the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishRetry {
    /// The declared step the gate is retrying (`publish-pr`).
    pub step: PublishStep,
    /// The trigger the gate move was taken on.
    pub on: TransitionOn,
    /// The stage the move lands on once the publication succeeds.
    pub to: String,
    /// The counted edge the move crosses, when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<String>,
    /// The history note the gate would have recorded on the move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Which automatic retry this wait is about to make (1-based).
    pub attempt: u32,
    /// The chat/context the original gate ran for, carried into the
    /// publication row when the engine retries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// One durable, agent-declared wait on a workflow run (issue #845).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowWait {
    /// The row's id (`wait-…`).
    pub id: String,
    /// The stage visit that declared it.
    pub stage: String,
    /// Which visit to that stage.
    pub visit: u32,
    pub kind: WaitKind,
    /// Why, in the agent's words, shown in `workflow_state` and the chat's
    /// `waitingOn` label.
    pub reason: String,
    /// What it watches, pinned at declaration.
    pub subject: WaitSubject,
    /// The named outcome that satisfies it (`ci-passed`, `ci-terminal`,
    /// `merged`, `closed`, `due`, `event`, `manual`, …).
    pub expect: String,
    /// The chat that declared it, for provenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    pub status: WaitStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub satisfied_at: Option<DateTime<Utc>>,
    /// One line: what the engine observed when it fired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    /// The newest observation while it is open (never forces a fresh call when
    /// the status tool reads it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed: Option<String>,
    /// Why a cancel closed it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled_reason: Option<String>,
    /// Why a head-change supersede closed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    /// The gate move a `publishRetry` wait will finish once the forge accepts
    /// the write (issue #911); `None` for every agent-declared wait.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_retry: Option<PublishRetry>,
}

impl WorkflowWait {
    /// Whether this wait watches the same kind over the same subject as
    /// `other`: the key that refuses a duplicate open wait.
    pub fn same_subject(&self, kind: WaitKind, subject: &WaitSubject) -> bool {
        self.kind == kind && &self.subject == subject
    }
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
        self.artifacts.iter().rev().find(|artifact| {
            artifact.stage.eq_ignore_ascii_case(stage)
                && artifact.name == name
                && artifact.visit == visit
        })
    }

    /// The deliverables recorded for one stage.
    pub fn artifacts_of<'a>(
        &'a self,
        stage: &'a str,
    ) -> impl Iterator<Item = &'a WorkflowArtifact> {
        self.artifacts
            .iter()
            .filter(move |artifact| artifact.stage == stage)
    }

    /// The verdict a move out of `stage` may still be made on: the newest
    /// verdict recorded for that stage, while no step has spent it.
    ///
    /// Newest, not oldest, because a later verdict supersedes an earlier one:
    /// an `escalate` is a wait rather than a move, and the person's answer to it
    /// has to be able to move the run. The superseded verdicts stay in
    /// `verdicts`, where they are still the record of what was judged.
    pub fn unspent_verdict(&self, stage: &str) -> Option<&WorkflowVerdict> {
        let spent = self.spent_verdicts();
        let newest = self
            .verdicts
            .iter()
            .rev()
            .find(|verdict| verdict.stage == stage)?;
        (!spent.contains(&newest.id.as_str())).then_some(newest)
    }

    /// The verdict a stage's `post-review` publishes (issue #338): the reviewer
    /// thread's certification when the stage has one, and otherwise the newest
    /// unspent verdict — the person's own, when the person is the one who
    /// judged.
    ///
    /// The two are different facts on a `confirm` stage (ADR 0058). The
    /// reviewer's `advance` on `merge-proposal` certifies the proposal; the
    /// person's later `advance` answers the merge gate, and says nothing about
    /// the stage. Preferring the reviewer's verdict is what keeps the decision
    /// note from being posted as though the reviewer thread wrote it. When the
    /// reviewer escalated, it allowed no move, so the person's answer is the
    /// judgment genuinely in force and is what the forge review records.
    pub fn published_verdict(&self, stage: &str) -> Option<&WorkflowVerdict> {
        let spent = self.spent_verdicts();
        let unspent = |verdict: &&WorkflowVerdict| {
            verdict.stage == stage && !spent.contains(&verdict.id.as_str())
        };
        self.verdicts
            .iter()
            .rev()
            .find(|verdict| {
                unspent(verdict) && !verdict.is_person() && verdict.verdict.allows_a_move()
            })
            .or_else(|| self.verdicts.iter().rev().find(unspent))
    }

    /// The person's own verdict for `stage`, while no move has spent it (issue
    /// #298): what a `confirm` workflow's last move waits for. Newest first, so
    /// a later `escalate` is the word that stands.
    pub fn unspent_person_verdict(&self, stage: &str) -> Option<&WorkflowVerdict> {
        let spent = self.spent_verdicts();
        self.verdicts.iter().rev().find(|verdict| {
            verdict.stage == stage && verdict.is_person() && !spent.contains(&verdict.id.as_str())
        })
    }

    /// The verdicts a step already consumed: a judgment is spent by the move it
    /// allowed, so the next visit needs a fresh one.
    fn spent_verdicts(&self) -> Vec<&str> {
        self.history
            .iter()
            .filter_map(|step| step.verdict.as_deref())
            .collect()
    }

    /// The forge write already made for this step at this stage visit, when the
    /// forge took it: what makes a publication exactly-once rather than once
    /// per attempt, so a retried move does not open a second pull request or
    /// post the same review again (issue #292).
    pub fn publication(
        &self,
        stage: &str,
        visit: u32,
        step: PublicationStep,
    ) -> Option<&WorkflowPublication> {
        self.publications.iter().rev().find(|row| {
            row.published
                && row.step == step
                && row.visit == visit
                && row.stage.eq_ignore_ascii_case(stage.trim())
        })
    }

    /// The verified merge receipt already recorded for this stage visit (issue
    /// #844), when one is on the record. A second receipt is refused by name.
    pub fn merge_receipt(&self, stage: &str, visit: u32) -> Option<&WorkflowPublication> {
        self.publication(stage, visit, PublicationStep::Merge)
    }

    /// The verdict a move spent entering `stage` at its current visit (issue
    /// #844): the approval a merge receipt stands on, and the reviewer's or
    /// person's word the gate consumed. `None` when no verdict was spent on the
    /// entry (an unjudged stage).
    pub fn verdict_that_entered(&self, stage: &str) -> Option<&WorkflowVerdict> {
        let step = self
            .history
            .iter()
            .rev()
            .find(|step| step.to.eq_ignore_ascii_case(stage.trim()))?;
        let id = step.verdict.as_deref()?;
        self.verdicts.iter().find(|verdict| verdict.id == id)
    }

    /// The approval verdict a merge receipt in the run's current stage stands
    /// on, checked against the template's merge mode (issue #844): `auto`
    /// requires the reviewer's `advance` (or approved outcome), `confirm`
    /// requires the person's own `advance`. A run that entered `merge` without
    /// one has no approval to record a receipt against.
    pub fn merge_approval_verdict(
        &self,
        template: &WorkflowTemplate,
    ) -> Result<&WorkflowVerdict, String> {
        let Some(verdict) = self.verdict_that_entered(&self.stage) else {
            return Err(format!(
                "stage `{}` has no approval verdict on the move that entered it: a merge                  receipt must stand on the verdict the gate consumed",
                self.stage
            ));
        };
        if verdict.verdict != Verdict::Advance {
            return Err(format!(
                "the verdict that entered stage `{}` is `{}` ({}): a merge receipt needs an                  approval, not a rejection or an escalation",
                self.stage,
                verdict.word(),
                verdict.id
            ));
        }
        match template.merge_mode_for(self.path.as_deref()) {
            MergeMode::Auto => {
                if verdict.is_person() {
                    return Err(format!(
                        "this `auto` workflow's merge approval is the reviewer's verdict, and                          the verdict that entered stage `{}` is the person's ({})",
                        self.stage, verdict.id
                    ));
                }
            }
            MergeMode::Confirm => {
                if !verdict.is_person() {
                    return Err(format!(
                        "this `confirm` workflow's merge approval is the person's own verdict,                          and the verdict that entered stage `{}` is an agent's ({}) — the                          reviewer's certification is not consent to merge",
                        self.stage, verdict.id
                    ));
                }
            }
        }
        Ok(verdict)
    }

    /// The pull request this run published, when it published one: the address
    /// a `post-review` writes the verdict to.
    pub fn published_pull_request(&self) -> Option<&WorkflowPublication> {
        self.publications
            .iter()
            .rev()
            .find(|row| {
                row.published
                    && row.step == PublicationStep::PullRequest
                    && row.url.is_some()
            })
    }

    /// The issue this run filed or adopted, when it published one (issue
    /// #362): the task's address in the person's forge, and what a
    /// `publish-pr` composes `Closes #n` from.
    pub fn published_issue(&self) -> Option<&WorkflowPublication> {
        self.publications
            .iter()
            .rev()
            .find(|row| {
                row.published && row.step == PublicationStep::Issue && row.url.is_some()
            })
    }

    /// The issue number this run published, when it did: the number the pull
    /// request's `Closes #n` names.
    pub fn published_issue_number(&self) -> Option<u64> {
        self.published_issue().and_then(|row| row.number)
    }

    /// The thread filling `role`, when the run has one.
    pub fn thread(&self, role: &str) -> Option<&WorkflowThread> {
        self.threads
            .iter()
            .find(|thread| thread.role.eq_ignore_ascii_case(role.trim()))
    }

    /// The thread `chat_id` is, when it is one of the run's: what makes a
    /// reviewer's session a reviewer rather than a claim.
    pub fn thread_of_chat(&self, chat_id: &str) -> Option<&WorkflowThread> {
        self.threads.iter().find(|thread| thread.chat_id == chat_id)
    }

    /// The fan-out the run is collecting children for right now: the open one
    /// of the stage and visit it is in. A fan-out of an earlier visit stays in
    /// `fanouts` as the record of what those children produced.
    pub fn live_fanout(&self) -> Option<&WorkflowFanOut> {
        let visit = self.visit_of(&self.stage);
        self.fanouts.iter().rev().find(|fanout| {
            fanout.open() && fanout.visit == visit && fanout.stage.eq_ignore_ascii_case(&self.stage)
        })
    }

    /// The waits on this run that are still open (issue #845).
    pub fn open_waits(&self) -> impl Iterator<Item = &WorkflowWait> {
        self.waits.iter().filter(|wait| wait.status.is_open())
    }

    /// The first open wait, for the singular `workflow_state.wait` view.
    pub fn open_wait(&self) -> Option<&WorkflowWait> {
        self.open_waits().next()
    }

    /// One wait row by its id or a unique id prefix.
    pub fn wait_by_id(&self, named: &str) -> Option<&WorkflowWait> {
        let named = named.trim();
        if let Some(wait) = self.waits.iter().find(|wait| wait.id == named) {
            return Some(wait);
        }
        let mut matches = self.waits.iter().filter(|wait| wait.id.starts_with(named));
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }

    /// The newest wait row, open or closed.
    pub fn last_wait(&self) -> Option<&WorkflowWait> {
        self.waits.last()
    }

    /// The exception the parent was woken about for `stage`, while it has not
    /// been answered: what keeps one refusal from being said twice (issue
    /// #301).
    pub fn attention_at(&self, stage: &str) -> Option<&WorkflowAttention> {
        self.attention
            .as_ref()
            .filter(|attention| attention.stage.eq_ignore_ascii_case(stage.trim()))
    }

    /// The fan-out `chat_id` is a child of, when it is one — what makes a child
    /// session a child (a marker read back from the ledger, not a claim).
    pub fn fanout_of_child(&self, chat_id: &str) -> Option<&WorkflowFanOut> {
        self.fanouts
            .iter()
            .rev()
            .find(|fanout| fanout.child_of_chat(chat_id).is_some())
    }

    /// The child `chat_id` is running, with the fan-out that built it.
    pub fn child_of_chat(&self, chat_id: &str) -> Option<(&WorkflowFanOut, &WorkflowChild)> {
        self.fanouts
            .iter()
            .rev()
            .find_map(|fanout| fanout.child_of_chat(chat_id).map(|child| (fanout, child)))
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
            cwd: None,
            workflow: "development".into(),
            path: None,
            destination: None,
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
            threads: Vec::new(),
            fanouts: Vec::new(),
            publications: Vec::new(),
            attention: None,
            waits: Vec::new(),
            template: None,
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
    fn a_wait_row_is_provider_agnostic_and_round_trips() {
        let now = Utc::now();
        let wait = WorkflowWait {
            id: "wait-1".into(),
            stage: "implement".into(),
            visit: 1,
            kind: WaitKind::ChangeRequestCi,
            reason: "waiting for CI".into(),
            subject: WaitSubject {
                cwd: Some("/repo".into()),
                branch: Some("feature/x".into()),
                url: None,
                head_oid: Some("a".repeat(40)),
                time: None,
                source: None,
                filters: Vec::new(),
            },
            expect: "ci-passed".into(),
            created_by: Some("chat-1".into()),
            created_at: now,
            expires_at: Some(now + chrono::Duration::hours(2)),
            status: WaitStatus::Open,
            satisfied_at: None,
            evidence: None,
            last_observed: None,
            cancelled_reason: None,
            superseded_by: None,
            publish_retry: None,
        };
        let value = serde_json::to_value(&wait).unwrap();
        let rendered = value.to_string().to_ascii_lowercase();
        assert!(!rendered.contains("github"), "no provider-specific vocabulary: {value}");
        assert_eq!(value["kind"], "changeRequestCi");
        assert_eq!(
            serde_json::from_value::<WorkflowWait>(value).unwrap(),
            wait
        );
        assert_eq!(WaitKind::parse("ci"), Some(WaitKind::ChangeRequestCi));
        assert_eq!(WaitKind::parse("Event"), Some(WaitKind::Event));
        assert_eq!(WaitStatus::Satisfied.as_str(), "satisfied");
        assert!(!WaitStatus::Failed.is_open());
    }

    #[test]
    fn a_task_the_caller_did_not_name_is_its_chat() {
        assert_eq!(WorkflowRun::task_of("c1"), "chat:c1");
    }

    #[test]
    fn a_template_that_says_nothing_finishes_on_the_reviewers_verdict() {
        // Issue #298: `auto` is the default, so a YAML without the field — and
        // a row written before it existed — takes the reviewer's word. A
        // template that wants the person to decide declares `confirm`.
        let template: WorkflowTemplate = serde_json::from_value(serde_json::json!({
            "id": "development",
            "entry": "implement",
            "terminal": "done",
            "stages": ["implement", "done"],
        }))
        .unwrap();
        assert_eq!(template.merge_mode, MergeMode::Auto);
        assert_eq!(template.view()["mergeMode"], "auto");
        let confirm: WorkflowTemplate = serde_json::from_value(serde_json::json!({
            "id": "cautious",
            "entry": "implement",
            "terminal": "done",
            "stages": ["implement", "done"],
            "mergeMode": "confirm",
        }))
        .unwrap();
        assert_eq!(confirm.merge_mode, MergeMode::Confirm);
        assert_eq!(confirm.view()["mergeMode"], "confirm");
    }

    /// A conclusion routed into the terminal stage publishes no pull request
    /// (issue #419, review round 1), while a judged stage's `post-review`
    /// still certifies what it judged. Merge execution is no longer a publish
    /// step at all (issue #844): the agent merges in the `merge` stage and
    /// records its receipt there.
    #[test]
    fn a_conclusion_publishes_no_pull_request_but_still_reviews() {
        let template: WorkflowTemplate = serde_json::from_value(serde_json::json!({
            "id": "development",
            "entry": "implement",
            "terminal": "done",
            "stages": ["implement", "merge-proposal", "fix", "done"],
        }))
        .unwrap();
        for step in [PublishStep::Issue, PublishStep::Review] {
            for (on, to) in [
                (TransitionOn::Deliverables, "fix"),
                (TransitionOn::Advance, "done"),
                (TransitionOn::LoopBack, "fix"),
                (TransitionOn::Outcome, "done"),
            ] {
                assert!(
                    template.publishes_on(step, on, to),
                    "{step:?} runs on {on:?} to {to}"
                );
            }
        }
        assert!(
            !template.publishes_on(PublishStep::PullRequest, TransitionOn::Outcome, "done"),
            "publish-pr publishes nothing on a conclusion"
        );
        assert!(
            template.publishes_on(PublishStep::PullRequest, TransitionOn::Advance, "done"),
            "publish-pr still runs on the ordinary last move"
        );
        assert!(
            template.publishes_on(PublishStep::PullRequest, TransitionOn::Outcome, "fix"),
            "publish-pr runs when an outcome lands on a working stage"
        );
        assert_eq!(PublishStep::named("merge-pr"), None);
        assert!(!PublishStep::all().iter().any(|step| step.as_str() == "merge-pr"));
    }

    /// Issue #419: a path is a name over stages the template declares, and the
    /// run's route filters what it may enter.
    #[test]
    fn a_path_names_a_route_and_filters_the_stages_a_run_may_occupy() {
        let template: WorkflowTemplate = serde_json::from_value(serde_json::json!({
            "id": "development",
            "entry": "implement",
            "terminal": "done",
            "stages": ["implement", "review", "fix", "measure", "done"],
            "paths": [
                { "name": "feature", "entry": "implement", "stages": ["implement", "review", "fix", "done"] },
                { "name": "perf", "entry": "measure", "stages": ["measure", "done"] },
            ],
            "transitions": [
                { "from": "implement", "on": "deliverables", "to": "review" },
                { "from": "measure", "on": "outcome", "outcome": "budget-met", "to": "done" },
            ],
        }))
        .unwrap();
        assert_eq!(template.path_names(), ["feature", "perf"]);
        assert_eq!(template.entry_of(Some("perf")), Some("measure"));
        assert_eq!(template.entry_of(None), Some("implement"));
        assert!(template.path_includes(Some("feature"), "review"));
        assert!(!template.path_includes(Some("feature"), "measure"));
        // A run that named no path walks every stage, as it always did.
        assert!(template.path_includes(None, "measure"));
        assert_eq!(
            template.next_stages_on(Some("feature"), "implement"),
            vec!["review"]
        );
        // Issue #1206: the path's stage set no longer hard-blocks a
        // destination; the working AI may choose any declared transition target.
        assert_eq!(
            template.next_stages_on(Some("perf"), "implement"),
            vec!["review"]
        );
        assert_eq!(
            template.next_stages_on(Some("perf"), "measure"),
            vec!["done"]
        );
    }

    #[test]
    fn only_a_verdict_no_agent_chat_wrote_is_the_persons() {
        let mut row = row();
        let now = row.created_at;
        row.verdicts.push(WorkflowVerdict {
            id: "verdict-reviewer".into(),
            stage: "merge-proposal".into(),
            verdict: Verdict::Advance,
            outcome: None,
            reason: "the proposal matches what was reviewed".into(),
            inputs: Vec::new(),
            scores: Vec::new(),
            judge: "reviewer".into(),
            thread: Some("review-chat".into()),
            subbot: Some("ada:reviewer".into()),
            at: now,
        });
        assert!(row.unspent_person_verdict("merge-proposal").is_none());
        row.verdicts.push(WorkflowVerdict {
            id: "verdict-person".into(),
            stage: "merge-proposal".into(),
            verdict: Verdict::Advance,
            outcome: None,
            reason: "I merged it".into(),
            inputs: Vec::new(),
            scores: Vec::new(),
            judge: "person".into(),
            thread: None,
            subbot: None,
            at: now,
        });
        assert_eq!(
            row.unspent_person_verdict("merge-proposal")
                .map(|verdict| verdict.id.as_str()),
            Some("verdict-person")
        );
        // Spent by the move it allowed, like any other verdict.
        row.history.push(WorkflowStep {
            from: Some("merge-proposal".into()),
            to: "done".into(),
            edge: Some("merge-done".into()),
            note: None,
            verdict: Some("verdict-person".into()),
            at: now,
        });
        assert!(row.unspent_person_verdict("merge-proposal").is_none());
    }

    #[test]
    fn the_published_verdict_is_the_reviewers_not_the_persons_confirm() {
        // Issue #338: the person's `advance` answers the merge gate, and is not
        // the judgment the stage's `post-review` publishes. The reviewer's
        // certification stays the verdict the publication names, even when the
        // person's later verdict is the newest row.
        let mut row = row();
        let now = row.created_at;
        row.stage = "merge-proposal".into();
        row.verdicts.push(WorkflowVerdict {
            id: "verdict-reviewer".into(),
            stage: "merge-proposal".into(),
            verdict: Verdict::Advance,
            outcome: None,
            reason: "the proposal matches what was reviewed".into(),
            inputs: Vec::new(),
            scores: Vec::new(),
            judge: "reviewer".into(),
            thread: Some("review-chat".into()),
            subbot: Some("ada:reviewer".into()),
            at: now,
        });
        assert_eq!(
            row.published_verdict("merge-proposal")
                .map(|verdict| verdict.id.as_str()),
            Some("verdict-reviewer")
        );
        row.verdicts.push(WorkflowVerdict {
            id: "verdict-person".into(),
            stage: "merge-proposal".into(),
            verdict: Verdict::Advance,
            outcome: None,
            reason: "I merged it".into(),
            inputs: Vec::new(),
            scores: Vec::new(),
            judge: "person".into(),
            thread: None,
            subbot: None,
            at: now,
        });
        assert_eq!(
            row.unspent_verdict("merge-proposal")
                .map(|verdict| verdict.id.as_str()),
            Some("verdict-person"),
            "the newest verdict is the one a move consumes"
        );
        assert_eq!(
            row.published_verdict("merge-proposal")
                .map(|verdict| verdict.id.as_str()),
            Some("verdict-reviewer"),
            "but the publication names the reviewer's certification"
        );
        // With no reviewer verdict — a stage the person judged themselves — the
        // person's own verdict is what the forge review records.
        let mut alone = row.clone();
        alone
            .verdicts
            .retain(|verdict| verdict.id != "verdict-reviewer");
        assert_eq!(
            alone
                .published_verdict("merge-proposal")
                .map(|verdict| verdict.id.as_str()),
            Some("verdict-person")
        );
    }

    #[test]
    fn a_verdict_is_spent_by_the_move_it_allowed() {
        let mut row = row();
        let now = row.created_at;
        row.verdicts.push(WorkflowVerdict {
            id: "verdict-1".into(),
            stage: "review".into(),
            verdict: Verdict::Advance,
            outcome: None,
            reason: "every criterion checked".into(),
            inputs: vec!["implementation-report".into()],
            scores: Vec::new(),
            judge: "reviewer".into(),
            thread: Some("review-chat".into()),
            subbot: Some("ada:reviewer".into()),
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
            outcome: None,
            reason: "the person has to decide this one".into(),
            inputs: Vec::new(),
            scores: Vec::new(),
            judge: "reviewer".into(),
            thread: Some("review-chat".into()),
            subbot: None,
            at: now,
        });
        assert_eq!(
            row.unspent_verdict("review")
                .map(|verdict| verdict.id.as_str()),
            Some("verdict-1")
        );
        // The person answers the escalation: their verdict is the one a move
        // reads, and the escalation stays in the ledger as its own record.
        row.verdicts.push(WorkflowVerdict {
            id: "verdict-2".into(),
            stage: "review".into(),
            verdict: Verdict::Advance,
            outcome: None,
            reason: "I read the report and accept it".into(),
            inputs: vec!["implementation-report".into()],
            scores: Vec::new(),
            judge: "person".into(),
            thread: None,
            subbot: None,
            at: now,
        });
        assert_eq!(
            row.unspent_verdict("review")
                .map(|verdict| verdict.id.as_str()),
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
        assert!(
            row.owed_artifact("implement", "implementation-report")
                .is_some()
        );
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
        assert!(
            row.owed_artifact("implement", "implementation-report")
                .is_none(),
            "the second round hands its own over"
        );
        assert!(
            row.artifact("implement", "implementation-report").is_some(),
            "what the first round handed over is still readable"
        );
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

    fn child(slot: u32, label: &str, outcome: Option<ChildOutcome>) -> WorkflowChild {
        WorkflowChild {
            id: format!("child-{slot}"),
            slot,
            label: label.into(),
            chat_id: format!("chat-{label}"),
            read_only: true,
            cwd: None,
            brief: "check it".into(),
            started_at: Utc::now(),
            sent_at: None,
            outcome: outcome.map(|outcome| WorkflowChildOutcomeRow {
                outcome,
                reason: "what it found".into(),
                status: None,
                findings: Vec::new(),
                file: None,
                bytes: 0,
                by: format!("chat-{label}"),
                at: Utc::now(),
            }),
        }
    }

    fn fanout(join: JoinRule, quorum: u32, children: Vec<WorkflowChild>) -> WorkflowFanOut {
        WorkflowFanOut {
            id: "fanout-1".into(),
            stage: "review".into(),
            visit: 1,
            join,
            quorum,
            children,
            joined_at: None,
            abandoned: None,
            started_at: Utc::now(),
        }
    }

    #[test]
    fn a_fanout_knows_which_children_the_join_is_waiting_for() {
        let collected = fanout(
            JoinRule::All,
            0,
            vec![
                child(1, "verifier-a", Some(ChildOutcome::Succeeded)),
                child(2, "verifier-b", None),
                child(3, "verifier-c", Some(ChildOutcome::Failed)),
            ],
        );
        assert_eq!(collected.succeeded(), 1);
        assert_eq!(collected.running().len(), 1, "verifier-b is still out");
        assert_eq!(
            collected.failed().len(),
            1,
            "verifier-c failed, and says so"
        );
        assert!(!collected.satisfied(), "all needs the one still running");
        assert!(collected.open());
        assert_eq!(
            collected
                .child_of_chat("chat-verifier-b")
                .map(|child| child.slot),
            Some(2)
        );
        // `any` and `quorum` can be satisfied while a child still runs: the
        // join then cancels it, and that cancellation is recorded.
        assert!(fanout(JoinRule::Any, 0, collected.children.clone()).satisfied());
        assert!(fanout(JoinRule::Quorum, 1, collected.children.clone()).satisfied());
        assert!(!fanout(JoinRule::Quorum, 2, collected.children.clone()).satisfied());
        // A rule nothing satisfies yet names what is missing rather than
        // silently hanging: the refusal reads the same rows.
        assert!(!fanout(JoinRule::All, 0, vec![child(2, "verifier-b", None)]).satisfied());
        assert!(JoinRule::parse("Quorum") == Some(JoinRule::Quorum));
        assert_eq!(ChildOutcome::parse("failed"), Some(ChildOutcome::Failed));
        assert_eq!(ChildOutcome::Cancelled.as_str(), "cancelled");
        assert!(!ChildOutcome::Cancelled.succeeded());
    }

    #[test]
    fn a_child_is_found_by_its_chat_and_the_live_fanout_is_the_current_visit() {
        let mut row = row();
        row.stage = "review".into();
        row.history.push(WorkflowStep {
            from: Some("implement".into()),
            to: "review".into(),
            edge: Some("implement-review".into()),
            note: None,
            verdict: None,
            at: row.created_at,
        });
        let mut first = fanout(
            JoinRule::All,
            0,
            vec![
                child(1, "verifier-a", Some(ChildOutcome::Succeeded)),
                child(2, "verifier-b", Some(ChildOutcome::Succeeded)),
            ],
        );
        first.joined_at = Some(row.created_at);
        row.fanouts.push(first);
        assert!(row.live_fanout().is_none(), "a joined fan-out is history");
        let mut second = fanout(JoinRule::Any, 0, vec![child(3, "fixer", None)]);
        second.id = "fanout-2".into();
        row.fanouts.push(second);
        let live = row.live_fanout().expect("the open one of this visit");
        assert_eq!(live.id, "fanout-2");
        assert_eq!(
            row.child_of_chat("chat-verifier-a")
                .map(|(fanout, child)| (fanout.id.clone(), child.label.clone())),
            Some(("fanout-1".to_string(), "verifier-a".to_string())),
            "a joined fan-out's children stay readable as identities"
        );
        assert_eq!(row.child_of_chat("chat-nobody"), None);
    }

    #[test]
    fn a_verdict_without_scores_and_an_outcome_without_findings_still_read() {
        // Rows written before issue #144 carry neither field: they are valid
        // rows, not a migration.
        let verdict: WorkflowVerdict = serde_json::from_value(serde_json::json!({
            "id": "verdict-1",
            "stage": "review",
            "verdict": "advance",
            "reason": "every criterion checked",
            "inputs": ["implementation-report"],
            "judge": "judge-chat",
            "at": "2026-01-01T00:00:00Z",
        }))
        .expect("an old verdict reads");
        assert!(verdict.scores.is_empty());
        let outcome: WorkflowChildOutcomeRow = serde_json::from_value(serde_json::json!({
            "outcome": "succeeded",
            "reason": "checked the diff",
            "bytes": 0,
            "by": "chat-verifier-a",
            "at": "2026-01-01T00:00:00Z",
        }))
        .expect("an old outcome reads");
        assert_eq!(outcome.status, None);
        assert!(outcome.findings.is_empty());
    }

    #[test]
    fn scored_criteria_and_findings_round_trip_as_camel_case() {
        let verdict = WorkflowVerdict {
            id: "verdict-1".into(),
            stage: "review".into(),
            verdict: Verdict::LoopBack,
            outcome: None,
            reason: "one criterion fails".into(),
            inputs: vec!["implementation-report".into()],
            scores: vec![
                WorkflowScore {
                    criterion: "tests pass".into(),
                    pass: Some(true),
                    score: None,
                    note: "green".into(),
                },
                WorkflowScore {
                    criterion: "the issue's list is covered".into(),
                    pass: None,
                    score: Some(40),
                    note: "1 of 4".into(),
                },
            ],
            judge: "reviewer".into(),
            thread: Some("review-chat".into()),
            subbot: None,
            at: Utc::now(),
        };
        let value = serde_json::to_value(&verdict).unwrap();
        assert_eq!(value["scores"][0]["criterion"], "tests pass");
        assert_eq!(value["scores"][0]["pass"], true);
        assert_eq!(
            value["scores"][0].get("score"),
            None,
            "an absent grade is not a null"
        );
        assert_eq!(value["scores"][1]["score"], 40);
        let back: WorkflowVerdict = serde_json::from_value(value).unwrap();
        assert_eq!(back, verdict);

        let outcome = WorkflowChildOutcomeRow {
            outcome: ChildOutcome::Succeeded,
            reason: "read the diff".into(),
            status: Some(ChildStatus::Issues),
            findings: vec!["the guard has no test".into()],
            file: None,
            bytes: 0,
            by: "chat-verifier-a".into(),
            at: Utc::now(),
        };
        let value = serde_json::to_value(&outcome).unwrap();
        assert_eq!(value["status"], "issues");
        assert_eq!(
            value["findings"],
            serde_json::json!(["the guard has no test"])
        );
        let back: WorkflowChildOutcomeRow = serde_json::from_value(value).unwrap();
        assert_eq!(back, outcome);
        assert_eq!(ChildStatus::parse("PASS"), Some(ChildStatus::Pass));
        assert_eq!(ChildStatus::parse("blocked"), Some(ChildStatus::Blocked));
        assert_eq!(ChildStatus::parse("maybe"), None);
    }

    #[test]
    fn finishing_transitions_are_path_aware() {
        let template: WorkflowTemplate = serde_json::from_value(serde_json::json!({
            "id": "routes",
            "entry": "implement",
            "terminal": "done",
            "stages": ["implement", "review", "fix", "merge-proposal", "done"],
            "paths": [
                {
                    "name": "feature",
                    "entry": "implement",
                    "stages": ["implement", "review", "fix", "merge-proposal", "done"]
                },
                {
                    "name": "tiny",
                    "entry": "implement",
                    "stages": ["implement", "review", "fix", "done"]
                },
            ],
            "transitions": [
                { "from": "review", "on": "advance", "to": "merge-proposal" },
                { "from": "review", "on": "advance", "to": "done", "path": "tiny" },
                { "from": "review", "on": "loopBack", "to": "fix" },
            ],
        }))
        .unwrap();
        // The `tiny` edge reaches the terminal stage, but it is not a candidate
        // on `feature`: `review` is not a finishing stage there.
        assert!(
            template
                .finishing_transitions("review", Some("feature"))
                .is_empty()
        );
        assert!(template.finishing_transitions("review", None).is_empty());
        assert_eq!(template.finishing_mode("review", Some("feature")), None);
        assert_eq!(
            template.finishing_mode("review", Some("tiny")),
            Some(MergeMode::Auto)
        );
        let tiny = template.finishing_transitions("review", Some("tiny"));
        assert_eq!(
            tiny.iter().map(|step| step.to.as_str()).collect::<Vec<_>>(),
            ["done"]
        );

        // A path modifier for one path wins over an unqualified finishing edge:
        // on `tiny`, `review` advances to `fix`, so it no longer finishes there.
        let overridden: WorkflowTemplate = serde_json::from_value(serde_json::json!({
            "id": "override",
            "entry": "implement",
            "terminal": "done",
            "stages": ["implement", "review", "fix", "done"],
            "paths": [
                { "name": "feature", "entry": "implement", "stages": ["implement", "review", "done"] },
                { "name": "tiny", "entry": "implement", "stages": ["implement", "review", "fix", "done"] },
            ],
            "transitions": [
                { "from": "review", "on": "advance", "to": "done" },
                { "from": "review", "on": "advance", "to": "fix", "path": "tiny" },
            ],
        }))
        .unwrap();
        assert_eq!(
            overridden.finishing_mode("review", Some("feature")),
            Some(MergeMode::Auto)
        );
        assert_eq!(
            overridden.finishing_mode("review", Some("tiny")),
            None,
            "the path's own edge overrides the unqualified finish"
        );
    }

    #[test]
    fn next_stages_on_follows_path_modifiers_and_keeps_finishing_mode_path_aware() {
        let template: WorkflowTemplate = serde_json::from_value(serde_json::json!({
            "id": "routes",
            "entry": "implement",
            "terminal": "done",
            "mergeMode": "auto",
            "stages": [
                "implement", "parity", "visual-review", "review", "fix", "done",
                "prototype", "prototype-review"
            ],
            "paths": [
                {
                    "name": "feature",
                    "entry": "implement",
                    "stages": ["implement", "review", "fix", "done"]
                },
                {
                    "name": "tiny",
                    "entry": "implement",
                    "stages": ["implement", "review", "done"]
                },
                {
                    "name": "visual-parity",
                    "entry": "implement",
                    "stages": [
                        "implement", "parity", "visual-review", "review", "fix", "done"
                    ],
                    "mergeMode": "confirm"
                },
                {
                    "name": "prototype",
                    "entry": "prototype",
                    "stages": ["prototype", "prototype-review", "done"]
                }
            ],
            "transitions": [
                { "from": "implement", "on": "deliverables", "to": "review" },
                { "from": "implement", "on": "deliverables", "to": "parity", "path": "visual-parity" },
                { "from": "parity", "on": "deliverables", "to": "visual-review" },
                { "from": "visual-review", "on": "advance", "to": "review" },
                { "from": "visual-review", "on": "loopBack", "to": "fix" },
                { "from": "fix", "on": "deliverables", "to": "review" },
                { "from": "fix", "on": "deliverables", "to": "parity", "path": "visual-parity" },
                { "from": "review", "on": "advance", "to": "fix" },
                { "from": "review", "on": "advance", "to": "done", "path": "tiny" },
                { "from": "review", "on": "advance", "to": "done", "path": "visual-parity" },
                { "from": "prototype", "on": "deliverables", "to": "prototype-review" },
                { "from": "prototype-review", "on": "advance", "to": "done" },
                { "from": "prototype-review", "on": "loopBack", "to": "prototype" }
            ],
        }))
        .unwrap();
        // On `visual-parity`, both `review` and `parity` are in the path's stage
        // set, but the path-qualified exit replaces the unqualified one in
        // `next_stages` just as it does for `advance`.
        assert_eq!(
            template.next_stages_on(Some("visual-parity"), "implement"),
            ["parity"]
        );
        assert_eq!(
            template.next_stages_on(Some("visual-parity"), "fix"),
            ["parity"]
        );
        assert_eq!(
            template.next_stages_on(Some("feature"), "implement"),
            ["review"]
        );
        // `tiny`'s `review -> done` edge is not offered on `feature` even though
        // `done` is in `feature`'s stage set.
        assert_eq!(
            template.next_stages_on(Some("feature"), "review"),
            ["fix"],
            "another path's modifier is not a next stage on this path"
        );
        assert_eq!(template.next_stages_on(Some("tiny"), "review"), ["done"]);
        assert_eq!(
            template.next_stages_on(Some("prototype"), "prototype-review"),
            ["done", "prototype"]
        );
        // Finishing follows the same path-aware resolution: the visual path
        // inherits its `confirm` override, while `feature`'s review does not
        // finish there.
        assert_eq!(
            template.finishing_mode("review", Some("visual-parity")),
            Some(MergeMode::Confirm)
        );
        assert_eq!(template.finishing_mode("review", Some("feature")), None);
        assert_eq!(
            template.finishing_mode("prototype-review", Some("prototype")),
            Some(MergeMode::Auto)
        );
    }

    #[test]
    fn a_path_can_override_the_templates_merge_mode() {
        let template: WorkflowTemplate = serde_json::from_value(serde_json::json!({
            "id": "routes",
            "entry": "implement",
            "terminal": "done",
            "stages": ["implement", "review", "fix", "done"],
            "mergeMode": "auto",
            "paths": [
                {
                    "name": "feature",
                    "entry": "implement",
                    "stages": ["implement", "review", "done"]
                },
                {
                    "name": "fast",
                    "entry": "implement",
                    "stages": ["implement", "review", "done"],
                    "mergeMode": "auto"
                },
                {
                    "name": "cautious",
                    "entry": "implement",
                    "stages": ["implement", "review", "done"],
                    "mergeMode": "confirm"
                }
            ],
            "transitions": [
                { "from": "review", "on": "advance", "to": "done" }
            ],
        }))
        .unwrap();
        assert_eq!(template.merge_mode, MergeMode::Auto);
        assert_eq!(template.path("feature").unwrap().merge_mode, None);
        assert_eq!(
            template.path("cautious").unwrap().merge_mode,
            Some(MergeMode::Confirm)
        );
        assert_eq!(template.merge_mode_for(None), MergeMode::Auto);
        assert_eq!(template.merge_mode_for(Some("feature")), MergeMode::Auto);
        assert_eq!(
            template.merge_mode_for(Some("cautious")),
            MergeMode::Confirm
        );
        assert_eq!(
            template.finishing_mode("review", Some("feature")),
            Some(MergeMode::Auto)
        );
        assert_eq!(
            template.finishing_mode("review", Some("cautious")),
            Some(MergeMode::Confirm)
        );
        let view = template.view();
        assert_eq!(view["paths"][1]["mergeMode"], "auto");
        assert_eq!(view["paths"][2]["mergeMode"], "confirm");
        assert!(
            view["paths"][0].get("mergeMode").is_none(),
            "an unset path inherits the template's mode: {view}"
        );
        // A path's override also wins when the template itself says confirm.
        let confirm_path: WorkflowTemplate = serde_json::from_value(serde_json::json!({
            "id": "cautious",
            "entry": "implement",
            "terminal": "done",
            "stages": ["implement", "review", "done"],
            "mergeMode": "confirm",
            "paths": [
                {
                    "name": "quick",
                    "entry": "implement",
                    "stages": ["implement", "review", "done"],
                    "mergeMode": "auto"
                }
            ],
            "transitions": [
                { "from": "review", "on": "advance", "to": "done" }
            ],
        }))
        .unwrap();
        assert_eq!(
            confirm_path.finishing_mode("review", Some("quick")),
            Some(MergeMode::Auto)
        );
        assert_eq!(
            confirm_path.path("quick").unwrap().merge_mode,
            Some(MergeMode::Auto)
        );
    }

    #[test]
    fn transition_targets_resolve_with_the_runs_path() {
        let template: WorkflowTemplate = serde_json::from_value(serde_json::json!({
            "id": "routes",
            "entry": "implement",
            "terminal": "done",
            "stages": ["implement", "review", "fix", "done"],
            "paths": [
                {
                    "name": "feature",
                    "entry": "implement",
                    "stages": ["implement", "review", "fix", "done"]
                },
                {
                    "name": "tiny",
                    "entry": "implement",
                    "stages": ["implement", "review", "fix", "done"]
                }
            ],
            "transitions": [
                { "from": "review", "on": "advance", "to": "done" },
                { "from": "review", "on": "advance", "to": "fix", "path": "tiny" },
                { "from": "review", "on": "loopBack", "to": "fix" }
            ],
        }))
        .unwrap();
        assert_eq!(
            template.transition_targets_on("review", Some("feature")),
            ["done", "fix"]
        );
        assert_eq!(
            template.transition_targets_on("review", Some("tiny")),
            ["fix"],
            "the tiny modifier replaces the unqualified advance target"
        );
        assert_eq!(
            template.transition_targets_on("review", None),
            ["done", "fix"]
        );
        assert!(
            template
                .transition_targets_on("done", Some("feature"))
                .is_empty()
        );
    }

    #[test]
    fn path_modifiers_prefer_the_exact_path_and_fall_back_to_unqualified() {
        let template: WorkflowTemplate = serde_json::from_value(serde_json::json!({
            "id": "routes",
            "entry": "implement",
            "terminal": "done",
            "stages": ["implement", "review", "fix", "done"],
            "paths": [
                { "name": "feature", "entry": "implement", "stages": ["implement", "review", "fix", "done"] },
                { "name": "tiny", "entry": "implement", "stages": ["implement", "review", "done"] },
            ],
            "transitions": [
                { "from": "implement", "on": "deliverables", "to": "review" },
                { "from": "review", "on": "advance", "to": "fix" },
                { "from": "review", "on": "advance", "to": "done", "path": "tiny" },
                { "from": "review", "on": "outcome", "outcome": "fixed", "to": "fix" },
                { "from": "review", "on": "outcome", "outcome": "fixed", "to": "done", "path": "tiny" },
            ],
        }))
        .unwrap();
        // A `tiny` run gets the edge modified for `tiny`; a `feature` run has no
        // modified edge so it falls back to the unmodified route.
        assert_eq!(
            template
                .transition_on_path("review", TransitionOn::Advance, Some("tiny"))
                .map(|step| step.to.as_str()),
            Some("done")
        );
        assert_eq!(
            template
                .transition_on_path("review", TransitionOn::Advance, Some("feature"))
                .map(|step| step.to.as_str()),
            Some("fix")
        );
        assert_eq!(
            template
                .transition_on_path("review", TransitionOn::Advance, None)
                .map(|step| step.to.as_str()),
            Some("fix")
        );
        assert_eq!(
            template
                .outcome_transition_on_path("review", "fixed", Some("TINY"))
                .map(|step| step.to.as_str()),
            Some("done")
        );
        assert_eq!(
            template
                .outcome_transition_on_path("review", "fixed", Some("feature"))
                .map(|step| step.to.as_str()),
            Some("fix")
        );
        // An edge modified for another path is never a fallback for a path
        // that has no matching edge.
        let only_tiny: WorkflowTemplate = serde_json::from_value(serde_json::json!({
            "id": "only-tiny",
            "entry": "implement",
            "terminal": "done",
            "stages": ["implement", "review", "done"],
            "paths": [
                { "name": "feature", "entry": "implement", "stages": ["implement", "review", "done"] },
                { "name": "tiny", "entry": "implement", "stages": ["implement", "review", "done"] },
            ],
            "transitions": [
                { "from": "review", "on": "advance", "to": "done", "path": "tiny" },
            ],
        }))
        .unwrap();
        assert!(
            only_tiny
                .transition_candidates("review", TransitionOn::Advance, Some("feature"), None)
                .is_empty()
        );
    }

    #[test]
    fn when_conditions_parse_and_evaluate_from_ledger_facts() {
        let template: WorkflowTemplate = serde_json::from_value(serde_json::json!({
            "id": "conditional",
            "entry": "implement",
            "terminal": "done",
            "stages": ["implement", "review", "done"],
            "loops": [{ "edge": "review-fix", "limit": 3 }],
            "contracts": [
                { "stage": "implement", "produces": ["implementation-report"] },
                { "stage": "review", "produces": ["review-report"], "judged": true },
            ],
            "transitions": [
                { "from": "implement", "on": "deliverables", "to": "review" },
                {
                    "from": "review",
                    "on": "advance",
                    "to": "done",
                    "when": "path == tiny and loops.review-fix >= 2 and artifact:review-report",
                },
                {
                    "from": "review",
                    "on": "loopBack",
                    "to": "review",
                    "when": { "loops": { "review-fix": { "less_than": 3 } } },
                },
            ],
        }))
        .unwrap();
        let mut run = row();
        run.path = Some("tiny".into());
        run.stage = "review".into();
        run.loops.insert("review-fix".into(), 2);
        run.artifacts.push(WorkflowArtifact {
            name: "review-report".into(),
            stage: "review".into(),
            visit: 1,
            summary: String::new(),
            file: "review-v1-review-report.md".into(),
            bytes: 1,
            author: "reviewer".into(),
            at: run.created_at,
        });
        let advance = template
            .transitions
            .iter()
            .find(|step| step.on == TransitionOn::Advance)
            .unwrap();
        assert_eq!(
            advance.when.as_ref().unwrap().evaluate(&run, &template),
            Ok(true)
        );
        let loop_back = template
            .transitions
            .iter()
            .find(|step| step.on == TransitionOn::LoopBack)
            .unwrap();
        assert_eq!(
            loop_back.when.as_ref().unwrap().evaluate(&run, &template),
            Ok(true)
        );
        // Each clause is evaluated against the ledger, not the template's prose.
        run.path = Some("feature".into());
        assert_eq!(
            advance.when.as_ref().unwrap().evaluate(&run, &template),
            Ok(false)
        );
        run.path = Some("tiny".into());
        run.artifacts.clear();
        assert_eq!(
            advance.when.as_ref().unwrap().evaluate(&run, &template),
            Ok(false)
        );
        // Conditions round-trip through the frozen run's JSON.
        let value = serde_json::to_value(advance.when.as_ref().unwrap()).unwrap();
        let back: WorkflowWhen = serde_json::from_value(value).unwrap();
        assert_eq!(&back, advance.when.as_ref().unwrap());
        // The string and mapping forms name the same small vocabulary.
        let parsed: WorkflowWhen =
            serde_json::from_value(serde_json::json!("path == tiny and visit >= 1")).unwrap();
        assert_eq!(
            parsed,
            WorkflowWhen::All(vec![
                WorkflowWhen::PathEquals("tiny".into()),
                WorkflowWhen::Visit {
                    comparison: WhenComparison::Ge,
                    count: 1
                },
            ])
        );
        let parsed: WorkflowWhen = serde_json::from_value(serde_json::json!({
            "path": "tiny",
            "artifact": { "stage": "review", "name": "review-report" },
            "fanout": { "joined": true, "succeeded_at_least": 2 },
        }))
        .unwrap();
        assert!(matches!(parsed, WorkflowWhen::All(_)));
        // An unknown condition is a parse error, not a silent false.
        assert!(serde_json::from_value::<WorkflowWhen>(serde_json::json!("mystery == 1")).is_err());
    }

    #[test]
    fn a_loop_on_exhaust_reads_a_name_or_an_edge_mapping() {
        let mut run = row();
        run.loops.insert("review-fix".into(), 3);
        let string_form: WorkflowLoop = serde_json::from_value(serde_json::json!({
            "edge": "review-fix",
            "limit": 3,
            "on_exhaust": "review-merge",
        }))
        .unwrap();
        let map_form: WorkflowLoop = serde_json::from_value(serde_json::json!({
            "edge": "review-fix",
            "limit": 3,
            "onExhaust": { "edge": "review-merge" },
        }))
        .unwrap();
        assert_eq!(string_form, map_form);
        assert_eq!(
            string_form
                .on_exhaust
                .as_ref()
                .map(|exhaust| exhaust.edge.as_str()),
            Some("review-merge")
        );
        assert_eq!(run.loop_count("review-fix"), 3);
    }
}
