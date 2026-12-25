//! The browser's wire: what a caller asks a host's tabs, and what comes back
//! (issue #472).
//!
//! One shape for both ends of the local boundary: the engine (Crosspond MCP's
//! `browser` tool, [`zeron_rpc::methods::BROWSER`]) speaks [`BrowserCall`] and
//! the zgx host — the process that owns the `ui.web` controllers
//! (`apps/zgx/src/browser.rs`) — answers with [`BrowserReply`] or a
//! [`BrowserError`]. Nothing here names a controller, a platform page or a CDP
//! port: a caller acts on refs the host handed it, never on coordinates or
//! JavaScript.
//!
//! Two rules the types carry rather than the words around them:
//!
//! - **A snapshot is bounded.** [`Snapshot`] holds at most
//!   [`MAX_NODES`] nodes, each with a short ref, role, name and a few states,
//!   and the host says when it cut the tree ([`Snapshot::truncated`]). The walk
//!   itself is bounded separately by [`MAX_SCAN`] elements, so navigating past
//!   wrapper-heavy chrome does not spend the node budget on bare `div`/`span`
//!   containers; body text is a separate bounded channel ([`Snapshot::text`]).
//!   A page of a thousand links is a page of a thousand lines only if the host
//!   was asked for them.
//! - **A ref is its element's, not a selector's.** Frames, roles and names
//!   were read in the page the snapshot came from; a new snapshot keeps the
//!   ref of a node still there, and only a replaced document or a node that
//!   left (or changed) makes it stale. A stale ref is refused with its cause
//!   and the live generation, never quietly resolved to another element.

use serde::{Deserialize, Serialize};

/// The most nodes one snapshot carries, however large the page.
pub const MAX_NODES: usize = 400;
/// How many elements one snapshot scans before stopping, however few of them
/// are enumerated. Kept separate from [`MAX_NODES`] so wrapper-heavy pages are
/// not cut off before their real controls are reached.
pub const MAX_SCAN: u32 = 10_000;
/// The deepest a snapshot walks the page (the body is 0).
pub const MAX_DEPTH: u32 = 24;
/// The longest name, label or description a node carries (in characters).
pub const MAX_TEXT: usize = 200;
/// The longest body text [`Snapshot::text`] carries (in characters).
pub const MAX_PAGE_TEXT: usize = 8_000;
/// The default a `wait` waits, in milliseconds, and its longest.
pub const DEFAULT_WAIT_MS: u64 = 1_000;
pub const MAX_WAIT_MS: u64 = 10_000;
/// The default and longest a Decision Model `goal` fast loop may run, in
/// action steps (click/scroll/wait). The loop escalates to the main model when
/// it reaches the cap without finishing.
pub const DEFAULT_GOAL_STEPS: u32 = 6;
pub const MAX_GOAL_STEPS: u32 = 12;

