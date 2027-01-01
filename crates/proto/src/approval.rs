//! Structured input/approval requests and their durable ledger rows
//! (issue #745).
//!
//! A request used to be recognised as an approval by matching its header and
//! options (`Approve…`, `Yes`/`No`). That guessing is gone: every request
//! carries a structured [`UserInputKind`], the metadata of what it is about,
//! and whether only a person may answer it. The engine's durable ledger keeps
//! the row that outlives the run, and the transcript's `MessagePart::Input`
//! is its display projection.

use serde::{Deserialize, Serialize};

/// What a request asks of the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserInputKind {
    /// An ordinary question from an agent.
    #[default]
    Question,
    /// Permission to run a command, edit files, or use a tool.
    Approval,
    /// A `confirm` workflow's last word (the person approves or sends it back).
    WorkflowConfirm,
    /// A judged stage's escalated verdict: the reviewer could not decide.
    WorkflowEscalate,
    /// A person's authorisation to force-advance a stuck run (issue #638).
    WorkflowForceAdvance,
    /// A secret typed by the person into a Vault card (docs/design/vault.md):
    /// the host writes it straight into the Local Vault and returns only the
    /// created `vault_secret_ref`. Never an approval, never answered by a bot.
    VaultSecret,
    /// A command the person authorises to run once with administrator
    /// privileges: the host asks for the password in a masked card, hands it
    /// straight to its one-shot sudo executor in memory, and returns only the
    /// command's exit status and output. Never stored in the Vault, never an
    /// approval, never answered by a bot.
    PrivilegedCommand,
    /// A kind written by a newer engine this build does not know: never
    /// treated as an approval.
    #[serde(other)]
    Unknown,
}

impl UserInputKind {
    /// Whether this request is an approval (a yes/no or approve/deny decision),
    /// rather than an open question. Read only from the structured kind —
    /// never from a header or an option label.
    pub fn is_approval(self) -> bool {
        matches!(
            self,
            UserInputKind::Approval
                | UserInputKind::WorkflowConfirm
                | UserInputKind::WorkflowEscalate
                | UserInputKind::WorkflowForceAdvance
        )
    }

    /// Whether a request of this kind defaults to requiring a human answer.
    pub fn requires_human_by_default(self) -> bool {
        self.is_approval()
            || matches!(self, UserInputKind::VaultSecret | UserInputKind::PrivilegedCommand)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            UserInputKind::Question => "question",
            UserInputKind::Approval => "approval",
            UserInputKind::WorkflowConfirm => "workflow_confirm",
            UserInputKind::WorkflowEscalate => "workflow_escalate",
            UserInputKind::WorkflowForceAdvance => "workflow_force_advance",
            UserInputKind::VaultSecret => "vault_secret",
            UserInputKind::PrivilegedCommand => "privileged_command",
            UserInputKind::Unknown => "unknown",
        }
    }
}

/// A resource a request is about: a tool call, a command, a file, or a
/// workflow run/stage/verdict.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InputTarget {
    /// `command`, `file`, `tool`, `workflow-run`, `workflow-stage`, …
    pub kind: Option<String>,
    /// The target's own identifier (a command string, path, tool name, run id).
    pub id: Option<String>,
    /// What to show a person when `id` is not readable on its own.
    pub label: Option<String>,
}

impl InputTarget {
    pub fn new(kind: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            kind: Some(kind.into()),
            id: Some(id.into()),
            label: None,
        }
    }
}

/// One action a request offers. `decision` is the stable word the ledger and
/// the consumer understand (`approve`, `deny`, `answer`, `advance`, `loop_back`,
/// `escalate`, `force_advance`, …); `label` is what a UI shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputAction {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
}

impl InputAction {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        decision: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            decision: Some(decision.into()),
        }
    }
}

