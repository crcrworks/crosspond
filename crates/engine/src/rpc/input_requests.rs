//! Engine RPC surface for the durable input/approval ledger and "Always
//! allow" grants (issue #745).

use serde_json::json;
use zeron_proto::{InputActor, InputGrantSpec, InputRequestStatus, UserInputAnswer};
use zeron_rpc::{Caller, RpcError, RpcReply};

use super::EngineRpc;

/// The actor a call arrives as, recorded on the ledger row. Local/peer callers
/// are the person's devices; an agent token names only its own chat.
pub(super) fn actor_from_caller(device_id: &str) -> InputActor {
    match zeron_rpc::caller() {
        Caller::Local => InputActor::human(Some(device_id.to_string()), "app"),
        Caller::Peer { device } => InputActor::human(device, "peer"),
        Caller::Agent { chat } => {
            let mut actor = InputActor::agent(chat);
            actor.client = Some("mcp".into());
            actor
        }
        Caller::Unknown => InputActor::unknown(),
    }
}

impl EngineRpc {
    pub(super) fn list_input_requests(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            descendants: Option<bool>,
            #[serde(default)]
            include_resolved: bool,
        }
        let p: Params = super::parse_params(params)?;
        // An agent sees its own conversation's subtree, never another's.
        let (chat_id, descendants) = match zeron_rpc::caller() {
            Caller::Agent { chat } => {
                let Some(chat) = chat else {
                    return Err(RpcError::Failed(
                        "this agent's connection names no chat: it reaches no chat's pending \
                         input requests"
                            .into(),
                    ));
                };
                (Some(chat), true)
            }
            _ => (p.chat_id, p.descendants.unwrap_or(true)),
        };
        let requests = self
            .doc_host
            .list_input_requests(chat_id.as_deref(), descendants, p.include_resolved)
            .map_err(|err| RpcError::Failed(err.to_string()))?;
        let now = crate::now_ms();
        let pending = requests.iter().filter(|r| r.status.is_pending()).count();
        let approvals = requests
            .iter()
            .filter(|r| r.status.is_pending() && r.kind.is_approval())
            .count();
        let questions = pending.saturating_sub(approvals);
        let _ = now;
        RpcReply::value(&json!({
            "requests": requests,
            "pending": pending,
            "approvals": approvals,
            "questions": questions,
        }))
    }

    pub(super) async fn respond_input_rpc(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            chat_id: String,
            request_id: String,
            #[serde(default)]
            answers: Vec<UserInputAnswer>,
            #[serde(default)]
            grant: Option<InputGrantSpec>,
        }
        let p: Params = super::parse_params(params)?;
        let actor = actor_from_caller(self.doc_host.device_id());
        let command_id = self
            .doc_host
            .queue_command_with_transfers(
                &p.chat_id,
                zeron_doc::SessionCommandPayload::RespondInput {
                    request_id: p.request_id,
                    answers: p.answers,
                    actor: Some(actor),
                    grant: p.grant,
                },
                Vec::new(),
            )
            .map_err(|err| RpcError::Failed(err.to_string()))?;
        self.await_command(&p.chat_id, &command_id).await;
        RpcReply::value(&json!({ "commandId": command_id }))
    }

    pub(super) fn cancel_input_request(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            request_id: String,
        }
        let p: Params = super::parse_params(params)?;
        let ledger = self
            .doc_host
            .input_ledger()
            .ok_or_else(|| RpcError::Failed("the input ledger is not wired here".into()))?;
        let actor = actor_from_caller(self.doc_host.device_id());
        let row = ledger
            .cancel(&p.request_id, actor, crate::now_ms())
            .map_err(|err| RpcError::Failed(err.to_string()))?;
        // Close the transcript card and release a live waiting run, so cancel
        // really means "the run/consumer no longer waits on it".
        let _ = self.doc_host.resolve_input_part(&row.chat_id, &row.id, &[]);
        let _ = self.sessions.cancel_pending_input(&row.chat_id, &row.id);
        RpcReply::value(&json!({ "request": row }))
    }

    pub(super) fn list_input_grants(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            active: bool,
        }
        let p: Params = super::parse_params(params)?;
        let Some(ledger) = self.doc_host.input_ledger() else {
            return RpcReply::value(&json!({ "grants": [] }));
        };
        let now = crate::now_ms();
        let grants = if p.active {
            ledger.active_grants(now)
        } else {
            ledger.grants(now)
        }
        .map_err(|err| RpcError::Failed(err.to_string()))?;
        RpcReply::value(&json!({ "grants": grants }))
    }

    pub(super) fn revoke_input_grant(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            id: String,
        }
        let p: Params = super::parse_params(params)?;
        let ledger = self
            .doc_host
            .input_ledger()
            .ok_or_else(|| RpcError::Failed("the input ledger is not wired here".into()))?;
        let grant = ledger
            .revoke_grant(&p.id, crate::now_ms())
            .map_err(|err| RpcError::Failed(err.to_string()))?;
        RpcReply::value(&json!({ "grant": grant }))
    }
}

/// The verdict word a resolved workflow card asks the workflow ledger to
/// record. Exposed for tests and the doc host's consumer hook.
pub fn workflow_verdict_for(
    kind: zeron_proto::UserInputKind,
    status: InputRequestStatus,
    answers: &[UserInputAnswer],
) -> Option<&'static str> {
    if !matches!(
        kind,
        zeron_proto::UserInputKind::WorkflowConfirm
            | zeron_proto::UserInputKind::WorkflowEscalate
            | zeron_proto::UserInputKind::WorkflowForceAdvance
    ) {
        return None;
    }
    let labels: Vec<String> = answers
        .iter()
        .flat_map(|a| a.labels.iter())
        .map(|l| l.trim().to_ascii_lowercase())
        .collect();
    if labels
        .iter()
        .any(|l| matches!(l.as_str(), "escalate" | "escalation"))
    {
        return Some("escalate");
    }
    if labels
        .iter()
        .any(|l| matches!(l.as_str(), "loopback" | "loop_back" | "no" | "deny"))
        || status == InputRequestStatus::Denied
    {
        return Some("loopBack");
    }
    if labels
        .iter()
        .any(|l| matches!(l.as_str(), "advance" | "yes" | "allow" | "approve"))
        || status == InputRequestStatus::Approved
    {
        return Some("advance");
    }
    None
}