/// One request, as a caller states it. Every field but the verb is optional so
/// one shape carries them all (the tool's `action` says which are read).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BrowserCall {
    /// The verb: one of [`ACTIONS`].
    pub action: String,
    /// The tab acted on: its `tab` id or page id. Absent: the caller's tab
    /// showing at the time, else the one it opened or reached last, else any
    /// showing or last-used tab in the window (see [`crate::Registry`]).
    pub tab: Option<String>,
    /// `open`: where to go first (an `http(s)` address).
    pub url: Option<String>,
    /// `open`: shown to the person as the tab's purpose (a short phrase).
    pub title: Option<String>,
    /// `login`: the service whose Vault account the person may choose
    /// (`mail`, `google`, `apple`, …). Metadata only: never a secret.
    pub service: Option<String>,
    /// `login`: the kind of field the person's Vault value will fill
    /// (`password`, `username`, `email`, `one-time-code`, default `password`).
    pub field_kind: Option<String>,
    /// `login`: the Vault connection the person approved for this fill. The
    /// engine, never the model, sets it after the person's choice.
    pub connection_id: Option<String>,
    /// A snapshot's ref (`click`, `fill`, `press`'s focus, `scroll`'s box).
    /// On the wire it is `ref`, the name a snapshot gives it.
    #[serde(rename = "ref")]
    pub ref_id: Option<String>,
    /// `fill`: the text typed into the field. A sensitive field refuses it
    /// (its value is the person's, never the model's).
    pub text: Option<String>,
    /// `fill`: clear the field before typing (default: true).
    pub clear: Option<bool>,
    /// `press`: `Enter`, `Tab`, `Escape`, `ArrowDown`, … (`Mod+…` for chords).
    pub key: Option<String>,
    /// `scroll`: `up`, `down`, `left`, `right` (default `down`).
    pub direction: Option<String>,
    /// `scroll`: how many `amount`s (default 3).
    pub times: Option<u32>,
    /// `scroll`: the distance one step moves, in CSS pixels (default 400).
    pub amount: Option<u32>,
    /// `wait`: how long to wait, in milliseconds (default
    /// [`DEFAULT_WAIT_MS`], at most [`MAX_WAIT_MS`]).
    pub timeout_ms: Option<u64>,
    /// `wait`: the text to wait for; with `ref_id`, the node to appear.
    /// Neither waits for the page to settle instead.
    pub text_as: Option<String>,
    /// `screenshot`: the longest side of the picture, in pixels.
    pub max_side: Option<u32>,
    /// `snapshot`: narrow the walk to one ref's subtree or a landmark name
    /// (`main`, `navigation`, or a tag such as `main`/`nav`). A ref is resolved
    /// to its page node; a landmark is matched by role or tag, never by script.
    pub scope: Option<String>,
    /// `snapshot`: only nodes whose ARIA role (or element name) is this
    /// (case-insensitive).
    pub role: Option<String>,
    /// `snapshot`: only nodes whose name contains this text
    /// (case-insensitive).
    pub name_contains: Option<String>,
    /// An act or a navigation: also answer with a fresh snapshot, in the same
    /// reply (default: false). The snapshot after an act is what a caller
    /// would otherwise ask for as a second call.
    pub include_snapshot: Option<bool>,
    /// `goal`: what the Decision Model fast loop should accomplish on the
    /// page (default: none; `goal` needs it).
    pub goal: Option<String>,
    /// `goal`: the most click/scroll/wait steps before escalating (default
    /// [`DEFAULT_GOAL_STEPS`], at most [`MAX_GOAL_STEPS`]).
    pub max_steps: Option<u32>,
}

impl BrowserCall {
    /// The verb, trimmed and lowercased.
    pub fn verb(&self) -> String {
        self.action.trim().to_ascii_lowercase()
    }

    /// The ref, trimmed (`None` for none or empty).
    pub fn reference(&self) -> Option<&str> {
        self.ref_id.as_deref().map(str::trim).filter(|r| !r.is_empty())
    }

    /// The wait, bounded.
    pub fn wait_ms(&self) -> u64 {
        self.timeout_ms.unwrap_or(DEFAULT_WAIT_MS).min(MAX_WAIT_MS)
    }

    /// The goal text, trimmed (`None` for none or empty).
    pub fn goal_text(&self) -> Option<&str> {
        self.goal.as_deref().map(str::trim).filter(|goal| !goal.is_empty())
    }

    /// The fast loop's step cap, bounded (zero uses the default).
    pub fn step_cap(&self) -> u32 {
        self.max_steps
            .filter(|steps| *steps > 0)
            .unwrap_or(DEFAULT_GOAL_STEPS)
            .min(MAX_GOAL_STEPS)
    }
}

/// Where a tab's page is, and whose it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabInfo {
    /// The host's id for it (`tab-3`), which every call names.
    pub id: String,
    /// The page's own id in the app (`bot-<owner>-<n>`), when the host has
    /// one: what a viewer mounts, and what the panel's browser tab carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web: Option<String>,
    /// The chat that opened it, or `person` for a tab the person opened.
    pub owner: String,
    /// What it was opened for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Its address now.
    pub url: String,
    /// The page's title, as the page says it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_title: Option<String>,
    /// Whether the page is still loading.
    pub loading: bool,
    /// Whether a person has taken it over: calls that act on the page are
    /// then refused, and only the person's own hands reach it.
    pub taken_over: bool,
    /// Whether the tab shows in the app's panel (a person can watch it).
    pub visible: bool,
}