/// Structured metadata carried by a request (and on each question of the
/// request, so a transcript part alone is enough to render it).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InputRequestMetadata {
    /// The chat that issued the request (a run's chat, a child thread, …).
    pub source_chat_id: Option<String>,
    /// The run that issued it, when one did.
    pub source_run_id: Option<String>,
    /// The bot that issued it, when one did.
    pub source_bot_id: Option<String>,
    /// The parent conversation the request belongs under, when any.
    pub parent_chat_id: Option<String>,
    /// What the request is about.
    pub target: Option<InputTarget>,
    /// Why it is asked, in words.
    pub reason: Option<String>,
    /// Whether only a person may answer it. The engine enforces this on the
    /// ledger; a UI hiding controls is not the boundary.
    pub requires_human: bool,
    /// Epoch millis after which a pending request expires.
    pub expires_at: Option<i64>,
    /// The consumer's own return address (e.g. workflow run id and stage).
    pub consumer: Option<serde_json::Value>,
    /// Display title for an approval card ("Run this command?").
    pub title: Option<String>,
    /// The command or other subject shown in its own face.
    pub command: Option<String>,
    /// The working folder the request applies in, when known.
    pub cwd: Option<String>,
    /// Actions offered, in display order (not fixed to Yes/No).
    pub actions: Vec<InputAction>,
    /// For a Vault card: the service the secret is for (e.g. `openai`).
    pub vault_service: Option<String>,
    /// For a Vault card: `api_key`, `password`, `oauth_bundle`, ….
    pub vault_kind: Option<String>,
    /// For a Vault card: the human-readable label the Vault list shows.
    pub vault_label: Option<String>,
}

impl InputRequestMetadata {
    pub fn requires_human_for(kind: UserInputKind) -> bool {
        kind.requires_human_by_default()
    }
}

/// A request's durable state. The transcript part's `resolved`/`answers` is
/// kept in step with this state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InputRequestStatus {
    #[default]
    Pending,
    Approved,
    Denied,
    Answered,
    Expired,
    Cancelled,
}

impl InputRequestStatus {
    pub fn is_pending(self) -> bool {
        self == InputRequestStatus::Pending
    }

    pub fn is_resolved(self) -> bool {
        !self.is_pending()
    }

    pub fn as_str(self) -> &'static str {
        match self {
            InputRequestStatus::Pending => "pending",
            InputRequestStatus::Approved => "approved",
            InputRequestStatus::Denied => "denied",
            InputRequestStatus::Answered => "answered",
            InputRequestStatus::Expired => "expired",
            InputRequestStatus::Cancelled => "cancelled",
        }
    }
}

/// Who answered a request. Recorded on the ledger row so a person's answer is
/// distinguishable from an agent's, and a requester's own answer is visible
/// (and refused) structurally.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InputActor {
    /// `human`, `agent`, `peer`, `system`, …
    pub kind: String,
    /// The chat the actor speaks for, when it is an agent.
    pub chat_id: Option<String>,
    /// The device/client the answer came from.
    pub device_id: Option<String>,
    /// A finer client tag (`app`, `mcp`, `plugin`, …).
    pub client: Option<String>,
}

impl InputActor {
    pub fn human(device_id: Option<String>, client: impl Into<String>) -> Self {
        Self {
            kind: "human".into(),
            chat_id: None,
            device_id,
            client: Some(client.into()),
        }
    }

    pub fn agent(chat_id: Option<String>) -> Self {
        Self {
            kind: "agent".into(),
            chat_id,
            device_id: None,
            client: Some("agent".into()),
        }
    }

    pub fn system() -> Self {
        Self {
            kind: "system".into(),
            chat_id: None,
            device_id: None,
            client: Some("engine".into()),
        }
    }

    pub fn unknown() -> Self {
        Self {
            kind: "unknown".into(),
            chat_id: None,
            device_id: None,
            client: None,
        }
    }

    pub fn is_human(&self) -> bool {
        matches!(self.kind.as_str(), "human" | "peer")
    }
}

