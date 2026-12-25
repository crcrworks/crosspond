//! The Browser Decision Model's thin inner loop (`browser { action: "goal" }`).
//!
//! A page is worked by a Decision Model through the same bounded snapshot and
//! ref-based verbs a person's bot uses manually: `click`, `scroll` and `wait`
//! only. Every act still goes through the host's `zeron_browser` door, so the
//! existing guards — a person's field, a taken-over tab, stale refs, and no
//! arbitrary JavaScript — stay in front of everything this loop can ask for.
//!
//! The loop is deliberately small and opaque about failure: whenever the next
//! step needs text (`fill`), the model's raw probability is low, the page is a
//! sensitive/login/CAPTCHA/blocked page, nothing changed, a call errored or
//! timed out, or the step cap was reached, it stops and returns the latest
//! snapshot and the step trace for the main model to continue from.

use std::collections::HashSet;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Map, Value, json};
use zeron_proto::browser::{
    BrowserCall, BrowserReply, MAX_GOAL_STEPS, Node, Snapshot, TabInfo,
};

/// Below this probability the Decision Model's choice is too unsure to act on.
pub const CHOICE_CONFIDENCE_MIN: f64 = 0.55;
/// At or above this probability the `goal_done` noul says the goal is complete.
pub const DONE_PROBABILITY_MIN: f64 = 0.8;
/// At or below this probability the `goal_done` noul says the goal is not done.
/// Between the two bounds the answer is uncertain and the loop escalates.
pub const DONE_PROBABILITY_MAX_FOR_CONTINUE: f64 = 0.2;
/// One Decision Model step's short caller-side deadline. The underlying HTTP
/// client is fixed at 120 s, so this is what keeps a hung provider from holding
/// a browser turn for two minutes.
pub const DECISION_DEADLINE: Duration = Duration::from_secs(8);
/// How many attempts the wrapper makes inside that deadline (transient errors
/// and timeouts retry; auth/request errors escalate at once).
pub const DECISION_ATTEMPTS: u32 = 2;
/// Gemini's `choice` limit is 255 options; the loop also offers four controls.
pub const MAX_CHOICE_OPTIONS: usize = 255;
/// Gemini's question-key shape (`[A-Za-z0-9_-]{1,64}`).
pub const MAX_KEY_LEN: usize = 64;
/// How long a click in the loop may wait for its asynchronous navigation/page
/// settle before the loop re-reads the page for the stall check.
const CLICK_SETTLE_MS: u64 = 750;

const CHOICE_SCROLL_DOWN: &str = "scroll_down";
const CHOICE_SCROLL_UP: &str = "scroll_up";
const CHOICE_WAIT: &str = "wait";
const CHOICE_ESCALATE: &str = "escalate";
const CONTROL_CHOICES: [&str; 4] = [
    CHOICE_SCROLL_DOWN,
    CHOICE_SCROLL_UP,
    CHOICE_WAIT,
    CHOICE_ESCALATE,
];
const MAX_CANDIDATES: usize = MAX_CHOICE_OPTIONS - CONTROL_CHOICES.len();
const INTERACTIVE_ROLES: &[&str] = &[
    "link",
    "button",
    "textbox",
    "searchbox",
    "combobox",
    "checkbox",
    "radio",
    "switch",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "tab",
    "option",
    "spinbutton",
    "slider",
    "listbox",
    "treeitem",
];

/// How a Decision Model call failed, classified from the harness's string error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionErrorClass {
    Timeout,
    RateLimit,
    Network,
    Server,
    Auth,
    MissingKey,
    InvalidRequest,
    Other,
}

impl DecisionErrorClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::RateLimit => "rate_limit",
            Self::Network => "network",
            Self::Server => "server",
            Self::Auth => "auth",
            Self::MissingKey => "missing_key",
            Self::InvalidRequest => "invalid_request",
            Self::Other => "other",
        }
    }

    /// Whether a second attempt inside the same short deadline is reasonable.
    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::Timeout | Self::RateLimit | Self::Network | Self::Server
        )
    }
}

/// One failed Decision Model call (after the wrapper's retries).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionFailure {
    pub class: DecisionErrorClass,
    pub message: String,
    pub attempts: u32,
}

impl DecisionFailure {
    #[cfg(test)]
    pub fn timeout() -> Self {
        Self {
            class: DecisionErrorClass::Timeout,
            message: "the Decision Model did not answer in time".into(),
            attempts: 1,
        }
    }
}

/// Classify the string-only errors a decision provider returns. Pure, so the
/// retry/fallback policy is testable without a network or a sleeping server.
pub fn classify_decision_error(message: &str) -> DecisionErrorClass {
    let lower = message.to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    if has(&["timed out", "timeout", "deadline exceeded", "did not answer"]) {
        return DecisionErrorClass::Timeout;
    }
    if has(&["no api key", "has no api key", "missing api key"]) {
        return DecisionErrorClass::MissingKey;
    }
    if has(&[
        "401",
        "403",
        "invalid api key",
        "api_key_invalid",
        "unauthorized",
        "permission_denied",
        "authentication",
        "invalid key",
    ]) {
        return DecisionErrorClass::Auth;
    }
    if has(&["429", "rate limit", "too many requests", "quota"]) {
        return DecisionErrorClass::RateLimit;
    }
    if has(&[
        "500",
        "502",
        "503",
        "504",
        "bad gateway",
        "service unavailable",
        "overloaded",
        "529",
        "temporarily unavailable",
        "internal server error",
    ]) {
        return DecisionErrorClass::Server;
    }
    if has(&[
        "could not be reached",
        "connection",
        "connect ",
        "network",
        "dns",
        "unreachable",
        "reset by peer",
        "broken pipe",
        "timed",
    ]) {
        return DecisionErrorClass::Network;
    }
    if has(&[
        "is not a decision model",
        "returned invalid json",
        "returned no `answers`",
        "400",
        "422",
        "bad request",
        "invalid",
        "unprocessable",
    ]) {
        return DecisionErrorClass::InvalidRequest;
    }
    DecisionErrorClass::Other
}

/// Drive one Decision Model call through a short deadline and one retry on a
/// retryable class. `deadline` is split across `attempts`, so a call never
/// runs past it even when the provider's client would wait 120 s.
pub async fn decide_with_retry<F, Fut, E>(
    mut call: F,
    deadline: Duration,
    attempts: u32,
) -> Result<Value, DecisionFailure>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Value, E>>,
    E: std::fmt::Display,
{
    let attempts = attempts.max(1);
    let per_attempt = deadline / attempts;
    let mut last = None;
    for attempt in 1..=attempts {
        match tokio::time::timeout(per_attempt, call()).await {
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(error)) => {
                let message = error.to_string();
                let class = classify_decision_error(&message);
                last = Some(DecisionFailure {
                    class,
                    message,
                    attempts: attempt,
                });
                if !class.retryable() {
                    break;
                }
            }
            Err(_) => {
                last = Some(DecisionFailure {
                    class: DecisionErrorClass::Timeout,
                    message: format!(
                        "the Decision Model did not answer within {} ms",
                        per_attempt.as_millis()
                    ),
                    attempts: attempt,
                });
            }
        }
    }
    Err(last.expect("at least one attempt"))
}