/// One node of a snapshot: what it is, what it says, and the ref that acts on
/// it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Node {
    /// The ref (`e12@3`: the page's `e12` in its document's generation),
    /// valid while the element it names is in the page. Another snapshot
    /// keeps it; a replaced document gives it a new generation, and the old
    /// one names no node even when the page hands out the same number again.
    #[serde(rename = "ref", alias = "reference")]
    pub reference: String,
    /// The ARIA role (`button`, `textbox`, `link`), else the element's name.
    pub role: String,
    /// What a person reads (its name, label, text or placeholder).
    pub name: String,
    /// `checked`, `expanded`, `disabled`, `selected`, `required`, `password`:
    /// the states the semantics carry.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<String>,
    /// An input's kind (`email`, `search`, `password`), else nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Whether acting on it needs the person (it asks for or carries a
    /// password, a payment, a one-time code or a confirmation).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sensitive: bool,
    /// Whether the element's box intersected the viewport when it was read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_view: bool,
    /// Its depth from the page body (the body's children are 1).
    pub depth: u32,
}

/// A bounded reading of a page, and what the host cut.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// The tab it was taken from.
    pub tab: String,
    /// The live ref generation: every ref in this snapshot is this one's.
    pub generation: u64,
    /// The page's own document generation when it was read
    /// (`window.__zeronBrowser.generation`): a replaced document bumps it,
    /// and an act at a ref of an older one is stale.
    #[serde(default)]
    pub page_generation: u64,
    /// Its address and title at the moment it was read.
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The nodes, viewport-first then depth first in the page's order.
    pub nodes: Vec<Node>,
    /// Readable body text, viewport first and bounded to [`MAX_PAGE_TEXT`].
    /// Separate from `nodes`; a sensitive field's value is never included.
    #[serde(default)]
    pub text: String,
    /// Whether elements, nodes or text were left out (`MAX_NODES`, `MAX_SCAN`,
    /// `MAX_DEPTH`, or the text limit).
    pub truncated: bool,
    /// How many elements the walk scanned before stopping (at most [`MAX_SCAN`]).
    #[serde(default)]
    pub scanned: u32,
    /// How many elements matched the snapshot's filters before the
    /// [`MAX_NODES`] cap.
    #[serde(default)]
    pub matched: u32,
    /// How many listed nodes were inside the viewport.
    #[serde(default)]
    pub in_view: u32,
    /// How many listed nodes were outside the viewport.
    #[serde(default)]
    pub outside_view: u32,
    /// When truncated, what was cut and how to narrow the next snapshot
    /// (`scope`, `role`, `nameContains`, or scrolling).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// A Vault account the person may choose for a login request. Only the
/// non-secret label and optional username/email are present.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginAccount {
    pub connection_id: String,
    #[serde(default)]
    pub service: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default)]
    pub available: bool,
}

/// A login request from an inline browser tab. It is metadata only: the
/// trusted approval screen shows the target origin, service and selectable
/// Vault accounts, never a secret value. The engine never lets a page or a
/// plugin proxy this approval.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserLoginRequest {
    pub request_id: String,
    pub tab_id: String,
    pub generation: u64,
    pub origin: String,
    #[serde(default)]
    pub service: String,
    #[serde(rename = "ref", alias = "targetRef")]
    pub target_ref: String,
    pub field_kind: String,
    #[serde(default)]
    pub accounts: Vec<LoginAccount>,
    #[serde(default)]
    pub expires_at: i64,
}

/// How long a one-time browser handoff stays valid.
pub const HANDOFF_TTL_MS: i64 = 60_000;

/// The dedicated host-only message that carries a one-time Vault value into
/// an approved browser field (§5.4).
///
/// It is deliberately not part of [`BrowserCall`] and never appears in a
/// [`BrowserReply`], a snapshot, a browser tool argument or result, browser
/// logs, `browser-host.json`, or chat documents. It crosses only the
/// loopback door's handoff message after the person approved the request in a
/// trusted screen. The host fills the target field and never reads the value
/// back; only `succeeded` or `cancelled` comes back.
#[derive(Clone, PartialEq, Eq)]
pub struct BrowserSecretHandoff {
    pub request_id: String,
    pub tab_id: String,
    pub generation: u64,
    pub origin: String,
    pub target_ref: String,
    pub field_kind: String,
    pub nonce: String,
    pub expires_at: i64,
    pub value: String,
}