/// A `RespondInput` may ask the engine to remember an "Always allow" grant for
/// a matching kind/target in the future. The engine accepts this only from a
/// human caller, bounds its scope and expiry, and records it as revocable.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InputGrantSpec {
    /// Whether the grant is requested (`always`/`once`). Only `always` writes
    /// a grant; the default is a one-off answer.
    pub scope: Option<String>,
    /// An explicit target key to match; default is the request's own target.
    pub target_key: Option<String>,
    /// Explicit expiry (epoch millis); the engine applies a bounded default.
    pub expires_at: Option<i64>,
}

impl InputGrantSpec {
    pub fn is_always(&self) -> bool {
        self.scope
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("always"))
    }
}

/// A durable "Always allow" grant. `kind` + `target_key` is what a later
/// request must match; `chat_id`/`bot_id` narrow it when set; `expires_at`
/// bounds it; `revoked_at` makes revocation an auditable state, not deletion.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InputGrant {
    pub id: String,
    pub kind: UserInputKind,
    /// The target key this grant covers (command string, tool name, file path…).
    pub target_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    pub created_by: InputActor,
    pub created_at: i64,
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<i64>,
}

impl InputGrant {
    pub fn is_active(&self, now_ms: i64) -> bool {
        self.revoked_at.is_none() && self.expires_at > now_ms
    }
}

/// One durable request row in the approval ledger. Unlike a run's in-memory
/// resolver this survives the run ending and the engine restarting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputRequestRecord {
    pub id: String,
    /// The chat that owns the request's transcript card / ledger entry.
    pub chat_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    pub kind: UserInputKind,
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub questions: Vec<crate::UserInputQuestion>,
    #[serde(default)]
    pub metadata: InputRequestMetadata,
    #[serde(default)]
    pub requires_human: bool,
    #[serde(default)]
    pub status: InputRequestStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<Vec<crate::UserInputAnswer>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<InputActor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<i64>,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UserInputQuestion;

    #[test]
    fn approval_is_decided_by_kind_never_header_or_options() {
        let legacy: UserInputQuestion = serde_json::from_value(serde_json::json!({
            "id": "q",
            "header": "Approve command",
            "question": "Run `x`?",
            "options": ["Yes", "No"]
        }))
        .unwrap();
        assert_eq!(legacy.kind, UserInputKind::Question);
        assert!(!crate::is_approval(std::slice::from_ref(&legacy)));
        assert!(!legacy.requires_human());

        let structured: UserInputQuestion = serde_json::from_value(serde_json::json!({
            "id": "q",
            "header": "Whatever",
            "question": "Finish?",
            "options": ["Ship it", "Keep it"],
            "kind": "workflow_confirm",
            "metadata": { "requiresHuman": true, "reason": "confirm gate" }
        }))
        .unwrap();
        assert_eq!(structured.kind, UserInputKind::WorkflowConfirm);
        assert!(structured.kind.is_approval());
        assert!(crate::is_approval(std::slice::from_ref(&structured)));
        assert!(structured.requires_human());
        let round: UserInputQuestion =
            serde_json::from_value(serde_json::to_value(&structured).unwrap()).unwrap();
        assert_eq!(round, structured);
    }

    #[test]
    fn unknown_future_kind_never_reads_as_an_approval() {
        let future: UserInputQuestion = serde_json::from_value(serde_json::json!({
            "id": "q",
            "header": "Approve future",
            "question": "?",
            "options": ["Yes", "No"],
            "kind": "some_new_kind"
        }))
        .unwrap();
        assert_eq!(future.kind, UserInputKind::Unknown);
        assert!(!crate::is_approval(std::slice::from_ref(&future)));
    }

    #[test]
    fn actions_are_not_fixed_to_yes_no() {
        assert!(InputAction::new("ship", "Ship it", "approve").label == "Ship it");
        assert!(InputRequestStatus::Pending.is_pending());
        assert!(InputRequestStatus::Denied.is_resolved());
    }
}