/// Why the loop stopped and handed control back to the main model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EscalationReason {
    Sensitive,
    Login,
    Captcha,
    Blocked,
    TextInputNeeded,
    LowConfidence,
    Stalled,
    Timeout,
    DecisionError,
    BrowserError,
    MaxSteps,
    DecisionEscalated,
}

/// Whether the loop finished the goal or stopped for the main model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopStatus {
    Complete,
    Escalated,
}

/// One executed step, kept for the main model when the loop escalates.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LoopTraceStep {
    pub step: u32,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_probability: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    pub changed: bool,
}

/// What the loop hands back to the engine/tool.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopOutcome {
    pub status: LoopStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<EscalationReason>,
    pub explanation: String,
    pub trace: Vec<LoopTraceStep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Snapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabInfo>,
}

impl LoopOutcome {
    fn complete(
        explanation: String,
        trace: Vec<LoopTraceStep>,
        snapshot: Snapshot,
        tab: Option<TabInfo>,
    ) -> Self {
        Self {
            status: LoopStatus::Complete,
            reason: None,
            explanation,
            trace,
            snapshot: Some(snapshot),
            tab,
        }
    }

    fn escalated(
        reason: EscalationReason,
        explanation: impl Into<String>,
        trace: Vec<LoopTraceStep>,
        snapshot: Option<Snapshot>,
        tab: Option<TabInfo>,
    ) -> Self {
        Self {
            status: LoopStatus::Escalated,
            reason: Some(reason),
            explanation: explanation.into(),
            trace,
            snapshot,
            tab,
        }
    }
}

/// One clickable candidate mapped to a Gemini-safe choice key.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    /// The choice criterion key (`[A-Za-z0-9_-]{1,64}`), never the raw ref.
    pub id: String,
    /// The ref the snapshot gave (`e12@3`), used only with the browser door.
    pub reference: String,
    pub role: String,
    pub name: String,
    pub in_view: bool,
    /// Selecting this needs `fill`/text input, which the fast loop refuses and
    /// escalates to the main model.
    pub needs_text: bool,
}

/// Transform a snapshot ref (`e12@3`) to a Gemini-safe key while staying short
/// and injective for normal refs: every character outside `[A-Za-z0-9_-]`
/// becomes `_` (so `e12@3` → `e12_3`).
pub fn choice_key(reference: &str) -> String {
    let mut out = String::new();
    for ch in reference.chars() {
        if out.len() >= MAX_KEY_LEN {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "ref".into()
    } else {
        out
    }
}

/// Whether `key` is a legal Gemini question/choice criterion key.
pub fn is_safe_choice_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY_LEN
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn interactive(role: &str) -> bool {
    INTERACTIVE_ROLES.contains(&role)
}

fn disabled(node: &Node) -> bool {
    node.states.iter().any(|state| state == "disabled")
}

fn needs_text(node: &Node) -> bool {
    matches!(node.role.as_str(), "textbox" | "searchbox" | "spinbutton")
        || matches!(
            node.kind.as_deref(),
            Some("text" | "search" | "email" | "tel" | "url" | "number" | "password")
        )
}

/// Interactive nodes as Decision Model choices: viewport-first, sensitive and
/// disabled nodes omitted, and capped so the choice stays inside Gemini's 255
/// option limit (four slots are kept for the scroll/wait/escalate controls).
pub fn candidates(snapshot: &Snapshot) -> Vec<Candidate> {
    let mut nodes: Vec<&Node> = snapshot
        .nodes
        .iter()
        .filter(|node| {
            interactive(&node.role) && !disabled(node) && !node.sensitive && !node.reference.is_empty()
        })
        .collect();
    // Stable: the snapshot is already viewport-first in page order; this keeps
    // every visible node ahead of an off-screen one even if a caller reordered.
    nodes.sort_by_key(|node| if node.in_view { 0 } else { 1 });
    let mut used: HashSet<String> = CONTROL_CHOICES.iter().map(|key| (*key).to_owned()).collect();
    let mut out = Vec::with_capacity(nodes.len().min(MAX_CANDIDATES));
    for node in nodes.into_iter().take(MAX_CANDIDATES) {
        let base = choice_key(&node.reference);
        let mut id = base.clone();
        let mut suffix = 2u32;
        while !is_safe_choice_key(&id) || used.contains(&id) {
            let tail = format!("_{suffix}");
            let keep = MAX_KEY_LEN.saturating_sub(tail.len());
            id = format!("{}{}", &base[..base.len().min(keep)], tail);
            suffix += 1;
        }
        used.insert(id.clone());
        out.push(Candidate {
            id,
            reference: node.reference.clone(),
            role: node.role.clone(),
            name: node.name.clone(),
            in_view: node.in_view,
            needs_text: needs_text(node),
        });
    }
    out
}

fn candidate_description(candidate: &Candidate) -> String {
    let mut text = format!("{} \"{}\"", candidate.role, candidate.name);
    if candidate.needs_text {
        text.push_str(" — needs text input (fill); choose to escalate");
    } else {
        text.push_str(" — click");
    }
    if candidate.in_view {
        text.push_str(" (in viewport)");
    } else {
        text.push_str(" (off screen)");
    }
    text
}

/// The typed question batch sent to the Decision Model: a `noul` for whether
/// the goal is already complete, and a `choice` over safe candidate keys plus
/// scroll/wait/escalate controls. The raw answers are read directly.
pub fn decision_questions(candidates: &[Candidate]) -> Value {
    let mut options = Map::new();
    for candidate in candidates {
        options.insert(candidate.id.clone(), json!(candidate_description(candidate)));
    }
    options.insert(
        CHOICE_SCROLL_DOWN.to_owned(),
        json!("Scroll down one screen to see more of the page."),
    );
    options.insert(
        CHOICE_SCROLL_UP.to_owned(),
        json!("Scroll up one screen."),
    );
    options.insert(
        CHOICE_WAIT.to_owned(),
        json!("Wait briefly for the page to settle or change."),
    );
    options.insert(
        CHOICE_ESCALATE.to_owned(),
        json!("Stop and escalate to the main model: the goal needs typing, judgment, or the person."),
    );
    json!({
        "goal_done": {
            "type": "noul",
            "instructions": "Is the goal already complete on the current page? Answer true only when the visible page shows the goal is achieved.",
            "criteria": {
                "true_description": "The goal is complete on the current page.",
                "false_description": "The goal is not yet complete; another action is needed."
            }
        },
        "next_action": {
            "type": "choice",
            "instructions": "Choose the single next action toward the goal. The loop can only click an interactive ref, scroll, wait, or escalate; choosing a text field means fill/text input is needed and will be escalated.",
            "criteria": Value::Object(options)
        }
    })
}

/// The shared input a Decision Model reads: the goal, the page's address and
/// bounded text, and the candidate table with both safe keys and refs.
pub fn decision_input(goal: &str, snapshot: &Snapshot, candidates: &[Candidate]) -> String {
    let mut input = String::new();
    input.push_str("Goal: ");
    input.push_str(goal.trim());
    input.push_str("\n\nCurrent page:\n");
    input.push_str(&format!("url: {}\n", snapshot.url));
    if let Some(title) = snapshot.title.as_deref().filter(|title| !title.trim().is_empty()) {
        input.push_str(&format!("title: {title}\n"));
    }
    if !snapshot.text.trim().is_empty() {
        input.push_str("\nPage text (bounded):\n");
        input.push_str(&clip_chars(snapshot.text.trim(), 3_000));
        input.push('\n');
    }
    input.push_str("\nInteractive candidates (viewport first):\n");
    if candidates.is_empty() {
        input.push_str("(none)\n");
    }
    for candidate in candidates {
        input.push_str(&format!(
            "- {} = {} \"{}\" [{}{}]\n",
            candidate.id,
            candidate.role,
            candidate.name,
            if candidate.needs_text { "needs fill/text" } else { "click" },
            if candidate.in_view { ", in viewport" } else { ", off screen" },
        ));
    }
    input.push_str("\nOnly click, scroll, wait or escalate are available. Text input needs the main model.\n");
    clip_chars(&input, 16_000)
}

fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// A page-state marker for the loop; ignoring the ref generation keeps an
/// unchanged page with reissued refs from looking like progress.
fn fingerprint(snapshot: &Snapshot) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    snapshot.url.hash(&mut hasher);
    snapshot.title.hash(&mut hasher);
    snapshot.text.hash(&mut hasher);
    snapshot.nodes.len().hash(&mut hasher);
    for node in &snapshot.nodes {
        node.reference.hash(&mut hasher);
        node.role.hash(&mut hasher);
        node.name.hash(&mut hasher);
        node.states.hash(&mut hasher);
        node.kind.hash(&mut hasher);
        node.sensitive.hash(&mut hasher);
        node.in_view.hash(&mut hasher);
    }
    hasher.finish()
}

