//! Who is asking: the authority a request arrived with.
//!
//! The engine serves three kinds of caller over the same [`crate::RpcService`]:
//!
//! - [`Caller::Local`]: this device's app or CLI, holding the full IPC token
//!   (`{data_dir}/ipc-token`), or an in-process client. Set by the transports
//!   that know it, never a default.
//! - [`Caller::Agent`]: a `zeron mcp` server the engine injected into an
//!   agent's run. `chat` is the chat the **run token** it presented was minted
//!   for ([`crate::ipc_auth::RunTokens`]); the shared agent token
//!   (`{data_dir}/ipc-token-agent`) names no chat at all, and `x-zeron-chat`
//!   is a claim the engine records and never trusts. It reaches only what the
//!   MCP tools need ([`crate::agent_allowed`]); nothing that grants power.
//! - [`Caller::Peer`]: another device, through the device-room relay
//!   ([`crate::peer_refused`] keeps decisions and credentials local).
//! - [`Caller::Unknown`]: nothing set one (a spawned task, a lost dispatch).
//!   It holds the least: it is not the person.
//!
//! The gates that matter are enforced by method at the transport guards
//! themselves (the WS server's agent guard, the relay's guard), so they
//! never depend on this value surviving a hop. This task-local exists for
//! finer checks and for the record: read it at dispatch entry, before any
//! `tokio::spawn` (a spawned task starts with no caller, i.e. `Unknown`).

use std::future::Future;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    /// Full-token local IPC (the app, the CLI) or an in-process client.
    Local,
    /// Local IPC with the agent-scoped token. `chat` is the chat the MCP
    /// server says it serves (`x-zeron-chat`): claimed, for the record only.
    Agent { chat: Option<String> },
    /// Another device through the device-room relay. The relay doesn't say
    /// which device yet, so `device` is `None` until it does.
    Peer { device: Option<String> },
    /// Nothing said who is asking: a `tokio::spawn`ed task, a dispatch that
    /// lost its caller. **Fail closed**: it is not the person, so a gate that
    /// asks "is this the app?" answers no. The in-process UI transport and the
    /// full-token WebSocket set [`Caller::Local`] themselves.
    Unknown,
}

impl Caller {
    pub fn is_local(&self) -> bool {
        matches!(self, Caller::Local)
    }

    /// Whether this is a request from something the engine did not name — a
    /// spawned task, a dispatch that lost its caller. It holds the least, not
    /// the most: a method that decides, signs or reaches another chat refuses
    /// it the way it refuses an agent ([`Self::is_local`] is false).
    pub fn is_unknown(&self) -> bool {
        matches!(self, Caller::Unknown)
    }

    /// `{chat}` / `{device}` for a record of who asked; `None` for the
    /// device's own app.
    pub fn record(&self) -> Option<serde_json::Value> {
        match self {
            Caller::Local => None,
            Caller::Agent { chat } => Some(serde_json::json!({ "agent": true, "chat": chat })),
            Caller::Peer { device } => Some(serde_json::json!({ "peer": true, "device": device })),
            Caller::Unknown => Some(serde_json::json!({ "unknown": true })),
        }
    }
}

tokio::task_local! {
    static CALLER: Caller;
}

/// The bot whose actor turn an agent call belongs to, when the run token named
/// one (issue #917): a room may have several bots in flight on the same chat,
/// and a call from one of their runs must resolve *that* actor, not whichever
/// happened to be delivered last.
tokio::task_local! {
    static ACTOR_BOT: Option<String>;
}

/// The caller of the request this task serves (`Unknown` when none was set:
/// a task spawned away from the dispatch that knew who asked is not the
/// person, and every gate that asks must say no).
pub fn caller() -> Caller {
    CALLER.try_with(Clone::clone).unwrap_or(Caller::Unknown)
}

/// Run `f` as `caller`.
pub async fn with_caller<F: Future>(caller: Caller, f: F) -> F::Output {
    CALLER.scope(caller, f).await
}

/// The actor bot this agent call speaks for, when the run token pinned one.
pub fn actor_bot() -> Option<String> {
    ACTOR_BOT.try_with(Clone::clone).ok().flatten()
}

/// Run `f` as `caller` with the actor bot its run token named.
pub async fn with_caller_actor<F: Future>(
    caller: Caller,
    actor: Option<String>,
    f: F,
) -> F::Output {
    ACTOR_BOT.scope(actor, CALLER.scope(caller, f)).await
}

/// Run `f` with an actor bot but the caller slot unchanged.
pub async fn with_actor_bot<F: Future>(actor: Option<String>, f: F) -> F::Output {
    ACTOR_BOT.scope(actor, f).await
}