impl std::fmt::Debug for BrowserSecretHandoff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserSecretHandoff")
            .field("request_id", &self.request_id)
            .field("tab_id", &self.tab_id)
            .field("generation", &self.generation)
            .field("origin", &self.origin)
            .field("target_ref", &self.target_ref)
            .field("field_kind", &self.field_kind)
            .field("nonce", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("value", &"<redacted>")
            .finish()
    }
}

impl Serialize for BrowserSecretHandoff {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut state = serializer.serialize_struct("BrowserSecretHandoff", 9)?;
        state.serialize_field("requestId", &self.request_id)?;
        state.serialize_field("tabId", &self.tab_id)?;
        state.serialize_field("generation", &self.generation)?;
        state.serialize_field("origin", &self.origin)?;
        state.serialize_field("targetRef", &self.target_ref)?;
        state.serialize_field("fieldKind", &self.field_kind)?;
        state.serialize_field("nonce", &self.nonce)?;
        state.serialize_field("expiresAt", &self.expires_at)?;
        state.serialize_field("value", &self.value)?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for BrowserSecretHandoff {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            request_id: String,
            tab_id: String,
            #[serde(default)]
            generation: u64,
            origin: String,
            #[serde(rename = "targetRef", alias = "ref")]
            target_ref: String,
            #[serde(default)]
            field_kind: String,
            nonce: String,
            #[serde(default)]
            expires_at: i64,
            value: String,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            request_id: wire.request_id,
            tab_id: wire.tab_id,
            generation: wire.generation,
            origin: wire.origin,
            target_ref: wire.target_ref,
            field_kind: wire.field_kind,
            nonce: wire.nonce,
            expires_at: wire.expires_at,
            value: wire.value,
        })
    }
}

/// What the app answers to a handoff: only whether it filled the field or
/// the fill was cancelled. Never a value, and never a field's content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserHandoffOutcome {
    Succeeded,
    Cancelled,
}

/// One host action's answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BrowserReply {
    /// The verb answered.
    pub action: String,
    /// Every tab the window holds, for `list` and as context for every answer.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tabs: Vec<TabInfo>,
    /// The tab the answer is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabInfo>,
    /// A snapshot's nodes (`snapshot`, or a fresh one an act asked for with
    /// `includeSnapshot`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Snapshot>,
    /// `login`: metadata for the person's trusted approval screen. It names
    /// the target origin, service, field and selectable Vault accounts; it
    /// never carries a secret value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login: Option<BrowserLoginRequest>,
    /// What happened, in one line ("clicked e12", "waited 400 ms").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    /// Whether the page may have moved as a result (`click`, `fill`,
    /// `press`): true says look at what is there now, not that the refs are
    /// retired. A snapshot is what shows the change; `includeSnapshot` asks
    /// for it in this reply.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changed: bool,
    /// A screenshot's PNG, base64 (`screenshot`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub png: Option<String>,
    /// Its size, for the words around it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// Why a call was refused: the words a caller reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BrowserError {
    /// No tab of that name is in the window.
    #[serde(rename_all = "camelCase")]
    NoSuchTab { tab: String },
    /// A ref that no longer names a node: its document was replaced, it left
    /// the page, or the element it named changed enough that acting on it
    /// would be a guess. `current_generation` is the live generation, which a
    /// new snapshot's refs carry (`e12@<current_generation>`).
    #[serde(rename_all = "camelCase")]
    StaleRef {
        reference: String,
        cause: StaleCause,
        current_generation: u64,
    },
    /// A ref no snapshot ever handed out.
    #[serde(rename_all = "camelCase")]
    UnknownRef { reference: String },
    /// A node a person must touch: a password, a payment, a confirmation.
    #[serde(rename_all = "camelCase")]
    Sensitive { reference: String, why: String },
    /// A person took the tab over: their hands are on it.
    #[serde(rename_all = "camelCase")]
    TakenOver { tab: String },
    /// The tab's page is not there (never loaded, or closed by the person).
    #[serde(rename_all = "camelCase")]
    NoPage { tab: String },
    /// The host refuses the whole call: why, in its own words.
    #[serde(rename_all = "camelCase")]
    Refused { why: String },
}