/// A page state the fast loop never works: it belongs to the person or needs
/// the main model to handle it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageGuard {
    Sensitive,
    Login,
    Captcha,
    Blocked,
}

impl PageGuard {
    pub fn reason(self) -> EscalationReason {
        match self {
            Self::Sensitive => EscalationReason::Sensitive,
            Self::Login => EscalationReason::Login,
            Self::Captcha => EscalationReason::Captcha,
            Self::Blocked => EscalationReason::Blocked,
        }
    }

    pub fn explanation(self) -> &'static str {
        match self {
            Self::Sensitive => "the page has a sensitive field (password, payment, code or confirmation): the person or main model handles it",
            Self::Login => "the page is a login/sign-in page: the person or main model handles it",
            Self::Captcha => "the page shows a CAPTCHA/human-verification challenge",
            Self::Blocked => "the page is blocked, forbidden, rate-limited or behind a browser check",
        }
    }
}

fn login_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let after_scheme = lower.split_once("://").map_or(lower.as_str(), |(_, rest)| rest);
    let host = after_scheme.split('/').next().unwrap_or_default();
    if host.starts_with("login.") || host.starts_with("signin.") || host.starts_with("auth.") {
        return true;
    }
    let path = after_scheme.split_once('/').map_or("", |(_, tail)| tail);
    path.split('/').any(|segment| {
        matches!(
            segment.split(['?', '#']).next().unwrap_or_default(),
            "login" | "signin" | "sign-in" | "auth" | "oauth" | "sso" | "2fa" | "password"
        )
    })
}

/// Detect a sensitive field, login/SSO page, CAPTCHA or blocked/challenge page
/// from the snapshot alone before any act is attempted.
pub fn page_guard(snapshot: &Snapshot) -> Option<PageGuard> {
    if snapshot
        .nodes
        .iter()
        .any(|node| node.sensitive || node.states.iter().any(|state| state == "password"))
    {
        return Some(PageGuard::Sensitive);
    }
    let mut haystack = String::new();
    haystack.push_str(&snapshot.url);
    haystack.push(' ');
    if let Some(title) = snapshot.title.as_deref() {
        haystack.push_str(title);
        haystack.push(' ');
    }
    haystack.push_str(&snapshot.text);
    haystack.push(' ');
    for node in &snapshot.nodes {
        haystack.push_str(&node.role);
        haystack.push(' ');
        haystack.push_str(&node.name);
        haystack.push(' ');
        if let Some(kind) = node.kind.as_deref() {
            haystack.push_str(kind);
            haystack.push(' ');
        }
    }
    let lower = haystack.to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    if has(&[
        "captcha",
        "recaptcha",
        "hcaptcha",
        "turnstile",
        "verify you are human",
        "verify you're human",
        "i'm not a robot",
        "i am not a robot",
        "are you a robot",
        "human verification",
        "robot check",
    ]) {
        return Some(PageGuard::Captcha);
    }
    if has(&[
        "access denied",
        "403 forbidden",
        "you have been blocked",
        "you've been blocked",
        "request blocked",
        "blocked by",
        "too many requests",
        "rate limit",
        "checking your browser",
        "just a moment...",
        "attention required",
        "ddos protection",
        "security check",
    ]) {
        return Some(PageGuard::Blocked);
    }
    if login_url(&snapshot.url)
        || snapshot
            .title
            .as_deref()
            .is_some_and(|title| {
                let lower = title.to_ascii_lowercase();
                lower.contains("sign in")
                    || lower.contains("log in")
                    || lower.contains("login")
                    || lower.contains("sign up")
            })
        || has(&[
            "sign in to continue",
            "log in to continue",
            "login required",
            "log in required",
            "please sign in",
            "please log in",
            "you must sign in",
            "session expired",
            "enter your password",
        ])
    {
        return Some(PageGuard::Login);
    }
    None
}

fn answer_noul(answer: &Value) -> Option<f64> {
    let clamp = |value: f64| Some(value.clamp(0.0, 1.0));
    if let Some(value) = answer.get("noul").and_then(Value::as_f64) {
        return clamp(value);
    }
    if let Some(probabilities) = answer.get("probabilities").and_then(Value::as_object) {
        if let Some(value) = probabilities
            .get("true")
            .or_else(|| probabilities.get("pass"))
            .and_then(Value::as_f64)
        {
            return clamp(value);
        }
    }
    if let Some(value) = answer.get("pass").and_then(Value::as_bool) {
        return Some(if value { 1.0 } else { 0.0 });
    }
    answer.as_f64().and_then(clamp)
}

fn answer_choice(answer: &Value) -> Option<&str> {
    answer
        .get("choice")
        .and_then(Value::as_str)
        .or_else(|| answer.get("value").and_then(Value::as_str))
        .map(str::trim)
        .filter(|choice| !choice.is_empty())
}

/// Read the chosen option's raw probability from `probabilities` first; the
/// aggregate `confidence` is only a fallback. This keeps the loop on the
/// provider's raw answer instead of re-normalizing it.
fn answer_choice_probability(answer: &Value, choice: &str) -> Option<f64> {
    if let Some(probabilities) = answer.get("probabilities").and_then(Value::as_object) {
        if let Some(value) = probabilities.get(choice).and_then(Value::as_f64) {
            return Some(value.clamp(0.0, 1.0));
        }
    }
    answer
        .get("confidence")
        .and_then(Value::as_f64)
        .map(|value| value.clamp(0.0, 1.0))
}

enum Chosen {
    Click(Candidate),
    ScrollDown,
    ScrollUp,
    Wait,
    Escalate,
}

async fn take_snapshot<B, BF>(
    browser: &mut B,
    tab: Option<String>,
) -> Result<(Snapshot, Option<TabInfo>, Option<String>), String>
where
    B: FnMut(BrowserCall) -> BF,
    BF: Future<Output = Result<BrowserReply, String>>,
{
    let reply = browser(BrowserCall {
        action: "snapshot".into(),
        tab: tab.clone(),
        ..Default::default()
    })
    .await?;
    let snapshot = reply
        .snapshot
        .ok_or_else(|| "the snapshot reply carried no snapshot".to_owned())?;
    let next_tab = reply
        .tab
        .as_ref()
        .map(|tab| tab.id.clone())
        .filter(|id| !id.is_empty())
        .or_else(|| (!snapshot.tab.is_empty()).then(|| snapshot.tab.clone()))
        .or(tab);
    Ok((snapshot, reply.tab, next_tab))
}

/// Run the fast loop: snapshot, guard, ask the Decision Model, execute one
/// click/scroll/wait through the browser door, check for change, repeat.
///
/// `decide` answers the question batch built by [`decision_questions`];
/// `browser` is the existing `crates/browser` path (the engine's door call).
pub async fn run<D, DF, B, BF>(
    goal: &str,
    max_steps: u32,
    initial_tab: Option<String>,
    mut decide: D,
    mut browser: B,
) -> LoopOutcome
where
    D: FnMut(String, Value) -> DF,
    DF: Future<Output = Result<Value, DecisionFailure>>,
    B: FnMut(BrowserCall) -> BF,
    BF: Future<Output = Result<BrowserReply, String>>,
{
    let cap = max_steps.clamp(1, MAX_GOAL_STEPS);
    let mut tab = initial_tab.filter(|tab| !tab.trim().is_empty());
    let mut latest_tab: Option<TabInfo> = None;
    let mut trace: Vec<LoopTraceStep> = Vec::new();
    let mut current: Option<Snapshot> = None;

    for step in 1..=cap {
        if current.is_none() {
            match take_snapshot(&mut browser, tab.clone()).await {
                Ok((snapshot, info, next_tab)) => {
                    current = Some(snapshot);
                    if info.is_some() {
                        latest_tab = info;
                    }
                    tab = next_tab;
                }
                Err(why) => {
                    return LoopOutcome::escalated(
                        EscalationReason::BrowserError,
                        format!("could not read the page: {why}"),
                        trace,
                        None,
                        latest_tab,
                    );
                }
            }
        }
        let snapshot = current.take().expect("current snapshot was filled above");
        if let Some(guard) = page_guard(&snapshot) {
            return LoopOutcome::escalated(
                guard.reason(),
                guard.explanation(),
                trace,
                Some(snapshot),
                latest_tab,
            );
        }
        let candidates = candidates(&snapshot);
        let input = decision_input(goal, &snapshot, &candidates);
        let questions = decision_questions(&candidates);
        let answers = match decide(input, questions).await {
            Ok(answers) => answers,
            Err(failure) => {
                let reason = if failure.class == DecisionErrorClass::Timeout {
                    EscalationReason::Timeout
                } else {
                    EscalationReason::DecisionError
                };
                return LoopOutcome::escalated(
                    reason,
                    format!(
                        "Decision Model call failed ({} after {} attempt{}): {}",
                        failure.class.as_str(),
                        failure.attempts,
                        if failure.attempts == 1 { "" } else { "s" },
                        failure.message
                    ),
                    trace,
                    Some(snapshot),
                    latest_tab,
                );
            }
        };
        let Some(answers_obj) = answers.as_object() else {
            return LoopOutcome::escalated(
                EscalationReason::DecisionError,
                "Decision Model returned malformed answers (expected a map by question id)",
                trace,
                Some(snapshot),
                latest_tab,
            );
        };

        let done_probability = answers_obj
            .get("goal_done")
            .and_then(answer_noul);
        let Some(done_probability) = done_probability else {
            return LoopOutcome::escalated(
                EscalationReason::DecisionError,
                "Decision Model returned no numeric `goal_done` noul answer",
                trace,
                Some(snapshot),
                latest_tab,
            );
        };
        if done_probability >= DONE_PROBABILITY_MIN {
            return LoopOutcome::complete(
                format!(
                    "goal complete (P(done)={done_probability:.2}, {} step{})",
                    trace.len(),
                    if trace.len() == 1 { "" } else { "s" }
                ),
                trace,
                snapshot,
                latest_tab,
            );
        }
        if done_probability > DONE_PROBABILITY_MAX_FOR_CONTINUE {
            return LoopOutcome::escalated(
                EscalationReason::LowConfidence,
                format!(
                    "goal completion is uncertain (P(done)={done_probability:.2}): main model should check the page"
                ),
                trace,
                Some(snapshot),
                latest_tab,
            );
        }

        let Some(next) = answers_obj.get("next_action") else {
            return LoopOutcome::escalated(
                EscalationReason::DecisionError,
                "Decision Model returned no `next_action` answer",
                trace,
                Some(snapshot),
                latest_tab,
            );
        };
        let Some(choice) = answer_choice(next) else {
            return LoopOutcome::escalated(
                EscalationReason::DecisionError,
                "Decision Model's `next_action` answer names no choice",
                trace,
                Some(snapshot),
                latest_tab,
            );
        };
        let confidence = answer_choice_probability(next, choice);
        if confidence.unwrap_or(0.0) < CHOICE_CONFIDENCE_MIN {
            return LoopOutcome::escalated(
                EscalationReason::LowConfidence,
                format!(
                    "next action `{choice}` is too uncertain (P={}): main model should decide",
                    confidence
                        .map(|value| format!("{value:.2}"))
                        .unwrap_or_else(|| "missing".into())
                ),
                trace,
                Some(snapshot),
                latest_tab,
            );
        }
        let chosen = if choice == CHOICE_ESCALATE {
            Chosen::Escalate
        } else if choice == CHOICE_SCROLL_DOWN {
            Chosen::ScrollDown
        } else if choice == CHOICE_SCROLL_UP {
            Chosen::ScrollUp
        } else if choice == CHOICE_WAIT {
            Chosen::Wait
        } else if let Some(candidate) = candidates.iter().find(|c| c.id == choice) {
            if candidate.needs_text {
                return LoopOutcome::escalated(
                    EscalationReason::TextInputNeeded,
                    format!(
                        "the next step needs text input (`fill`) on {} \"{}\": main model should fill it",
                        candidate.role, candidate.name
                    ),
                    trace,
                    Some(snapshot),
                    latest_tab,
                );
            }
            Chosen::Click(candidate.clone())
        } else {
            return LoopOutcome::escalated(
                EscalationReason::DecisionError,
                format!("Decision Model chose an option that is not on this step: `{choice}`"),
                trace,
                Some(snapshot),
                latest_tab,
            );
        };
        if matches!(chosen, Chosen::Escalate) {
            return LoopOutcome::escalated(
                EscalationReason::DecisionEscalated,
                "Decision Model chose to escalate to the main model",
                trace,
                Some(snapshot),
                latest_tab,
            );
        }

        let (label, call) = match &chosen {
            Chosen::Click(candidate) => (
                "click".to_owned(),
                BrowserCall {
                    action: "click".into(),
                    tab: tab.clone(),
                    ref_id: Some(candidate.reference.clone()),
                    include_snapshot: Some(true),
                    ..Default::default()
                },
            ),
            Chosen::ScrollDown => (
                "scroll".to_owned(),
                BrowserCall {
                    action: "scroll".into(),
                    tab: tab.clone(),
                    direction: Some("down".into()),
                    times: Some(1),
                    include_snapshot: Some(true),
                    ..Default::default()
                },
            ),
            Chosen::ScrollUp => (
                "scroll".to_owned(),
                BrowserCall {
                    action: "scroll".into(),
                    tab: tab.clone(),
                    direction: Some("up".into()),
                    times: Some(1),
                    include_snapshot: Some(true),
                    ..Default::default()
                },
            ),
            Chosen::Wait => (
                "wait".to_owned(),
                BrowserCall {
                    action: "wait".into(),
                    tab: tab.clone(),
                    timeout_ms: Some(750),
                    include_snapshot: Some(true),
                    ..Default::default()
                },
            ),
            Chosen::Escalate => unreachable!("escalate returned above"),
        };
        let reference = match &chosen {
            Chosen::Click(candidate) => Some(candidate.reference.clone()),
            _ => None,
        };
        let reply = match browser(call).await {
            Ok(reply) => reply,
            Err(why) => {
                return LoopOutcome::escalated(
                    EscalationReason::BrowserError,
                    format!("the browser refused `{label}` ({choice}): {why}"),
                    trace,
                    Some(snapshot),
                    latest_tab,
                );
            }
        };
        if reply.tab.is_some() {
            latest_tab = reply.tab.clone();
        }
        if let Some(id) = reply
            .tab
            .as_ref()
            .map(|tab| tab.id.clone())
            .filter(|id| !id.is_empty())
        {
            tab = Some(id);
        }
        let said = reply.said.clone();
        let changed = reply.changed;
        let mut snapshot_hint = reply.snapshot;
        if label == "click" && changed {
            // (A click's navigation is asynchronous: let the existing bounded
            // page-settle wait finish before reading the snapshot the stall
            // check is judged on.)
            let settle = BrowserCall {
                action: "wait".into(),
                tab: tab.clone(),
                timeout_ms: Some(CLICK_SETTLE_MS),
                ..Default::default()
            };
            match browser(settle).await {
                Ok(reply) => {
                    if reply.tab.is_some() {
                        latest_tab = reply.tab.clone();
                    }
                    if let Some(id) = reply
                        .tab
                        .as_ref()
                        .map(|tab| tab.id.clone())
                        .filter(|id| !id.is_empty())
                    {
                        tab = Some(id);
                    }
                }
                Err(why) => {
                    return LoopOutcome::escalated(
                        EscalationReason::BrowserError,
                        format!("the browser refused `wait` after `{label}` ({choice}): {why}"),
                        trace,
                        Some(snapshot),
                        latest_tab,
                    );
                }
            }
            snapshot_hint = None;
        }
        let post = if let Some(snapshot) = snapshot_hint {
            snapshot
        } else {
            match take_snapshot(&mut browser, tab.clone()).await {
                Ok((snapshot, info, next_tab)) => {
                    if info.is_some() {
                        latest_tab = info;
                    }
                    tab = next_tab;
                    snapshot
                }
                Err(why) => {
                    return LoopOutcome::escalated(
                        EscalationReason::BrowserError,
                        format!("could not read the page after `{label}`: {why}"),
                        trace,
                        Some(snapshot),
                        latest_tab,
                    );
                }
            }
        };
        trace.push(LoopTraceStep {
            step,
            action: label.clone(),
            candidate: Some(choice.to_owned()),
            reference,
            confidence,
            done_probability: Some(done_probability),
            said,
            changed,
        });
        if let Some(guard) = page_guard(&post) {
            return LoopOutcome::escalated(
                guard.reason(),
                guard.explanation(),
                trace,
                Some(post),
                latest_tab,
            );
        }
        if fingerprint(&snapshot) == fingerprint(&post) {
            return LoopOutcome::escalated(
                EscalationReason::Stalled,
                format!("the page did not change after `{label}` ({choice}): main model should re-read the page"),
                trace,
                Some(post),
                latest_tab,
            );
        }
        if step == cap {
            return LoopOutcome::escalated(
                EscalationReason::MaxSteps,
                format!("reached the step cap ({cap}) before the goal was complete: main model should continue from the latest snapshot and trace"),
                trace,
                Some(post),
                latest_tab,
            );
        }
        current = Some(post);
    }

    // (The loop always returns inside the iteration; this is for an impossible
    // cap of zero, which `clamp(1, …)` prevents.)
    LoopOutcome::escalated(
        EscalationReason::MaxSteps,
        "the browser fast loop stopped without a snapshot",
        trace,
        current,
        latest_tab,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn node(reference: &str, role: &str, name: &str, in_view: bool) -> Node {
        Node {
            reference: reference.into(),
            role: role.into(),
            name: name.into(),
            in_view,
            depth: 1,
            ..Default::default()
        }
    }

    fn snapshot(nodes: Vec<Node>) -> Snapshot {
        Snapshot {
            tab: "tab-1".into(),
            generation: 3,
            page_generation: 1,
            url: "https://example.test/page".into(),
            title: Some("Example".into()),
            nodes,
            text: "Example page".into(),
            scanned: 10,
            matched: 10,
            ..Default::default()
        }
    }

    fn change_page(snapshot: &Snapshot, marker: &str) -> Snapshot {
        let mut next = snapshot.clone();
        next.text = format!("{} {marker}", snapshot.text);
        next
    }

    fn answers(done: f64, choice: &str, probability: Option<f64>) -> Value {
        let mut next = json!({
            "type": "choice",
            "choice": choice,
        });
        if let Some(probability) = probability {
            next["probabilities"] = json!({ choice: probability });
            next["confidence"] = json!(0.99);
        }
        json!({
            "goal_done": { "type": "noul", "noul": done },
            "next_action": next,
        })
    }

    #[test]
    fn refs_map_to_safe_short_choice_keys() {
        assert_eq!(choice_key("e12@3"), "e12_3");
        for raw in ["e12@3", "e1@0", "e999999999@123", ""] {
            let key = choice_key(raw);
            assert!(is_safe_choice_key(&key), "{raw} -> {key}");
            assert!(key.len() <= MAX_KEY_LEN, "{raw} -> {key}");
        }
        assert_eq!(choice_key(""), "ref");
    }

    #[test]
    fn candidates_are_interactive_viewport_first_and_capped_to_gemini_choice_limit() {
        // Off-screen nodes come first in the snapshot input; viewport ones
        // must still fill the choice first, and the total (with the four
        // controls) must stay at most 255 options.
        let mut nodes = vec![node("e1@3", "button", "Off screen", false)];
        for i in 2..=320u32 {
            nodes.push(node(&format!("e{i}@3"), "button", &format!("Button {i}"), true));
        }
        nodes.push(node("e900@3", "textbox", "Name", true));
        nodes.push(node("e901@3", "textbox", "Hidden", false));
        nodes.push(node("e902@3", "button", "Disabled", true));
        nodes[2].states.push("disabled".into());
        let snap = snapshot(nodes);
        let found = candidates(&snap);
        assert_eq!(found.len(), MAX_CANDIDATES, "capped candidates");
        assert!(found.iter().all(|c| c.in_view), "viewport candidates come first");
        let questions = decision_questions(&found);
        let options = questions["next_action"]["criteria"].as_object().unwrap();
        assert_eq!(options.len(), MAX_CHOICE_OPTIONS, "255 options including controls");
        for key in options.keys() {
            assert!(is_safe_choice_key(key), "unsafe key {key}");
        }
        for key in ["goal_done", "next_action"] {
            assert!(is_safe_choice_key(key));
        }
        // A viewport text field is kept and marked as needing fill.
        let small = snapshot(vec![
            node("e5@3", "textbox", "Search", true),
            node("e6@3", "link", "About", true),
        ]);
        let found = candidates(&small);
        let field = found.iter().find(|c| c.reference == "e5@3").unwrap();
        assert!(field.needs_text && !field.id.contains('@'));
    }

    #[test]
    fn page_guards_recognize_sensitive_login_captcha_and_blocked_pages() {
        let mut sensitive = node("e1@3", "textbox", "Password", true);
        sensitive.sensitive = true;
        assert_eq!(page_guard(&snapshot(vec![sensitive])), Some(PageGuard::Sensitive));

        let mut login = snapshot(vec![]);
        login.url = "https://example.test/login".into();
        assert_eq!(page_guard(&login), Some(PageGuard::Login));

        let mut captcha = snapshot(vec![node("e1@3", "img", "I'm not a robot reCAPTCHA", true)]);
        captcha.text = "Please verify you are human".into();
        assert_eq!(page_guard(&captcha), Some(PageGuard::Captcha));

        let mut blocked = snapshot(vec![node("e1@3", "heading", "Access denied", true)]);
        blocked.text = "403 Forbidden".into();
        assert_eq!(page_guard(&blocked), Some(PageGuard::Blocked));

        let ordinary = snapshot(vec![node("e1@3", "link", "Sign in", true)]);
        assert_eq!(page_guard(&ordinary), None, "a sign-in link in a normal page is not a login page");
    }

    #[test]
    fn error_classification_separates_retryable_from_auth_and_request_errors() {
        assert_eq!(classify_decision_error("the Decision Model did not answer in time"), DecisionErrorClass::Timeout);
        assert_eq!(classify_decision_error("TypeSafe AI Jev (jev-latest) answered 429"), DecisionErrorClass::RateLimit);
        assert_eq!(classify_decision_error("TypeSafe AI Jev (jev-latest) answered 503"), DecisionErrorClass::Server);
        assert_eq!(classify_decision_error("could not be reached: connection reset"), DecisionErrorClass::Network);
        assert_eq!(classify_decision_error("API_KEY_INVALID"), DecisionErrorClass::Auth);
        assert_eq!(classify_decision_error("has no API key on this device"), DecisionErrorClass::MissingKey);
        assert_eq!(classify_decision_error("`x` is not a decision model"), DecisionErrorClass::InvalidRequest);
        assert!(DecisionErrorClass::RateLimit.retryable());
        assert!(!DecisionErrorClass::Auth.retryable());
        assert!(!DecisionErrorClass::InvalidRequest.retryable());
    }

    #[tokio::test]
    async fn retry_wrapper_retries_retryable_errors_and_stops_on_auth() {
        let attempts = Arc::new(Mutex::new(0u32));
        let seen = attempts.clone();
        let answers = decide_with_retry(
            move || {
                let seen = seen.clone();
                async move {
                    let mut n = seen.lock().unwrap();
                    *n += 1;
                    if *n == 1 {
                        Err("could not be reached: connection reset".to_owned())
                    } else {
                        Ok(json!({ "ok": true }))
                    }
                }
            },
            Duration::from_secs(2),
            2,
        )
        .await
        .expect("the second attempt succeeds");
        assert_eq!(answers["ok"], true);
        assert_eq!(*attempts.lock().unwrap(), 2);

        let auth_attempts = Arc::new(Mutex::new(0u32));
        let seen = auth_attempts.clone();
        let failure = decide_with_retry(
            move || {
                let seen = seen.clone();
                async move {
                    *seen.lock().unwrap() += 1;
                    Err::<Value, _>("401 Unauthorized: Invalid API key".to_owned())
                }
            },
            Duration::from_secs(2),
            2,
        )
        .await
        .unwrap_err();
        assert_eq!(failure.class, DecisionErrorClass::Auth);
        assert_eq!(*auth_attempts.lock().unwrap(), 1, "auth is not retried");
    }

    #[tokio::test]
    async fn retry_wrapper_enforces_a_short_deadline_on_a_hung_call() {
        let started = std::time::Instant::now();
        let failure = decide_with_retry(
            || async {
                std::future::pending::<Result<Value, String>>().await
            },
            Duration::from_millis(80),
            2,
        )
        .await
        .unwrap_err();
        assert_eq!(failure.class, DecisionErrorClass::Timeout);
        assert_eq!(failure.attempts, 2);
        assert!(started.elapsed() < Duration::from_secs(1), "the 120 s client was not waited on");
    }

    #[tokio::test]
    async fn loop_clicks_through_the_browser_door_and_completes_when_goal_done() {
        let first = snapshot(vec![node("e4@3", "link", "Continue", true)]);
        let second = change_page(&first, "after click");
        let calls = Arc::new(Mutex::new(Vec::<BrowserCall>::new()));
        let seen = calls.clone();
        let decision_answers = Arc::new(Mutex::new(vec![
            answers(0.05, "e4_3", Some(0.92)),
            answers(0.95, "wait", None),
        ]));
        let clicked = Arc::new(Mutex::new(false));
        let outcome = run(
            "open the next page",
            6,
            None,
            move |input, questions| {
                let answers = decision_answers.clone();
                async move {
                    assert!(input.contains("Goal: open the next page"), "{input}");
                    assert!(questions["next_action"]["criteria"]["e4_3"].is_string());
                    let mut queue = answers.lock().unwrap();
                    Ok(queue.remove(0))
                }
            },
            move |call| {
                seen.lock().unwrap().push(call.clone());
                let clicked = clicked.clone();
                let first = first.clone();
                let second = second.clone();
                async move {
                    let tab = Some(TabInfo { id: "tab-1".into(), ..Default::default() });
                    match call.action.as_str() {
                        "snapshot" => {
                            let snapshot = if *clicked.lock().unwrap() {
                                second.clone()
                            } else {
                                first.clone()
                            };
                            Ok(BrowserReply {
                                action: "snapshot".into(),
                                tab,
                                snapshot: Some(snapshot),
                                ..Default::default()
                            })
                        }
                        "click" => {
                            assert_eq!(call.ref_id.as_deref(), Some("e4@3"), "the raw snapshot ref reaches the door");
                            *clicked.lock().unwrap() = true;
                            Ok(BrowserReply {
                                action: "click".into(),
                                tab,
                                said: Some("clicked e4@3".into()),
                                changed: true,
                                snapshot: Some(second.clone()),
                                ..Default::default()
                            })
                        }
                        "wait" => Ok(BrowserReply {
                            action: "wait".into(),
                            tab,
                            said: Some("the page settled".into()),
                            ..Default::default()
                        }),
                        other => panic!("unexpected browser call {other}: {call:?}"),
                    }
                }
            },
        )
        .await;
        assert_eq!(outcome.status, LoopStatus::Complete, "{outcome:?}");
        assert!(outcome.reason.is_none());
        assert_eq!(outcome.trace.len(), 1);
        assert_eq!(outcome.trace[0].action, "click");
        assert_eq!(outcome.trace[0].reference.as_deref(), Some("e4@3"));
        assert_eq!(outcome.trace[0].confidence, Some(0.92));
        let calls = calls.lock().unwrap();
        let actions: Vec<&str> = calls.iter().map(|call| call.action.as_str()).collect();
        assert_eq!(actions, ["snapshot", "click", "wait", "snapshot"]);
        assert_eq!(calls[1].ref_id.as_deref(), Some("e4@3"));
    }

    #[tokio::test]
    async fn loop_waits_for_delayed_navigation_after_click_before_declaring_stall() {
        let origin = Snapshot {
            url: "https://example.com/".into(),
            title: Some("Example Domain".into()),
            text: "Example Domain".into(),
            ..snapshot(vec![node("e5@3", "link", "Learn more", true)])
        };
        let mut destination = change_page(&origin, "IANA example domains");
        destination.url = "https://www.iana.org/help/example-domains".into();
        destination.title = Some("Example Domains".into());
        destination.nodes = vec![node("e1@3", "heading", "Example Domains", true)];
        let navigated = Arc::new(Mutex::new(false));
        let calls = Arc::new(Mutex::new(Vec::<BrowserCall>::new()));
        let seen = calls.clone();
        let decision_answers = Arc::new(Mutex::new(vec![
            answers(0.05, "e5_3", Some(0.988)),
            answers(0.95, "wait", None),
        ]));
        let outcome = run(
            "follow the Learn more link",
            6,
            None,
            move |_, _| {
                let answers = decision_answers.clone();
                async move { Ok(answers.lock().unwrap().remove(0)) }
            },
            move |call| {
                seen.lock().unwrap().push(call.clone());
                let navigated = navigated.clone();
                let origin = origin.clone();
                let destination = destination.clone();
                async move {
                    let tab = Some(TabInfo {
                        id: "tab-1".into(),
                        url: if *navigated.lock().unwrap() {
                            destination.url.clone()
                        } else {
                            origin.url.clone()
                        },
                        ..Default::default()
                    });
                    match call.action.as_str() {
                        "snapshot" => {
                            let snapshot = if *navigated.lock().unwrap() {
                                destination.clone()
                            } else {
                                origin.clone()
                            };
                            Ok(BrowserReply {
                                action: "snapshot".into(),
                                tab,
                                snapshot: Some(snapshot),
                                ..Default::default()
                            })
                        }
                        "click" => {
                            assert_eq!(call.ref_id.as_deref(), Some("e5@3"));
                            // The link's navigation is asynchronous: the immediate
                            // snapshot is still the origin page.
                            Ok(BrowserReply {
                                action: "click".into(),
                                tab,
                                said: Some("clicked e5@3".into()),
                                changed: true,
                                snapshot: call
                                    .include_snapshot
                                    .unwrap_or(false)
                                    .then(|| origin.clone()),
                                ..Default::default()
                            })
                        }
                        "wait" => {
                            *navigated.lock().unwrap() = true;
                            Ok(BrowserReply {
                                action: "wait".into(),
                                tab: Some(TabInfo {
                                    id: "tab-1".into(),
                                    url: destination.url.clone(),
                                    ..Default::default()
                                }),
                                said: Some("the page settled".into()),
                                snapshot: call
                                    .include_snapshot
                                    .unwrap_or(false)
                                    .then(|| destination.clone()),
                                ..Default::default()
                            })
                        }
                        other => panic!("unexpected browser action {other}: {call:?}"),
                    }
                }
            },
        )
        .await;
        assert_eq!(outcome.status, LoopStatus::Complete, "{outcome:?}");
        assert!(outcome.reason.is_none(), "{outcome:?}");
        assert_eq!(outcome.trace.len(), 1, "{outcome:?}");
        assert_eq!(
            outcome.snapshot.as_ref().map(|snapshot| snapshot.url.as_str()),
            Some("https://www.iana.org/help/example-domains"),
            "{outcome:?}",
        );
        let calls = calls.lock().unwrap();
        let actions: Vec<&str> = calls.iter().map(|call| call.action.as_str()).collect();
        assert!(actions.contains(&"wait"), "the loop waited for navigation: {actions:?}");
        let waited = calls.iter().find(|call| call.action == "wait").unwrap();
        assert!(
            waited.timeout_ms.unwrap_or(1_000) <= 2_000,
            "the settle wait stays brief: {waited:?}"
        );
    }

    #[tokio::test]
    async fn loop_escalates_promptly_on_genuine_stall_with_bounded_wait() {
        let snap = snapshot(vec![node("e1@3", "button", "Next", true)]);
        let calls = Arc::new(Mutex::new(Vec::<BrowserCall>::new()));
        let seen = calls.clone();
        let started = std::time::Instant::now();
        let outcome = run(
            "go",
            6,
            None,
            move |_, _| async move { Ok(answers(0.05, "e1_3", Some(0.9))) },
            {
                let snap = snap.clone();
                move |call| {
                    seen.lock().unwrap().push(call.clone());
                    let snap = snap.clone();
                    async move {
                        let tab = Some(TabInfo { id: "tab-1".into(), ..Default::default() });
                        if call.action == "wait" {
                            let wait = call.timeout_ms.unwrap_or(1_000);
                            tokio::time::sleep(Duration::from_millis(wait)).await;
                            return Ok(BrowserReply {
                                action: "wait".into(),
                                tab,
                                said: Some(format!("waited {wait} ms, and it did not come")),
                                ..Default::default()
                            });
                        }
                        Ok(BrowserReply {
                            action: call.verb(),
                            tab,
                            said: Some("did nothing".into()),
                            changed: call.action == "click",
                            snapshot: Some(snap.clone()),
                            ..Default::default()
                        })
                    }
                }
            },
        )
        .await;
        let elapsed = started.elapsed();
        assert_eq!(outcome.reason, Some(EscalationReason::Stalled), "{outcome:?}");
        assert_eq!(outcome.trace.len(), 1, "{outcome:?}");
        assert!(
            elapsed < Duration::from_secs(2),
            "a genuine stall waited too long: {elapsed:?}"
        );
        let calls = calls.lock().unwrap();
        let waited = calls
            .iter()
            .find(|call| call.action == "wait")
            .expect("the click was followed by a settle wait");
        assert!(
            waited.timeout_ms.unwrap_or(1_000) <= 2_000,
            "the settle wait stays bounded: {waited:?}"
        );
    }

    #[tokio::test]
    async fn loop_uses_raw_probabilities_and_escalates_low_confidence() {
        let snap = snapshot(vec![node("e1@3", "link", "Next", true)]);
        let mut reply = answers(0.05, "e1_3", Some(0.30));
        reply["next_action"]["confidence"] = json!(0.99);
        let outcome = run(
            "go",
            6,
            None,
            move |_, _| {
                let reply = reply.clone();
                async move { Ok(reply) }
            },
            move |_| {
                let snap = snap.clone();
                async move {
                    Ok(BrowserReply {
                        action: "snapshot".into(),
                        snapshot: Some(snap),
                        ..Default::default()
                    })
                }
            },
        )
        .await;
        assert_eq!(outcome.reason, Some(EscalationReason::LowConfidence));
        assert!(outcome.explanation.contains("0.30"), "{}", outcome.explanation);
        assert!(outcome.trace.is_empty());
    }

    #[tokio::test]
    async fn loop_reads_a_jev_noul_without_confidence() {
        let snap = snapshot(vec![node("e1@3", "button", "Done", true)]);
        let outcome = run(
            "finish",
            6,
            None,
            move |_, _| {
                async move {
                    Ok(json!({
                        // Jev noul has no `confidence` field.
                        "goal_done": { "type": "noul", "noul": 0.91 },
                        "next_action": { "type": "choice", "choice": "wait" }
                    }))
                }
            },
            move |_| {
                let snap = snap.clone();
                async move {
                    Ok(BrowserReply {
                        action: "snapshot".into(),
                        snapshot: Some(snap),
                        ..Default::default()
                    })
                }
            },
        )
        .await;
        assert_eq!(outcome.status, LoopStatus::Complete, "{outcome:?}");
    }

    #[tokio::test]
    async fn loop_escalates_on_text_input_needed_without_filling() {
        let snap = snapshot(vec![node("e2@3", "textbox", "Search", true)]);
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = calls.clone();
        let outcome = run(
            "search for cats",
            6,
            None,
            move |_, _| async move { Ok(answers(0.02, "e2_3", Some(0.95))) },
            move |call| {
                seen.lock().unwrap().push(call.action.clone());
                let snap = snap.clone();
                async move {
                    Ok(BrowserReply {
                        action: "snapshot".into(),
                        snapshot: Some(snap),
                        ..Default::default()
                    })
                }
            },
        )
        .await;
        assert_eq!(outcome.reason, Some(EscalationReason::TextInputNeeded));
        assert_eq!(&*calls.lock().unwrap(), &["snapshot".to_string()], "no fill was attempted");
        assert!(outcome.snapshot.is_some());
    }

    #[tokio::test]
    async fn loop_escalates_on_a_sensitive_page_before_calling_the_decision_model() {
        let mut field = node("e1@3", "textbox", "Password", true);
        field.sensitive = true;
        let snap = snapshot(vec![field]);
        let called = Arc::new(Mutex::new(false));
        let seen = called.clone();
        let outcome = run(
            "sign in",
            6,
            None,
            move |_, _| {
                let seen = seen.clone();
                async move {
                    *seen.lock().unwrap() = true;
                    Ok(answers(0.0, "wait", Some(0.9)))
                }
            },
            move |_| {
                let snap = snap.clone();
                async move {
                    Ok(BrowserReply {
                        action: "snapshot".into(),
                        snapshot: Some(snap),
                        ..Default::default()
                    })
                }
            },
        )
        .await;
        assert_eq!(outcome.reason, Some(EscalationReason::Sensitive));
        assert!(!*called.lock().unwrap(), "the decision model was not called");
        assert!(outcome.snapshot.is_some());
    }

    #[tokio::test]
    async fn loop_escalates_on_stall_error_timeout_and_max_steps_with_trace() {
        // Stall: click replies with the identical page.
        let snap = snapshot(vec![node("e1@3", "button", "Next", true)]);
        let outcome = run(
            "go",
            6,
            None,
            move |_, _| async move { Ok(answers(0.05, "e1_3", Some(0.9))) },
            {
                let snap = snap.clone();
                move |call| {
                    let snap = snap.clone();
                    async move {
                        Ok(BrowserReply {
                            action: call.verb(),
                            said: Some("did nothing".into()),
                            changed: true,
                            snapshot: Some(snap),
                            ..Default::default()
                        })
                    }
                }
            },
        )
        .await;
        assert_eq!(outcome.reason, Some(EscalationReason::Stalled), "{outcome:?}");
        assert_eq!(outcome.trace.len(), 1);
        assert!(outcome.snapshot.is_some());

        // Browser error: the door refuses the click.
        let outcome = run(
            "go",
            6,
            None,
            move |_, _| async move { Ok(answers(0.05, "e1_3", Some(0.9))) },
            {
                let snap = snap.clone();
                move |call| {
                    let snap = snap.clone();
                    async move {
                        if call.action == "snapshot" {
                            Ok(BrowserReply {
                                action: "snapshot".into(),
                                snapshot: Some(snap),
                                ..Default::default()
                            })
                        } else {
                            Err("tab `tab-1` is taken over by the person".into())
                        }
                    }
                }
            },
        )
        .await;
        assert_eq!(outcome.reason, Some(EscalationReason::BrowserError), "{outcome:?}");
        assert!(outcome.explanation.contains("taken over"), "{}", outcome.explanation);
        assert!(outcome.snapshot.is_some());

        // Timeout/error: the decision wrapper fails.
        let outcome = run(
            "go",
            6,
            None,
            move |_, _| async move { Err(DecisionFailure::timeout()) },
            {
                let snap = snap.clone();
                move |_| {
                    let snap = snap.clone();
                    async move {
                        Ok(BrowserReply {
                            action: "snapshot".into(),
                            snapshot: Some(snap),
                            ..Default::default()
                        })
                    }
                }
            },
        )
        .await;
        assert_eq!(outcome.reason, Some(EscalationReason::Timeout), "{outcome:?}");
        assert!(outcome.snapshot.is_some());

        // Max steps: every click changes the page, but the cap is reached.
        let page = Arc::new(Mutex::new(snap.clone()));
        let outcome = run(
            "never finishes",
            2,
            None,
            move |_, _| async move { Ok(answers(0.05, "e1_3", Some(0.9))) },
            {
                let page = page.clone();
                move |call| {
                    let page = page.clone();
                    async move {
                        let mut now = page.lock().unwrap().clone();
                        if call.action != "snapshot" {
                            now = change_page(&now, &format!("{}", call.action));
                        }
                        *page.lock().unwrap() = now.clone();
                        Ok(BrowserReply {
                            action: call.verb(),
                            said: Some("changed".into()),
                            changed: true,
                            snapshot: Some(now),
                            ..Default::default()
                        })
                    }
                }
            },
        )
        .await;
        assert_eq!(outcome.reason, Some(EscalationReason::MaxSteps), "{outcome:?}");
        assert_eq!(outcome.trace.len(), 2);
        assert!(outcome.snapshot.is_some());
    }
}