impl std::fmt::Display for BrowserError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSuchTab { tab } => {
                write!(f, "no tab `{tab}` in the window: list the tabs, or open one")
            }
            Self::StaleRef { reference, cause, current_generation } => write!(
                f,
                "ref `{reference}` is stale: {}. The live generation is {current_generation} (`e12@{current_generation}`): take a new snapshot and use its refs, once",
                cause.words()
            ),
            Self::UnknownRef { reference } => {
                write!(f, "ref `{reference}` is not one this tab's snapshot gave")
            }
            Self::Sensitive { reference, why } => write!(
                f,
                "`{reference}` is a person's to do ({why}): ask the person in the chat, and do not read its value"
            ),
            Self::TakenOver { tab } => write!(
                f,
                "tab `{tab}` is taken over by the person: they are using it, and this call would fight them"
            ),
            Self::NoPage { tab } => write!(
                f,
                "tab `{tab}` has no page showing: open or navigate it first"
            ),
            Self::Refused { why } => f.write_str(why),
        }
    }
}

impl std::error::Error for BrowserError {}

/// Why a ref is stale: the page replaced its document, the node left it, or
/// the node at that ref no longer says what the snapshot read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StaleCause {
    /// The page loaded another document (a navigation, a reload, a frame's
    /// document swap): every ref of the old one is gone.
    DocumentChanged,
    /// The element the ref named is no longer in the page.
    NodeRemoved,
    /// The element is there, but its role or name is not the one the snapshot
    /// read: acting would guess what the caller meant.
    NodeChanged,
}

impl StaleCause {
    fn words(self) -> &'static str {
        match self {
            Self::DocumentChanged => "the page loaded another document",
            Self::NodeRemoved => "the element it named left the page",
            Self::NodeChanged => "the element it named changed",
        }
    }
}

/// The verb names, in the order a caller reads them.
pub const ACTIONS: &[&str] = &[
    "list", "open", "close", "navigate", "snapshot", "click", "fill", "press", "scroll",
    "wait", "back", "forward", "reload", "screenshot", "status", "goal", "login", "autofill",
];

/// Whether `action` names a verb [`ACTIONS`] holds.
pub fn is_action(action: &str) -> bool {
    ACTIONS.contains(&action)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A snapshot's `states` and `sensitive` are left out when they are empty
    /// and false (they say nothing then), and a reader must still get a node
    /// back: the door parses every answer it is handed.
    #[test]
    fn a_node_that_omits_its_empty_states_reads_back() {
        let node = Node {
            reference: "e1".into(),
            role: "heading".into(),
            name: "Example Domain".into(),
            depth: 1,
            ..Default::default()
        };
        let json = serde_json::to_string(&node).expect("a node is JSON");
        assert!(!json.contains("\"states\""), "an empty states list is left out: {json}");
        assert!(!json.contains("\"sensitive\""), "a false sensitive flag is left out: {json}");

        let read: Node = serde_json::from_str(&json).expect("a node with omitted fields reads back");
        assert_eq!(read, node);
    }

    #[test]
    fn a_reply_with_a_plain_snapshot_reads_back() {
        let reply = BrowserReply {
            action: "snapshot".into(),
            snapshot: Some(Snapshot {
                tab: "tab-1".into(),
                generation: 7,
                page_generation: 7,
                url: "https://example.com/".into(),
                title: Some("Example Domain".into()),
                nodes: vec![Node {
                    reference: "e1".into(),
                    role: "heading".into(),
                    name: "Example Domain".into(),
                    in_view: true,
                    depth: 1,
                    ..Default::default()
                }],
                text: "Example Domain".into(),
                truncated: false,
                scanned: 2,
                matched: 1,
                in_view: 1,
                outside_view: 0,
                hint: None,
            }),
            ..Default::default()
        };
        let json = serde_json::to_string(&reply).expect("a reply is JSON");
        let read: BrowserReply = serde_json::from_str(&json).expect("a reply reads back");
        assert_eq!(read, reply);
    }
}
