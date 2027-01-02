//! zeron-rpc — the typed control plane (UiRpc / ControlRpc) over WebSocket + in-memory
//! transports, plus the device-room relay transport ({s,k,to,from} frames — [`device_room`]).
//!
//! Framing: ndjson envelopes, one JSON object per WebSocket text message (or per line on
//! byte transports), matching the shape of zeron's Effect RPC without the Effect runtime:
//!
//! - client → server: `{id, method, params}` to invoke, `{id, cancel: true}` to stop a stream;
//! - server → client: `{id, ok}` / `{id, err}` for unary calls,
//!   `{id, item}`* then `{id, done: true}` (or `{id, err}`) for streams.
//!
//! The server dispatches into an [`RpcService`]; the [`RpcClient`] offers `call` and
//! `subscribe`. Both ends run over any pair of string channels, so the in-memory transport
//! ([`memory_client`]) exercises the exact same code path as the WebSocket one.

use std::sync::Arc;

use async_trait::async_trait;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};

mod caller;
mod client;
pub mod device_room;
pub mod ipc_auth;
mod server;
mod ws;

pub use caller::{Caller, caller, with_caller};
pub use client::{RpcClient, RpcSubscription, connect_ipc, connect_ipc_as_agent, connect_ws};
pub use device_room::{
    CallerProof, CallerProofFn, DeviceFrameHeader, DeviceLink, HostRelay, HostRelayConfig,
    LinkCache, LinkCacheConfig, NudgeHandler, PeerLiveness, PeerLivenessProbe, StaticToken,
    TokenError, TokenSource, caller_proof_message, decode_device_frame, device_room_ws_url,
    direct_device_ws_url, direct_peer_handler, encode_device_frame, is_liveness_probe,
    serve_peer_frames,
};
pub use server::{
    agent_service, serve_connection, serve_connection_as, serve_ws_listener,
    serve_ws_listener_scoped,
};

/// RPC method names — single source of truth for both ends.
/// Full surface: docs/research/feature-inventory.md §2.
pub mod methods {
    pub const VOICE_CAPABILITIES_V2: &str = "VoiceCapabilitiesV2";
    pub const PREPARE_VOICE_V2: &str = "PrepareVoiceV2";
    pub const OWN_VOICE_V2: &str = "OwnVoiceV2";
    pub const NEGOTIATE_VOICE_V2: &str = "NegotiateVoiceV2";
    pub const CONFIRM_VOICE_MEDIA_V2: &str = "ConfirmVoiceMediaV2";
    pub const REPORT_VOICE_MEDIA_V2: &str = "ReportVoiceMediaV2";
    pub const STOP_VOICE_V2: &str = "StopVoiceV2";
    pub const CANCEL_VOICE_ATTEMPT_V2: &str = "CancelVoiceAttemptV2";
    pub const WATCH_PREVIEWS: &str = "WatchPreviews";
    pub const LIST_HARNESSES: &str = "ListHarnesses";
    pub const CANCEL_INSTALL: &str = "CancelInstall";
    pub const INSTALL_HARNESS: &str = "InstallHarness";
    /// The ACP registry's agents as the target device sees them (`{refresh?}`
    /// → `{agents, fetchedAt, offline, platform}`), and adding (or
    /// updating) and removing one there (`{id}`).
    pub const LIST_ACP_REGISTRY: &str = "ListAcpRegistry";
    pub const ADD_ACP_AGENT: &str = "AddAcpAgent";
    pub const REMOVE_ACP_AGENT: &str = "RemoveAcpAgent";
    /// An added agent's own environment on the target device (`{id}` →
    /// `{env}`, `KEY=VALUE` a line; set with `{id, env}`): kept there,
    /// owner-only, never synced.
    pub const GET_ACP_AGENT_ENV: &str = "GetAcpAgentEnv";
    pub const SET_ACP_AGENT_ENV: &str = "SetAcpAgentEnv";
    /// An added agent's sign-in on the target device, asked of it without
    /// signing in (`{id, refresh?}` → `{signedIn, account?, canSignOut,
    /// methods}`), and signing it out there (`{id}`, ACP's `logout`).
    pub const GET_ACP_AGENT_SIGN_IN: &str = "GetAcpAgentSignIn";
    pub const SIGN_OUT_ACP_AGENT: &str = "SignOutAcpAgent";
    /// One variable of an added agent's own environment on the target device
    /// (`{id, var, value}`; an empty value forgets it): the key a sign-in
    /// method reads from there. Replies `{ok}`; the value never comes back.
    pub const SET_ACP_AGENT_KEY: &str = "SetAcpAgentKey";
    /// An agent of your own on the target device (`{name, command, env}`),
    /// run through the same generic ACP harness as the registry's.
    pub const ADD_OWN_AGENT: &str = "AddOwnAgent";
    /// Flip a harness's enablement on the target device (Settings → Providers);
    /// replies with the device's fresh `ListHarnesses` catalog.
    pub const GET_TITLE_SETTINGS: &str = "GetTitleSettings";
    pub const SET_TITLE_SETTINGS: &str = "SetTitleSettings";
    /// The device-wide Decision Model every bot's workflow judged stages decide
    /// with (Settings → Bot): `GetDecisionModel {}` → `{model?}`, set or cleared
    /// with `SetDecisionModel {model?, clearModel?}`. A checked binding, like a
    /// bot's own; unset leaves each bot's legacy per-bot value, then the stage's
    /// decision role or reviewer resolution, in charge.
    pub const GET_DECISION_MODEL: &str = "GetDecisionModel";
    pub const SET_DECISION_MODEL: &str = "SetDecisionModel";
    /// The opt-in Decision Model for the built-in browser's `goal` fast loop
    /// (Settings → Models): `GetBrowserDecisionModel {}` → `{model?}`, set or
    /// cleared with `SetBrowserDecisionModel {model?, clearModel?}`. Off
    /// (`null`) leaves every manual browser verb unchanged.
    pub const GET_BROWSER_DECISION_MODEL: &str = "GetBrowserDecisionModel";
    pub const SET_BROWSER_DECISION_MODEL: &str = "SetBrowserDecisionModel";
    /// The device-wide Title Model every bot's automatic chat titles use
    /// (Settings → Bot): `GetTitleModel {}` → `{model?}`, set or cleared with
    /// `SetTitleModel {model?, clearModel?}`. A checked binding, like a bot's
    /// own; unset leaves each bot's legacy per-bot value, then the device's
    /// Thread naming setting and Auto, in charge.
    pub const GET_TITLE_MODEL: &str = "GetTitleModel";
    pub const SET_TITLE_MODEL: &str = "SetTitleModel";
    /// Whether agents' commits on this device credit Crosspond
    /// (`{enabled, cloud}`; set with `{enabled}`).
    pub const GET_COMMIT_CREDIT: &str = "GetCommitCredit";
    pub const SET_COMMIT_CREDIT: &str = "SetCommitCredit";
    /// Direct sync as this engine serves it (ADR 0038, Settings → Devices):
    /// `{}` → `{enabled, host?, port?, fingerprint?, pairing?, loopback}`,
    /// `pairing` the `crosspond-sync://host:port?token=…&pin=…` a device
    /// pastes, and absent while the listener is off. Read-only: nothing is
    /// minted, revoked or moved. The string carries this host's bearer, so it
    /// is answered over this device's local IPC only ([`crate::local_only`]).
    pub const GET_DIRECT_SYNC: &str = "GetDirectSync";
    /// Settings → Devices' direct-sync toggle (issue #626): `{enabled}`
    /// persists this device's explicit choice and returns the updated
    /// status; it takes effect at the next engine start. This device's own
    /// IPC only ([`crate::local_only`]), never a peer's or an agent's.
    pub const SET_DIRECT_SYNC_ENABLED: &str = "SetDirectSyncEnabled";
    /// Settings → Devices' direct-sync connection kind (issue #650):
    /// `{kind}` where kind is `"local"` or `"tailscale"`; persists the choice
    /// and returns the updated status, applied at the next engine start.
    /// Local-only IPC, like the other direct-sync settings.
    pub const SET_DIRECT_SYNC_KIND: &str = "SetDirectSyncKind";
    /// Which providers on this device run without their own subagents
    /// (`{switchable, off}`; set with `{harness, enabled}`).
    pub const GET_NATIVE_SUBAGENTS: &str = "GetNativeSubagents";
    pub const SET_NATIVE_SUBAGENTS: &str = "SetNativeSubagents";
    /// Which providers on this device have Code Mode enabled
    /// (`{supported, enabled}`; set with `{harness, enabled}`).
    pub const GET_CODE_MODE: &str = "GetCodeMode";
    pub const SET_CODE_MODE: &str = "SetCodeMode";
    /// Settings → Providers: which agents run with only Crosspond's MCP servers
    /// (their own hidden), and the choice per agent.
    pub const GET_ZERON_MCP_ONLY: &str = "GetZeronMcpOnly";
    pub const SET_ZERON_MCP_ONLY: &str = "SetZeronMcpOnly";
    pub const SET_HARNESS_ENABLED: &str = "SetHarnessEnabled";
    pub const LIST_MODELS: &str = "ListModels";
    pub const LIST_SKILLS: &str = "ListSkills";
    pub const LIST_COMMANDS: &str = "ListCommands";
    pub const QUEUE_COMMAND: &str = "QueueCommand";
    /// `ListInputRequests {chatId?, descendants?, includeResolved?}` →
    /// `{requests, approvals, questions}`: the durable input/approval ledger's
    /// rows, optionally scoped to a chat and all its descendant threads.
    pub const LIST_INPUT_REQUESTS: &str = "ListInputRequests";
    /// Alias of `ListInputRequests` for callers that name the pending view.
    pub const LIST_PENDING_INPUTS: &str = "ListPendingInputs";
    /// `RespondInput {chatId, requestId, answers, grant?}` → the command id:
    /// answer a ledger request through the same durable command path as the
    /// composer (`QueueCommand respondInput`), with the caller stamped as the
    /// actor by the engine (a bot/MCP caller cannot answer a person-only card).
    pub const RESPOND_INPUT: &str = "RespondInput";
    /// `CancelInputRequest {requestId}` → the cancelled row: cancel a pending
    /// request (the run/consumer no longer waits on it).
    pub const CANCEL_INPUT_REQUEST: &str = "CancelInputRequest";
    /// `ListInputGrants {active?}` → `{grants}`: every "Always allow" grant,
    /// including revoked and expired rows for management.
    pub const LIST_INPUT_GRANTS: &str = "ListInputGrants";
    /// `RevokeInputGrant {id}` → `{grant}`: revoke an "Always allow" grant.
    pub const REVOKE_INPUT_GRANT: &str = "RevokeInputGrant";
    /// `RequestVaultSecret {chatId?, service, label?, kind?, reason?}` →
    /// `{request}`: ask the person for a secret in the chat's composer. The
    /// card is answered only by the host's `RespondVaultSecret`; the secret
    /// value never crosses this surface. A bot may ask in its own chat.
    pub const REQUEST_VAULT_SECRET: &str = "RequestVaultSecret";
    /// `GetVaultSecretRequest {requestId}` → `{request, status,
    /// vaultSecretRef?}`: poll a Vault card. Carries only the created
    /// reference (or cancellation), never the secret value.
    pub const GET_VAULT_SECRET_REQUEST: &str = "GetVaultSecretRequest";
    /// `RespondVaultSecret {requestId, secret}` → `{request, vaultSecretRef}`:
    /// the person's masked Vault card submit. The engine writes the value
    /// straight into this device's Local Vault and records only the created
    /// reference; only this device's app may call it, never a peer or agent.
    pub const RESPOND_VAULT_SECRET: &str = "RespondVaultSecret";
    /// `RequestPrivilegedCommand {chatId?, command, cwd?, reason?, timeoutMs?}`
    /// → `{request}`: ask the person to authorise one command with
    /// administrator privileges. The host never stores the password; the
    /// one-shot executor runs the command and returns only its exit status
    /// and output. A bot may ask in its own chat when it has full access.
    pub const REQUEST_PRIVILEGED_COMMAND: &str = "RequestPrivilegedCommand";
    /// `GetPrivilegedCommandRequest {requestId}` → `{request, status, result?}`:
    /// poll a privileged-command card and its outcome; never the password.
    pub const GET_PRIVILEGED_COMMAND_REQUEST: &str = "GetPrivilegedCommandRequest";
    /// `RespondPrivilegedCommand {requestId, secret}` → `{request, status}`:
    /// the person's masked card submit. The engine hands the password in host
    /// memory to its one-shot sudo executor and zeroizes it; only this
    /// device's app may call it, never a peer or agent.
    pub const RESPOND_PRIVILEGED_COMMAND: &str = "RespondPrivilegedCommand";
    /// `WarmStart {chatId, request, typed}` → `{outcome}`: start (or renew) a
    /// new chat's agent before its first message, for the id the chat will
    /// be created with (engine `warm_start`).
    pub const WARM_START: &str = "WarmStart";
    /// `WarmStop {chatId}`: stop that warm start.
    pub const WARM_STOP: &str = "WarmStop";
    /// `RestartSession {chatId}` → `{restarted}`: tear down this chat's live
    /// agent runtime without touching any other chat. Its next message starts
    /// a fresh process, which is the only way a launch-fixed setting (MCP
    /// servers above all) reaches a chat whose runtime is parked. `false`
    /// when the chat had no live runtime here; background work it held dies.
    pub const RESTART_SESSION: &str = "RestartSession";
    pub const TAKE_PROJECT_ACTION_SETUP: &str = "TakeProjectActionSetup";
    /// Peer-to-peer delivery fallback: the SENDER's engine forwards a queued
    /// command entry (client-minted id and all) straight over the device-room
    /// link when its chat2 rows can't reach the edge but the host's peer link
    /// is alive. The host claims the id in its processed ledger before
    /// executing, so the doc row arriving later dedupes to a no-op —
    /// exactly-once by construction. Params `{chatId, entry}`.
    pub const RELAY_COMMAND: &str = "RelayCommand";
    /// Peer nudge: a sender asks the chat's host to open its own chat2 room
    /// now, so rows this sender pushed there are drained. Params `{chatId}`;
    /// the command itself still travels as chat2 rows, never as this call.
    pub const NUDGE_CHAT: &str = "NudgeChat";
    /// A parent engine hands a spawn intent and its bounded bundle to the
    /// target engine, which accepts it idempotently (ADR 0084 §3; slice S4).
    pub const ACCEPT_SPAWN_INTENT: &str = "AcceptSpawnIntent";
    /// A peer forwards a row write to the engine that owns the row (ADR 0084
    /// §2; slice S2).
    pub const APPLY_ROW_WRITE: &str = "ApplyRowWrite";
    /// `{}` → `{deviceId, name, platform}` over an authenticated direct link:
    /// the host's own identity, which is what a dialer keys a peer by
    /// (ADR 0084 §1). Not a relay method: it is answered by the listener.
    pub const DIRECT_SELF_PATH: &str = "/direct/self";
    /// User-driven delivery retry for a chat with unadopted queued sends:
    /// fresh chat2 socket, host nudge, drain pass, and a new delivery escort
    /// per pending command. Params `{chatId}`; IPC-only.
    pub const RETRY_DELIVERY: &str = "RetryDelivery";
    pub const FORK_SIDE_CHAT: &str = "ForkSideChat";
    pub const WATCH_DOC_MESSAGES: &str = "WatchDocMessages";
    /// Explicit user navigation, `{chatId}`. Prioritizes this device's sync
    /// connection; automatic subscriptions and retries must not call it.
    pub const FOCUS_CHAT: &str = "FocusChat";
    /// `{viewportId, focused}`: an app window gained or lost focus (desktop
    /// banners hold back while one is focused). Focused viewports repeat it;
    /// a report goes stale after 45 s.
    pub const SET_VIEWPORT_FOCUS: &str = "SetViewportFocus";
    /// Messages typed while the agent was busy, held on the chat doc so every
    /// device sees the same queue. `{ chatId }` → `{ items: QueuedMessage[] }`.
    pub const WATCH_QUEUE: &str = "WatchQueue";
    /// Append to the queue. `{ chatId, text, attachments?, holdForTurnEnd? }` → `{ id }`.
    pub const QUEUE_MESSAGE: &str = "QueueMessage";
    /// Remove one of the person's messages from its transcript.
    /// `{ chatId, messageId }` → `{ deleted }`. Assistant and machinery rows
    /// are refused: only a `User` entry goes. The delete is an ordinary doc
    /// change, so it syncs and survives a restart.
    pub const DELETE_MESSAGE: &str = "DeleteMessage";
    /// Retype a queued message; empty text deletes it.
    /// `{ chatId, id, text }` → `{ changed }`.
    pub const UPDATE_QUEUED_MESSAGE: &str = "UpdateQueuedMessage";
    /// Acquire a host-authoritative edit lease for one queued row.
    pub const BEGIN_QUEUED_MESSAGE_EDIT: &str = "BeginQueuedMessageEdit";
    /// Renew an acquired queue edit lease.
    pub const RENEW_QUEUED_MESSAGE_EDIT: &str = "RenewQueuedMessageEdit";
    /// Commit, cancel, discard, or explicitly release an acquired edit.
    pub const FINISH_QUEUED_MESSAGE_EDIT: &str = "FinishQueuedMessageEdit";
    /// Reorder. `{ chatId, id, toIndex }` → `{ changed }`.
    pub const MOVE_QUEUED_MESSAGE: &str = "MoveQueuedMessage";
    pub const REMOVE_QUEUED_MESSAGE: &str = "RemoveQueuedMessage";
    /// Interrupt whatever is running and send this one. `{ chatId, id }` → `{ sent }`.
    pub const SEND_QUEUED_MESSAGE_NOW: &str = "SendQueuedMessageNow";
    /// Steer this row into the live turn without interrupting it.
    /// `{ chatId, id }` → `{ sent }`.
    pub const STEER_QUEUED_MESSAGE_NOW: &str = "SteerQueuedMessageNow";
    /// Nudge every open room client to verify liveness NOW (window focus,
    /// app foregrounded). No params; IPC-only. Each room ignores the hint
    /// unless it has been broadcast-quiet ≥30s, so this is cheap to spam.
    pub const PROBE_SYNC: &str = "ProbeSync";
    /// Live sync introspection (`zeron sync` / debug surfaces): per-room
    /// connection state, last pushed-frame/ack ages, rejoin/probe/resync
    /// counters for the workspace room and every open chat doc. No params;
    /// IPC-only.
    pub const SYNC_STATUS: &str = "SyncStatus";
    /// Pushed edge-connectivity posture (`zeron_proto::Connectivity`):
    /// current value first, then every change — the connection pill /
    /// composer-honesty / queued-badge feed. No params; IPC-only.
    pub const WATCH_CONNECTIVITY: &str = "WatchConnectivity";
    /// In-flight queued-attachment transfers (`zeron_proto::TransferProgress`
    /// list): current set first, then a fresh snapshot per landed chunk —
    /// the sending thumbnail's percent-ring feed. No params; IPC-only.
    pub const WATCH_TRANSFERS: &str = "WatchTransfers";
    /// Sends waiting for their attachment bytes to reach the edge's store
    /// (`zeron_proto::HeldSendStatus` list): current set first, then every
    /// change. No params; IPC-only.
    pub const WATCH_HELD_SENDS: &str = "WatchHeldSends";
    /// One chat's messages not yet taken by its agent
    /// (`zeron_proto::WaitingMessage` list), `{chatId}`: current set first, then
    /// every change. IPC-only.
    pub const WATCH_WAITING_MESSAGES: &str = "WatchWaitingMessages";
    /// Remove a send from this device's outbox, failed or still uploading:
    /// `{chatId, id}` (the id `WatchHeldSends` / `WatchWaitingMessages` give)
    /// → `{removed}`. `false`: it already went out, or was already removed.
    pub const REMOVE_HELD_SEND: &str = "RemoveHeldSend";
    pub const WATCH_CHATS: &str = "WatchChats";
    /// Persistent bots ([`zeron_proto::Bot`] rows: identity, home directory,
    /// backend binding, its one conversation). Current list first, then every
    /// change. The content they point at (`BOTS.md` / `MEMORY.md`) is plain
    /// markdown on the owning device, read and written by the `Bot*` calls.
    pub const WATCH_BOTS: &str = "WatchBots";
    /// `CreateBot {botId, name, backend, conversationChatId?, deviceId?,
    /// targetDeviceId?}` → the bot row: makes its home directory (`BOTS.md`,
    /// `MEMORY.md`) and, when named, makes that chat the bot's conversation —
    /// whether the chat exists already or is created afterwards (`createChat`
    /// and `OpenBotConversation` both apply the marker and the bot's binding).
    /// Idempotent by id. `deviceId`/`targetDeviceId` names the owning engine
    /// the bot is made on and its binding validated by (issue #1200). A
    /// subbot's id is refused: the two are bot-shaped folders under one root,
    /// so a bot may not take a subbot's id (`CreateSubbot` refuses the other
    /// direction).
    pub const CREATE_BOT: &str = "CreateBot";
    /// `RenameBot {botId, name}`, `SetBotArchived {botId, archived}`,
    /// `DeleteBot {botId}` (the row only — its home and conversation stay).
    /// Archiving means the bot steps aside: its conversation keeps working, but
    /// its turns run without the bot's identity, instructions or memory.
    pub const RENAME_BOT: &str = "RenameBot";
    pub const SET_BOT_ARCHIVED: &str = "SetBotArchived";
    pub const DELETE_BOT: &str = "DeleteBot";
    /// `SetBotBinding {botId, backend}`: pin the model/effort the bot runs
    /// with. Refuses a model or effort the backend does not declare (native
    /// parity: never guessed, never swapped).
    pub const SET_BOT_BINDING: &str = "SetBotBinding";
    /// `SetBotThreads {botId, model?, clearModel?}` → the bot row:
    /// what its threads run when they run as the bot itself — the thread model
    /// binding (issue #639). Bot-level read-only was removed; a legacy
    /// `readOnly` parameter is ignored.
    pub const SET_BOT_THREADS: &str = "SetBotThreads";
    /// `SetBotDecisionModel {botId, model?, clearModel?}` → the bot row: the
    /// dedicated model a bot's workflow judged stages run on. Omitted/cleared
    /// keeps the existing decision-role → reviewer → bot resolution.
    pub const SET_BOT_DECISION_MODEL: &str = "SetBotDecisionModel";
    /// `SetBotTitleModel {botId, model?, clearModel?}` → the bot row: the
    /// harness/model pinned for this bot's automatic chat titles. Cleared it
    /// inherits the device's title settings, then Auto.
    pub const SET_BOT_TITLE_MODEL: &str = "SetBotTitleModel";
    /// `CreateSubbot {subbotId, name, description?, scope, ownerBotId?,
    /// deviceId?, model?, memory?, skills?, mcpServers?, readOnly?}` → the subbot
    /// row (ADR 0046): an identity that acts in threads and never talks to the
    /// person, with its own home directory, model configuration, memory and
    /// capability. `description` says when to use it, in the person's words: the
    /// one line a parent bot reads beside its name in its own prompt (issue
    /// #452), so it can tell which specialist a piece of work belongs to.
    ///
    /// `scope` is `own` (the subbot answers only for `ownerBotId`, which is then
    /// required) or `shared` (account-level: it answers for every bot that binds
    /// it, with one identity and one memory). Ownership is fixed at birth —
    /// re-scoping a row would silently change who may run it — and `deviceId`
    /// names the computer that holds the subbot's home and runs the threads it
    /// acts in (this device when omitted). `memory` is what it remembers between
    /// tasks: `off` (the default — nothing read, nothing written, and a search
    /// says so by name), `inherit` (the parent bot's `MEMORY.md` and `memory/`),
    /// or `own` (a memory of its own, kept across tasks, with one bot's site
    /// knowledge filed per bot when the subbot is shared). `readOnly` narrows
    /// every run of it to a read-only sandbox.
    ///
    /// `name` and `description` are each one line: whitespace in either — a
    /// newline, a blank line before a heading — is collapsed to a single space
    /// when the row is written (issue #452), because both are interpolated into
    /// the bot's own prompt beside each other.
    ///
    /// Refused by name: an id already used by a bot or a subbot, the reserved
    /// name `worker` (every bot has that subbot already), an `own` subbot with no
    /// owner, an owner that does not exist, a device that is not one of the
    /// account's, an id whose home folder on this device belongs to a bot, a
    /// skill or MCP server this device does not offer, and a model configuration
    /// that names no model while refusing the parent's.
    pub const CREATE_SUBBOT: &str = "CreateSubbot";
    /// `ListSubbots {botId?}` → `{subbots}`: the subbots `botId` may use — its
    /// implicit `worker` first, then its own, then the shared ones — or, with no
    /// `botId`, the subbot rows this profile knows (the shared ones and the ones
    /// owned by bots here). A bot's `worker` is its own identity and is listed
    /// only for that bot (#316): the account's list is the subbots people made.
    /// Retired subbots are included: they are kept as reference, and their
    /// `doneAt` says so.
    pub const LIST_SUBBOTS: &str = "ListSubbots";
    /// `ConfigureSubbot {subbotId, name?, description?, clearDescription?,
    /// model?, memory?, skills?, mcpServers?, readOnly?}` → the subbot row, each
    /// field applied only when named (one call may change several).
    /// `description` (issue #452) says when to use it, and `clearDescription`
    /// takes one away — a description left out is the one it keeps. `name` and
    /// `description` are written as one line, whitespace collapsed, for the same
    /// reason [`CREATE_SUBBOT`] says.
    ///
    /// `model` is the whole configuration: `{inheritParent: true}` runs the
    /// parent bot's model, `{inheritParent: false, binding}` runs its own — the
    /// explicit inherit choice sits beside concrete catalog picks, so a subbot
    /// follows a change to its parent instead of pinning a copy of it. `memory`
    /// is the policy [`CREATE_SUBBOT`] describes (`inherit` / `own` / `off`).
    /// Skills and MCP servers are written whole, like a bot's, and are clamped to
    /// the acting bot's own set at run time: a subbot is never wider than the bot
    /// it runs for. `readOnly` narrows further still (a reviewer's least
    /// capability), and every run of it is executed read-only.
    ///
    /// The `worker` alias may configure the bot's threads model too — but not a
    /// capability (read-only belongs to a named subbot) nor its name, skills or
    /// MCP servers: the name is the bot's reserved identity and the rest are its
    /// parent bot's, so configuring them is configuring the bot. Refused by name: an unknown subbot, the reserved `worker` name, a
    /// rename of a bot's `worker`, a shared subbot's owner, another bot's own
    /// subbot, a device other than the one holding the subbot's home, a skill or
    /// server this device does not offer, and a model configuration that names
    /// no model while refusing the parent's.
    pub const CONFIGURE_SUBBOT: &str = "ConfigureSubbot";
    /// `SetSubbotDone {subbotId, done, deviceId?}` → the subbot row: retire a
    /// subbot (or bring it back). A done subbot is kept, never deleted: its row,
    /// home and memory stay readable as reference, and a run that names it is
    /// refused by name rather than falling back to `worker`. Runs already going
    /// finish; nothing new starts under it. The `worker` cannot be done: it is
    /// what a thread that names nothing runs.
    pub const SET_SUBBOT_DONE: &str = "SetSubbotDone";
    /// `SetRoleBinding {role, bot?, subbot?, model?, clearSubbot?, clearModel?}`
    /// → `{roles}`: who fills one workflow role and what it runs — the account's
    /// shared seed, or one bot's own binding (`implementer`, `reviewer`, …). ADR
    /// 0046 §5 and issues #241, #310, #365, #387, #608 and #641.
    ///
    /// The role is a job, not a bot's: without `bot` the write is the account's
    /// seed, copied onto new bots at birth and never a live layer for existing
    /// bots; with `bot` it is that bot's own binding — so
    /// one bot's `implementer` can run another model without touching any other
    /// bot. Who acts (`subbot`, resolved as a run resolves one: id, id prefix or
    /// name, refused by name when no bot may run it) and what it runs (`model`, a
    /// whole `{harness, model?, reasoning?}`) are separate facts: name either or
    /// both. Omitting a fact leaves it alone; `clearSubbot` / `clearModel` take
    /// one away explicitly (issue #608: a call naming neither leaves the role
    /// unchanged, never a silent clear). A role with no model of its own runs the
    /// bot's **thread model** (what a thread that names no role runs), and a role
    /// with no subbot runs the acting bot's `worker` — which is what every role
    /// did before bindings existed.
    ///
    /// The template never names a subbot or a model, and there is no per-template
    /// level (issue #365). The same gate as the subbot surface: the person's app,
    /// or the settings bot's own conversation.
    pub const SET_ROLE_BINDING: &str = "SetRoleBinding";
    /// `ListRoleBindings {bot?}` → `{roles}`: every role the account's workflow
    /// templates name, each with the subbot bound to it (`subbotId`, absent when
    /// unbound), the model it runs (`model`, absent when it inherits), and the
    /// templates that ask for it (`templates`), plus any role bound here that no
    /// template names any more (its `templates` empty), kept so it can be
    /// cleared.
    ///
    /// With `bot`, the listing is that bot's view (issues #387 and #641):
    /// `overrideSubbotId` and `overrideModel` are its own binding (absent when
    /// unset), and `resolved` is what a run of it will actually use — `{layer,
    /// subbotId, harness, model, reasoning, explanation}`, where `explanation`
    /// is the one line a person reads (`implementer: bot override →
    /// mock/ada-model`) and `layer` is `bot override` | `thread model` |
    /// `its subbot` (never an account layer). A role bound to a subbot that bot
    /// cannot run answers `resolvedError` instead of failing the whole listing.
    pub const LIST_ROLE_BINDINGS: &str = "ListRoleBindings";
    /// `ListPresets {}` → `{presets}`: every saved preset recipe, the
    /// engine-seeded Default first then by name (issues #640 and #1081).
    /// Read-only.
    pub const LIST_PRESETS: &str = "ListPresets";
    /// `CreatePreset {presetId?, name, description?, backend?, threads?,
    /// toolProfile?, roles?}` → the preset row. A preset declares only the items it names:
    /// the bot's main model (`backend`), its `threads` setting, and workflow
    /// role bindings (`roles`: `{role, subbotId?, model?}`). `presetId` is
    /// derived from the name when omitted. The Default preset ships with the
    /// engine and is what a bot born from no named preset uses.
    pub const CREATE_PRESET: &str = "CreatePreset";
    /// `UpdatePreset {presetId, name?, description?, clearDescription?,
    /// backend?, clearBackend?, threads?, clearThreads?, roles?}` → the preset
    /// row, each field applied only when named; clear flags undeclare an item.
    /// The Default preset is edited in place (issue #1081) — it is the recipe a
    /// new bot follows, so changing it is the point.
    pub const UPDATE_PRESET: &str = "UpdatePreset";
    /// `DuplicatePreset {presetId, name?, newPresetId?}` → the new editable
    /// preset row carrying the source's declared items.
    pub const DUPLICATE_PRESET: &str = "DuplicatePreset";
    /// `DeletePreset {presetId}` → `{deleted}`. The Default preset is refused:
    /// it is what every new bot starts from.
    pub const DELETE_PRESET: &str = "DeletePreset";
    /// `PreviewPresetApply {presetId, botId}` → `{presetId, botId, changes,
    /// hasChanges}`: the structured difference applying the preset to the bot
    /// would make — each declared item with `changed`, `status`, `before` and
    /// `after` (`backend`, `threads`, and one `role` entry per declared role).
    /// Writes nothing; undeclared items never appear.
    pub const PREVIEW_PRESET_APPLY: &str = "PreviewPresetApply";
    /// `ApplyPreset {presetId, botId}` → `{bot, presetId, changes,
    /// hasChanges}`: apply exactly the items the preset declares and leave
    /// every undeclared item (and every role the preset does not name)
    /// untouched. Every check runs before the first write.
    pub const APPLY_PRESET: &str = "ApplyPreset";
    /// `ListSharedSkills {}` → `{skills}`: this device's shared skill library —
    /// the definitions a bot can be attached to (`{data}/skills/<id>/SKILL.md`),
    /// each with its id, the name its frontmatter declares, a one-line
    /// description and the file's path (ADR 0023). Read-only and cleartext: a
    /// skill is behaviour, not a credential. The library is a plain folder on
    /// the device that runs the bot, so a skill is added with ordinary file
    /// tools and appears here at once.
    pub const LIST_SHARED_SKILLS: &str = "ListSharedSkills";
    /// `CreateSharedBot {sharedBotId, title?, shareMessages?, shareMemory?}` →
    /// the created `SharedBot`. Local app only: creates this device's owned
    /// Shared Bot document and owner membership atomically.
    pub const CREATE_SHARED_BOT: &str = "CreateSharedBot";
    /// `SharedBotInvite {sharedBotId, memberId, peerDeviceId}` → the invited
    /// `SharedBotMember`. Owner-side: records the invitation and delivers it to
    /// the paired peer device over the pinned direct link.
    pub const SHARED_BOT_INVITE: &str = "SharedBotInvite";
    /// `AcceptSharedBotInvite {sharedBotId, memberId?}` → the active
    /// `SharedBotMember`. Member-side: forwards the acceptance to the owner
    /// device over the pinned direct link, which moves the membership to
    /// `active`.
    pub const ACCEPT_SHARED_BOT_INVITE: &str = "AcceptSharedBotInvite";
    /// `RevokeSharedBotMember {sharedBotId, memberId}` → the revoked
    /// `SharedBotMember`. Owner-side: future pulls and submissions from the
    /// revoked device are refused.
    pub const REVOKE_SHARED_BOT_MEMBER: &str = "RevokeSharedBotMember";
    /// `RevokeSharedBotMemberDevice {sharedBotId, memberId, deviceId}` →
    /// the revoked `SharedBotMemberDevice`. Owner-side only (Shared Bot v2
    /// §3.5); distinct from direct-pairing bearer revocation. Other active
    /// devices of the member keep working and the last device revokes the
    /// member row too. The authoritative `ownerDeviceId` cannot be revoked.
    pub const REVOKE_SHARED_BOT_MEMBER_DEVICE: &str = "RevokeSharedBotMemberDevice";
    /// `LinkSharedBotDevice {sharedBotId, memberId, userId, deviceId,
    /// devicePublicKey, nonce, existingDeviceId, existingDeviceSignature,
    /// deviceSignature, grant}` → the active `SharedBotMemberDevice`. The
    /// authenticated peer must be the device row being added, and both the
    /// existing active device and the new device key must sign.
    pub const LINK_SHARED_BOT_DEVICE: &str = "LinkSharedBotDevice";
    /// Alias for [`LINK_SHARED_BOT_DEVICE`] named after the member operation.
    pub const ADD_SHARED_BOT_MEMBER_DEVICE: &str = "AddSharedBotMemberDevice";
    /// `ApproveSharedBotMemberDevice {sharedBotId, memberId, deviceId, grant}`
    /// → the bound `SharedBotMemberDevice`. Local owner approval binding a v1
    /// legacy device row to a verified DeviceGrant (§3.7).
    pub const APPROVE_SHARED_BOT_MEMBER_DEVICE: &str = "ApproveSharedBotMemberDevice";
    /// `ListSharedBotMemberDevices {sharedBotId, memberId?}` → `{devices}`:
    /// this device's view of a Shared Bot's member device rows.
    pub const LIST_SHARED_BOT_MEMBER_DEVICES: &str = "ListSharedBotMemberDevices";
    /// `UpdateMySharedMemberProfile {sharedBotId, memberId?, displayName?, model?,
    /// harness?, reasoning?, updatedAt?, profile?}` → the updated
    /// `SharedMemberProfile`. The owner verifies the authenticated peer device
    /// is bound to the member id before writing the profile.
    pub const UPDATE_MY_SHARED_MEMBER_PROFILE: &str = "UpdateMySharedMemberProfile";
    /// `SubmitSharedMessage {sharedBotId, memberId?, idempotencyKey, draft?,
    /// roomId?, authorMemberId?, authorDeviceId?, kind?, text?, replyTo?,
    /// createdAt?}` → the accepted `SharedMessage`. The owner verifies the
    /// authenticated member/device, applies the shared redaction boundary, and
    /// deduplicates by `(memberId, idempotencyKey)`.
    pub const SUBMIT_SHARED_MESSAGE: &str = "SubmitSharedMessage";
    /// `SubmitSharedMemoryProposal {sharedBotId, memberId?, idempotencyKey,
    /// key, body, baseRevision?, note?, authorMemberId?, authorDeviceId?}` →
    /// the stored `SharedMemoryProposal`. The sender and owner both run the
    /// shared redaction boundary; the owner pins the author from the
    /// authenticated peer and deduplicates by `(memberId, idempotencyKey)`.
    /// App-only: never reachable by a model tool path.
    pub const SUBMIT_SHARED_MEMORY_PROPOSAL: &str = "SubmitSharedMemoryProposal";
    /// `DeclineSharedMemoryProposal {sharedBotId, proposalId}` → the updated
    /// `SharedMemoryProposal` in the terminal `declined` state. Local owner
    /// app only.
    pub const DECLINE_SHARED_MEMORY_PROPOSAL: &str = "DeclineSharedMemoryProposal";
    /// `WithdrawSharedMemoryProposal {sharedBotId, memberId?, proposalId}` →
    /// the updated `SharedMemoryProposal` in the terminal `withdrawn` state.
    /// Only the authoring member device may withdraw its own open proposal.
    pub const WITHDRAW_SHARED_MEMORY_PROPOSAL: &str = "WithdrawSharedMemoryProposal";
    /// `PullSharedBotDocument {sharedBotId, memberId?}` → `{sharedBotId,
    /// bytes, ...}`: the owner's Shared Bot document as encoded
    /// `RegistryDoc` bytes in base64 for a pull-only member replica.
    pub const PULL_SHARED_BOT_DOCUMENT: &str = "PullSharedBotDocument";
    /// `PullSharedMemoryDocument {sharedBotId, memberId?}` → `{sharedBotId,
    /// bytes, ...}`: the owner's Shared Memory document as encoded
    /// `RegistryDoc` bytes in base64 for a pull-only member replica.
    pub const PULL_SHARED_MEMORY_DOCUMENT: &str = "PullSharedMemoryDocument";
    /// `PullSharedBotReplica {sharedBotId, memberId?, haveEpoch?,
    /// haveGeneration?}` → a verified `SharedBotRelease` and its generation
    /// when available, `{status: "unchanged"}` when the caller already has
    /// that epoch/generation, or `{status: "unavailable"}` when this peer
    /// holds no verified release. Read-only peer serving to a directly
    /// paired active member device; never accepts writes.
    pub const PULL_SHARED_BOT_REPLICA: &str = "PullSharedBotReplica";
    /// `WatchSharedBots {}` → `{sharedBots: [SharedBotDocumentView]}`: this
    /// device's local Shared Bot documents (owner copies and pull-only member
    /// replicas), current value first, then a frame whenever one changes. A
    /// read-only projection for the Dashboard's shared-members widget; never
    /// includes personal bot files, credentials, provider config, or paths.
    pub const WATCH_SHARED_BOTS: &str = "WatchSharedBots";
    /// `GetSharedBots {}` → `{sharedBots: [SharedBotDocumentView]}`: the
    /// current value read once, as `WatchSharedBots` would send it first.
    pub const GET_SHARED_BOTS: &str = "GetSharedBots";
    /// `CreateSharedRoom {sharedBotId, roomId, title}` → the created
    /// `SharedRoom`. Local owner only; members hold no `SharedRoom` `Write`.
    pub const CREATE_SHARED_ROOM: &str = "CreateSharedRoom";
    /// `UpdateSharedRoom {sharedBotId, roomId, title}` → the renamed
    /// `SharedRoom`. Local owner only.
    pub const UPDATE_SHARED_ROOM: &str = "UpdateSharedRoom";
    /// `SetSharedRoomArchived {sharedBotId, roomId, archived?}` → the updated
    /// `SharedRoom`. Local owner only; archiving rejects new posts and blocks
    /// pending outbox rows targeting the room from automatic retries.
    pub const SET_SHARED_ROOM_ARCHIVED: &str = "SetSharedRoomArchived";
    /// `PreviewSharedMessage {sharedBotId, draft: {roomId?, kind?, text,
    /// replyTo?}}` → the sender-boundary redaction preview: `{allowed,
    /// blocked, preview, payload?, notice, redacted, requiresConfirmation,
    /// ...}`. Local-only; writes nothing.
    pub const PREVIEW_SHARED_MESSAGE: &str = "PreviewSharedMessage";
    /// `EnqueueSharedOutboxItem {sharedBotId, idempotencyKey, draft:
    /// {roomId?, kind?, text, replyTo?}}` → the pending `SharedOutboxItem`.
    /// Runs the sender redaction boundary first; a blocked message writes
    /// nothing and does not consume its idempotency key.
    pub const ENQUEUE_SHARED_OUTBOX_ITEM: &str = "EnqueueSharedOutboxItem";
    /// `ListSharedOutbox {sharedBotId?}` → `{items: [SharedOutboxItem]}`:
    /// this member device's local outbox rows (pending and accepted).
    pub const LIST_SHARED_OUTBOX: &str = "ListSharedOutbox";
    /// `FlushSharedOutbox {sharedBotId?}` → `{accepted, items}`: submit
    /// pending local outbox rows to the owner over the pinned peer link.
    pub const FLUSH_SHARED_OUTBOX: &str = "FlushSharedOutbox";
    /// `DiscardSharedOutboxItem {sharedBotId, idempotencyKey}` →
    /// `{removed}`: withdraw one local outbox row.
    pub const DISCARD_SHARED_OUTBOX_ITEM: &str = "DiscardSharedOutboxItem";
    /// `LinkSharedBot {sharedBotId, localBotId}` → `SharedBotLink`: bind a
    /// Shared Bot to a local bot on this device (device-local, never synced).
    pub const LINK_SHARED_BOT: &str = "LinkSharedBot";
    /// `UnlinkSharedBot {sharedBotId, localBotId}` → `{removed}`: remove a
    /// device-local SharedBotLink.
    pub const UNLINK_SHARED_BOT: &str = "UnlinkSharedBot";
    /// `SendSharedMessageToLocalBot {sharedBotId, messageId, localBotId?,
    /// chatId?}` → `{chatId, prompt}`: pass one shared message to a linked
    /// local bot inside a provenance quote block. Never fetches URLs or runs
    /// commands found in the shared text.
    pub const SEND_SHARED_MESSAGE_TO_LOCAL_BOT: &str = "SendSharedMessageToLocalBot";
    /// `PreviewSharedMemoryEdit {sharedBotId, key, body}` → `{sharedBotId,
    /// key, isNew, changed, hasChanges, baseRevision, proposedRevision,
    /// changes: [{item, changed, status, before, after}], diff: {added,
    /// removed, more, lines}}`: the owner-side read-only preview of one shared
    /// memory edit. Local-only; writes nothing and is never agent- or
    /// peer-reachable.
    pub const PREVIEW_SHARED_MEMORY_EDIT: &str = "PreviewSharedMemoryEdit";
    /// `ApplySharedMemoryEdit {sharedBotId, key, body, approved: true,
    /// baseRevision?}` → `{sharedBotId, entry, changes, diff}`: commit one
    /// previewed shared memory edit. Refused unless the local app explicitly
    /// approves and the preview's base revision still matches. A member
    /// replica refuses every local write.
    pub const APPLY_SHARED_MEMORY_EDIT: &str = "ApplySharedMemoryEdit";
    /// `RollbackSharedMemoryEntry {sharedBotId, key, revision, approved:
    /// true}` → `{sharedBotId, entry}`: restore one retained shared memory
    /// revision as a new monotonic revision. Owner app only.
    pub const ROLLBACK_SHARED_MEMORY_ENTRY: &str = "RollbackSharedMemoryEntry";
    /// `SendSharedMemoryEntryToLocalBot {sharedBotId, key, localBotId?,
    /// chatId?}` → `{chatId, prompt}`: explicitly pass one shared memory entry
    /// to a linked local bot inside a provenance quote block. Never merges the
    /// entry into system/developer prompts and never writes shared memory.
    pub const SEND_SHARED_MEMORY_ENTRY_TO_LOCAL_BOT: &str =
        "SendSharedMemoryEntryToLocalBot";
    /// `CreateUserId {}` → `{userId, userPublicKey}`: create (or load) the
    /// holding device's Ed25519 user key under `<dataDir>/identity/user-key`
    /// and return the derived `uid:<hex>` User ID and public key. Local-only
    /// and never agent-reachable; no private key is returned.
    pub const CREATE_USER_ID: &str = "CreateUserId";
    /// `GetUserId {}` → `{userId, userPublicKey}` or `{userId: null,
    /// userPublicKey: null}`: this device's User ID from its user key, or from
    /// its latest accepted DeviceGrant. Local-only.
    pub const GET_USER_ID: &str = "GetUserId";
    /// `CreateDeviceLinkOffer {deviceName?, platform?}` → `DeviceLinkOffer`:
    /// make a short-lived, one-time-nonce offer carrying this device's id,
    /// device public key, and name. Local-only.
    pub const CREATE_DEVICE_LINK_OFFER: &str = "CreateDeviceLinkOffer";
    /// `ApproveDeviceLinkOffer {offer}` → `DeviceLinkAnswer`: on the holding
    /// device, verify the offer and sign a DeviceGrant containing the offer's
    /// nonce and device public key. Refused when this device has no user key.
    /// Local-only.
    pub const APPROVE_DEVICE_LINK_OFFER: &str = "ApproveDeviceLinkOffer";
    /// `AcceptDeviceLinkAnswer {answer, offer?}` → `DeviceGrant`: on the new
    /// device, verify the nonce, device id, device public key, User ID
    /// derivation, and user-key signature against its pending offer (or the
    /// supplied offer) before saving the grant. Local-only.
    pub const ACCEPT_DEVICE_LINK_ANSWER: &str = "AcceptDeviceLinkAnswer";
    /// `ListDeviceGrants {}` → `{grants: [DeviceGrant]}`: every grant recorded
    /// in `<dataDir>/identity/grants.json`. Local-only.
    pub const LIST_DEVICE_GRANTS: &str = "ListDeviceGrants";
    /// `SetBotSkills {botId, skills: [libraryId]}` → the bot row: the shared
    /// skills this bot may use, **written whole** (last writer wins, like the
    /// linked projects). An empty list is a bot with no shared skill — never
    /// "all of them". Refused by name: an unknown or archived bot, and an id
    /// this device's library does not hold (it is never dropped silently).
    /// The bot's *private* skills (`<home>/.agents/skills/<name>`) are the
    /// person's files and are untouched by this call.
    pub const SET_BOT_SKILLS: &str = "SetBotSkills";
    /// `SetBotThreadLimits {botId, openPerBot?, maxPerTask?}` → the bot row:
    /// this bot's own thread limits, over this device's (issue #406, #453),
    /// written whole so two devices editing at once end on one of their
    /// choices. A field absent is the device's — and the built-in default when
    /// the device has none — and the ranges are
    /// [`Self::SET_THREAD_LIMITS`]'s. Refused by name: an unknown
    /// bot, and a value out of its range. The person's to set, like the bot's
    /// capability set: a bot raising its own fan-out is not a thing this engine
    /// offers.
    pub const SET_BOT_THREAD_LIMITS: &str = "SetBotThreadLimits";
    /// `SetBotSendMode {botId, mode: "queue" | "steer" | nil}` → the bot row:
    /// what a message sent while one of this bot's turns runs does (issue
    /// #428), written whole. `nil` (or absent) hands the choice back to this
    /// device's [`Self::SET_SEND_MODE`], which is the built-in default (steer)
    /// when nobody chose there either — so a row that chose nothing steers the
    /// running turn unless the person picks Queue somewhere. Refused by name:
    /// an unknown or archived bot, and a word that is not a mode.
    ///
    /// The person's, like the bot's limits: a bot choosing how its own
    /// mid-turn messages arrive is a decision about how it is driven, which
    /// stays outside the run being driven.
    pub const SET_BOT_SEND_MODE: &str = "SetBotSendMode";
    /// `SetBotToolProfile {botId, profile?, categories?}` → the bot row: which
    /// optional zeron MCP tool categories this bot is offered (issue #659).
    /// `profile` is `default` (core tools only, clearing any existing
    /// categories) or `full` (every optional category); `categories` is the
    /// whole list from `plugins`, `templates` and `themes`, and naming it by
    /// itself selects those categories on the default profile (narrowing a
    /// `full` bot too). The 21 plugin/template/theme authoring tools are off
    /// by default on every surface except the Settings bot; a bot opts in with
    /// `full` or a named category. Refused by name: an unknown or archived
    /// bot, and a profile or category word this build does not know.
    pub const SET_BOT_TOOL_PROFILE: &str = "SetBotToolProfile";
    /// `SetBotMcpServers {botId, mcpServers: [serverId]}` → the bot row: the
    /// MCP servers this bot may use, written whole. The ids are the ones
    /// `ListMcpServers` reports (`id`), plus `plugin-<pluginId>` for a plugin's
    /// native server. From now on a run of the bot — its conversation and the
    /// threads it started — stamps only these; ordinary chats keep the whole
    /// enabled set, as before (ADR 0023). Empty means none. Refused by name: an
    /// unknown or archived bot, and a server this device does not have.
    pub const SET_BOT_MCP_SERVERS: &str = "SetBotMcpServers";
    /// `SetBotDevelopmentWorkflow {botId, enabled}` → the bot row: whether this
    /// bot offers the engine's `development` workflow (issue #999). Enabled by
    /// default, including on rows written before the setting existed; turning
    /// it off hides `development` from `workflow_templates`, `workflow_skill`,
    /// `start_task` and workflow role listings without deleting the bot's
    /// `workflows/` files, and turning it back on restores them. Refused by
    /// name: an unknown or archived bot. The person's app and the settings
    /// bot's own conversation may call it (`settings_writer`).
    pub const SET_BOT_DEVELOPMENT_WORKFLOW: &str = "SetBotDevelopmentWorkflow";
    /// `SetBotInstructions {botId, text}` / `SetBotMemory {botId, text}`:
    /// write the bot's home file, so its next turn starts from it.
    pub const SET_BOT_INSTRUCTIONS: &str = "SetBotInstructions";
    pub const SET_BOT_MEMORY: &str = "SetBotMemory";
    /// `OpenBotConversation {botId}` → `{chatId, created}`: a chat of the
    /// bot's the person can open. **Legacy** since issue #425's Phase 3: it
    /// makes nothing. It answers the chat the bot row already names as its
    /// conversation while that chat is live, and refuses by name when the bot
    /// has none — `created` is always false. A bot's scheduled work, mail,
    /// mentions, commitments and thread results no longer need it: they use
    /// an existing user-facing chat of the bot, and `message_bot` with no
    /// `chat` opens one.
    pub const OPEN_BOT_CONVERSATION: &str = "OpenBotConversation";
    /// `NewBotChat {botId, title?, chatId?}` → `{chatId, chat}`: one more
    /// user-facing chat of a bot (issue #180), with the chat row it made so
    /// the caller can open it before registry sync lands (issue #963). The chat runs the bot's own
    /// identity and keeps its own transcript, session and turn order. It is
    /// the person's deliberate way to a chat — since issue #425's Phase 3 there
    /// is no "main conversation" it has to relate to, and
    /// `conversationChatId` is legacy metadata.
    ///
    /// Refused by name: an unknown bot, an archived one. Idempotent only when
    /// the caller names `chatId` (a retried call returns that chat) —
    /// pressing `+` twice means two chats.
    pub const NEW_BOT_CHAT: &str = "NewBotChat";
    /// `LinkBotProject {botId, project | projectId | name, role?}` → the bot
    /// row: link one of the app's existing projects to a bot, so a thread it
    /// starts can run in that checkout instead of the home (design 3.6's
    /// linked project workspaces). `project` is a project id, a unique id
    /// prefix, or its exact name. The person's app and the settings bot's own
    /// conversation may call it (`settings_writer`, issue #610); no other
    /// agent may.
    ///
    /// Idempotent like the rest of the bot surface: linking an already-linked
    /// project updates its `role` in place (a retried call, or a changed role,
    /// needs no unlink first). Refused by name: an unknown bot, an archived
    /// one, a project that does not exist here, and one that fits two (an
    /// ambiguous prefix or name). A project on another device links like any
    /// other — the link is a row fact, and the project may move here later —
    /// while a *thread* can only run where the bot runs, which `SpawnBotThread`
    /// decides and says. The link is part of the bot's row, so it syncs with it;
    /// the checkout itself stays the project's — no new checkout logic.
    pub const LINK_BOT_PROJECT: &str = "LinkBotProject";
    /// `UnlinkBotProject {botId, project | projectId | name}` → the bot row.
    /// Threads already running in that project keep their folder and their
    /// recorded workspace; only new threads lose the choice.
    pub const UNLINK_BOT_PROJECT: &str = "UnlinkBotProject";
    /// `MemorySearch {botId?, query, limit?}` → `{hits, topics}`: the ranked
    /// passages from a bot's `memory/` topic files (each shaped like the
    /// engine's `MemoryHit`: `botId`, `path`, `file`, `snippet`, `score`), and
    /// the `topics` that listing names, so a bot with no topics hears that its
    /// folder is empty rather than that nothing matched.
    ///
    /// The files are the truth and the engine's index is a derivative of them:
    /// rewriting one with ordinary file tools is how a bot changes its memory,
    /// and dropping the index and rebuilding it from the files gives the same
    /// hits. An agent caller searches its own bot's memory only — the engine
    /// takes the bot from the calling conversation, never from `botId`.
    pub const MEMORY_SEARCH: &str = "MemorySearch";
    /// `WakeBot {botId, text, chatId?, label?}` → `{turnId, chatId}`: write a
    /// turn down for the bot's chat and let the queue deliver it. Durable
    /// before it answers (an engine that stops right after still delivers it),
    /// delivered exactly once, and deferred rather than dropped while the chat
    /// is busy. `label` says why the bot is woken (`message`/`result`/`mention`/
    /// `owed`); without one it reads `[mention]`.
    pub const WAKE_BOT: &str = "WakeBot";
    /// `ListBotTurns {botId?}` → `{turns}`: the turns still waiting, oldest
    /// first — what the queue owes a bot (a restart, a busy chat, an engine
    /// that was down when the turn was written).
    pub const LIST_BOT_TURNS: &str = "ListBotTurns";
    /// `SpawnBotThread {botId, brief, title?, project?, device?, subbot?}` →
    /// the thread row: start a child thread of a bot's conversation. The child
    /// is an ordinary chat on the bot's device, carrying `botId` (identity and
    /// `MEMORY.md`, never `BOTS.md`), parented by the bot's conversation, and
    /// configured with the binding of the subbot it runs as (ADR 0046). There is
    /// no `model` to name: a thread runs the subbot it was started as, so its
    /// model is that subbot's own configuration, and a call that still passes
    /// `model` — the registry routing ADR 0021 added — is refused by name with
    /// where the choice lives now (ADR 0054). `project` names one of the bot's
    /// linked projects (id, a
    /// unique id prefix, or its exact name): the thread then runs in that
    /// checkout, and the row records the workspace; with no project it inherits
    /// the parent's folder, which for a bot's conversation is its home. An
    /// unlinked project is refused by name. `device` places the thread on
    /// another of the account's computers (id, a unique id prefix, or its name;
    /// issue #90, ADR 0030): the child chat's host is that device, so its engine
    /// runs the brief and its worktree is made there, while the row, the
    /// supervision and the `[result for …]` turn stay here. Placement is
    /// birth-only — a running thread is never moved — and a device that is
    /// unknown, Cloud, a phone or offline is refused by name before anything is
    /// written. The project follows the placement: a named project, and the one
    /// an unnamed spawn would inherit from the parent, must both live on the
    /// device the thread runs on, or the spawn is refused by name rather than
    /// started in a checkout that machine cannot see. Omitted, the thread runs
    /// where the bot's conversation does.
    /// `subbot` names the identity the thread runs as (ADR 0046, issue #239):
    /// one of the bot's subbots — its own, a shared one, or its implicit
    /// `worker` — by id, a unique id prefix, or its name. Omitted is the
    /// `worker`, which is what every thread ran as before subbots existed.
    /// The subbot's model configuration decides what the thread runs (the
    /// parent's binding when it inherits); a subbot whose home is on another
    /// device is refused by name
    /// unless the thread is placed there; an unknown, another bot's, or retired
    /// subbot is refused by name, never substituted for the `worker`.
    /// Written down before it is sent, so an engine that stops in between sends
    /// the brief once on its next start, and its result comes back as a
    /// `[result for …]` turn. Bounded by what the bot has open (issue #453):
    /// a few at once, and a settling thread gives its slot back.
    pub const SPAWN_BOT_THREAD: &str = "SpawnBotThread";
    /// `ListBotThreads {botId? | chatId?}` → `{threads}`: the threads a bot
    /// started, with their state — what its conversation's strip shows running
    /// and what its archive keeps.
    pub const LIST_BOT_THREADS: &str = "ListBotThreads";
    /// `NewBotConversation {title?, chatId?}` → `{chatId, created}`: one more
    /// **top-level, user-facing** conversation the calling bot opens for itself
    /// (issue #455) — the bot's own version of `NewBotChat` (issue #180), which
    /// stays the person's control.
    ///
    /// The engine pins the bot to the conversation that is calling (the same
    /// reading `SpawnBotThread` uses): a chat that is not a bot's own
    /// conversation — a thread it started, a collaboration, a plain chat, an
    /// archived bot's — is refused by name, so an agent can never open a chat
    /// as another bot. The new chat is the bot's, `BotChatKind::Chat`, carries
    /// the bot's binding and home, and records which chat opened it
    /// (`createdByChatId`, engine-stamped, never the caller's word).
    ///
    /// There is no count or rate bound (ADR 0086, issue #652): a bot may open
    /// as many conversations as it needs, just as the person's own `+` may. A
    /// named `chatId` is a retry, not a new chat: it returns that chat with
    /// `created: false` instead of creating another.
    pub const NEW_BOT_CONVERSATION: &str = "NewBotConversation";
    /// `GetBotModelDefault {}` → `{backend}`: the device's **shared bot
    /// default** (issue #85) — since issue #641 the initial binding a **new**
    /// bot whose own binding pins no model receives at creation, copied into its
    /// row. Existing bots never resolve through it. `backend` is absent when
    /// none is set.
    /// Readable by the person's app and, through the settings bot's
    /// `read_bot_model_default` tool, by agents (issue #108); writing it is
    /// the person's app's or the settings bot's `set_bot_model_default`
    /// (issue #607, [`Self::SET_BOT_MODEL_DEFAULT`]).
    pub const GET_BOT_MODEL_DEFAULT: &str = "GetBotModelDefault";
    /// `SetBotModelDefault {backend?}` → `{backend}`: set the shared bot
    /// default, or clear it (no `backend`), for **new** unpinned bots. Existing
    /// bots are untouched (issue #641). Checked against the catalog exactly as
    /// a bot's own binding is (`SetBotBinding`), and refused by name. The same
    /// gate as the binding — the person's app, and the settings bot's own
    /// conversation.
    pub const SET_BOT_MODEL_DEFAULT: &str = "SetBotModelDefault";
    /// `CreateAutomation {botId?, name, prompt, trigger, whenMissed?, thread?,
    /// keepRunning?, model?, reasoning?, chatId?}` → the row: a standing wiring
    /// that wakes the bot when a schedule comes round, at one moment, or on an
    /// event (issue #31, ADR 0017).
    ///
    /// An automation only *fires*: the run it produces is a turn on the bot's
    /// durable queue (`thread = main`) or a child thread of its conversation
    /// (`thread = child`, the default), and the bot answers its person in its
    /// own voice. The trigger is validated when it is written — an expression
    /// or timezone that cannot be armed is refused by name, never guessed at —
    /// and the card that says what fires when is posted in the conversation the
    /// call came from.
    ///
    /// An agent may create automations only for the bot whose conversation it
    /// is running in: the engine replaces `botId` with that bot (the same gate
    /// `SpawnBotThread` uses), so a run cannot make another bot's standing
    /// wirings.
    pub const CREATE_AUTOMATION: &str = "CreateAutomation";
    /// `ListAutomations {botId?, chatId?}` → `{automations}`: a bot's standing
    /// wirings with their state — active, paused, held by the away guard, or
    /// blocked by a restart's settle — and what came of the last run. An agent
    /// reads its own bot's, whatever it named.
    pub const LIST_AUTOMATIONS: &str = "ListAutomations";
    /// `SetAutomationPaused {automationId, paused}` → the row: the person's
    /// pause, which keeps the row and its history and fires nothing.
    pub const SET_AUTOMATION_PAUSED: &str = "SetAutomationPaused";
    /// `DeleteAutomation {automationId}`: the row goes (its runs stay as the
    /// evidence they are, and their open ones are closed).
    pub const DELETE_AUTOMATION: &str = "DeleteAutomation";
    /// `ListAutomationRuns {automationId, limit?}` → `{runs}`: what actually
    /// happened — one execution each, with the reason it fired (the slot, the
    /// events folded into it, what a catch-up covers), its status and its
    /// outcome.
    pub const LIST_AUTOMATION_RUNS: &str = "ListAutomationRuns";
    /// `PostAutomationEvent {eventId?, source?, fields, body?}` → `{intake}`:
    /// hand an event to the automations that declared it (a webhook's way in).
    /// The same event never fires twice, and one that arrives while a run is
    /// working is folded into that run instead of starting a second.
    pub const POST_AUTOMATION_EVENT: &str = "PostAutomationEvent";
    /// `CreateCommitment {botId?, title, description?, checkAt?, refs?,
    /// sourceChatId?, sourceThreadId?}` → the row: a durable obligation a bot
    /// still owes (issue #63, ADR 0018).
    ///
    /// An agent may write one only for the bot whose conversation it is running
    /// in — the engine replaces `botId` with that bot, exactly as it does for
    /// automations — and the obligation is written to the engine's ledger, not
    /// inferred from prose. `checkAt` is when the watchdog should look (RFC
    /// 3339); a row with none gets [`DEFAULT_CHECK_MINUTES`] from now.
    ///
    /// [`DEFAULT_CHECK_MINUTES`]: zeron_proto::commitment::DEFAULT_CHECK_MINUTES
    pub const CREATE_COMMITMENT: &str = "CreateCommitment";
    /// `ListCommitments {botId?, status?, includeClosed?, limit?}` →
    /// `{commitments}`: who is waiting on what. An agent reads its own bot's
    /// rows, whatever it named; the app (and a later sidepane) reads all of
    /// them, or one bot's.
    pub const LIST_COMMITMENTS: &str = "ListCommitments";
    /// `UpdateCommitment {commitmentId, title?, description?, checkAt?, status?,
    /// refs?, sourceChatId?, sourceThreadId?}` → the row: what the owner changed
    /// about an open obligation. Closing is [`Self::CLOSE_COMMITMENT`]'s, so a
    /// status of `done`/`cancelled` is refused here rather than written without
    /// a disposition. An agent may change only its own bot's rows.
    pub const UPDATE_COMMITMENT: &str = "UpdateCommitment";
    /// `CloseCommitment {commitmentId, resolution, note?}` → the row: an auditable
    /// disposition (`done`, `cancelled`, `superseded`) and the time it was
    /// closed. A closed row is not closed twice (the record of how it ended is
    /// not rewritten).
    pub const CLOSE_COMMITMENT: &str = "CloseCommitment";
    /// `StartWorkflow {task?, chatId?, workflow?, path?, criteria?, note?}` →
    /// the run: open the thin machine layer under a skill-driven procedure
    /// (issue #46, ADR 0021).
    ///
    /// The run is written at the workflow's entry stage, and the acceptance
    /// criteria it was given are **frozen** with it — a later
    /// [`Self::SET_WORKFLOW_CRITERIA`] is refused, because the goal was agreed
    /// before the work started. `workflow` is a template id the bot offers —
    /// the bundled `development`, or its own `<home>/workflows/<id>.yaml` — and
    /// the template is copied into the run, so editing the file afterwards does
    /// not change a run in flight (ADR 0030). `path` names a route the template
    /// declares (`feature`, `bug-fix`, …): the run starts where that route
    /// starts, freezes the name with the criteria, and never enters a stage the
    /// route excludes (ADR 0073) — a name the template does not declare is
    /// refused by name. A task has one unfinished run; starting a second is
    /// refused by name.
    ///
    /// An agent may start a run only for the chat it is running in: the engine
    /// replaces `chatId` with that chat and derives the task id from it unless
    /// the caller named one.
    ///
    /// The **entry** stage's forge steps run here, before the run is written
    /// (issue #362): `publish-issue` files the task as an issue, or adopts one
    /// the criteria/`note` already name, and records it as the new run's
    /// `publications` row. A step the forge refuses refuses the start — no run
    /// is left behind claiming an issue the forge does not have — while a run
    /// with nowhere to publish to skips it under `on_unavailable` (ADR 0061).
    /// `start` names the start node directly (issue #1206): omitted is the
    /// path's entry or the template's own entry, and an undeclared stage is
    /// refused by name before any run is written.
    pub const START_WORKFLOW: &str = "StartWorkflow";
    /// `GetWorkflowState {task? | chatId? | run?}` → `{run}` (null when the task
    /// has none): the stage a task is in, its loop counts, whether a loop's
    /// documented limit is reached, the frozen criteria, the task's issue
    /// (`issue`, when the run filed or adopted one) and the forge writes the
    /// engine made (`publications`). How a sidepane
    /// reads "this task is in review" without a stream.
    pub const GET_WORKFLOW_STATE: &str = "GetWorkflowState";
    /// `WorkflowWait {action, run? | task?, kind?, reason?, expect?, branch?,
    /// url?, headOid?, source?, filters?, at?, expiresInSecs?, wait?}` →
    /// `{wait, waits, run, ...}`: declare, read or cancel a durable wait on a
    /// workflow run (issue #845). The engine watches the named condition
    /// (pinned-head CI checks, change-request state, a time, an event or a
    /// manual cancel), closes it once on the record with evidence, and wakes
    /// the run's chat exactly once.
    pub const WORKFLOW_WAIT: &str = "WorkflowWait";
    /// `AdvanceWorkflow {run? | task?, stage, edge?, note?}` → the run: record a
    /// stage transition. The machine validates the write — a stage the workflow
    /// declares, a run that has not finished, a stage it is not already in — and
    /// counts the named loop edge up, monotonically. The bot decides where to
    /// go; the engine only remembers it went there.
    ///
    /// The stage being left may also declare forge steps (`publishes`, ADR 0061,
    /// issue #292): the engine runs them here — after the move's own checks and
    /// before the move lands — and records each result in the run's
    /// `publications`, so a refused forge write refuses the move and a retried
    /// one adopts what is already there instead of writing twice (a push comes
    /// first, so a fix round's commits are on the pull request before the next
    /// review). A run with nowhere to publish to — no checkout, not a
    /// repository, a remote that is not GitHub — is the one refusal the template
    /// can forgive: the step's `on_unavailable` (`skip` when omitted) decides
    /// between recording the omission and refusing the move.
    ///
    /// A judged gate's parent may instead deposit the intended destination
    /// (`deposit`, issue #1206): it is held on the run and never shown to the
    /// reviewer, whose `OK` moves the run there and whose `NG` returns the work
    /// to the parent stage with its notes. A deposit alone moves nothing.
    pub const ADVANCE_WORKFLOW: &str = "AdvanceWorkflow";
    /// `SetWorkflowCriteria {run? | task?, criteria}` → the run: freeze the
    /// acceptance criteria. Accepted once (a run started without them), then
    /// refused by name: frozen criteria are never rewritten.
    pub const SET_WORKFLOW_CRITERIA: &str = "SetWorkflowCriteria";
    /// `ListWorkflowRuns {chatId?, active?}` → `{runs}`: every run, newest first,
    /// optionally only the unfinished ones — what a sidepane or a person's audit
    /// reads.
    pub const LIST_WORKFLOW_RUNS: &str = "ListWorkflowRuns";
    /// `RecordWorkflowArtifact {run? | task?, name, summary?, content}` → the
    /// run: hand over a stage's declared deliverable (issue #87).
    ///
    /// The content is written to the run's own durable directory and the row to
    /// the ledger, so the next stage and the reviewer's thread read the artifact
    /// itself rather than a summary the producing turn wrote. The name has to be
    /// one the stage's contract declares (refused by name otherwise), and one
    /// deliverable per stage and name: the artifact is what crossed the
    /// boundary, not a scratchpad.
    pub const RECORD_WORKFLOW_ARTIFACT: &str = "RecordWorkflowArtifact";
    /// `RecordWorkflowMerge {run? | task?, url, head_oid?, method?}` → `{run,
    /// publication, artifact, transition}`: record the agent's verified merge
    /// receipt in the `merge` stage (issue #844). The agent merged with the
    /// checkout remote's forge CLI; the engine verifies the approval verdict
    /// that entered the stage, the URL against the checkout remote's repository
    /// (forge-agnostic, https), the pinned head and any covering `publish-pr`
    /// row, then writes the `merge` publication and `merge-receipt` deliverable
    /// and lets the stage move to `done`. Refused by name with nothing written
    /// when any check fails.
    pub const WORKFLOW_MERGE: &str = "WorkflowMerge";
    /// `StartWorkflowReview {run? | task?, subbot?}` → `{thread, run}`: open the
    /// reviewer subbot's thread on the stage the run is in (ADR 0046 §7-9,
    /// issue #240).
    ///
    /// The thread is a chat of the task — a child of the chat that did the
    /// work, running as the reviewer subbot with that actor's own read-only
    /// setting and normal conversation configuration — recorded in the ledger
    /// by role before its brief is sent.
    /// It persists across this task's review rounds. That construction is the
    /// separation: the implementer's thread is never offered a verdict, the
    /// ledger refuses one from any chat but the recorded review thread, and the
    /// review thread is refused every write but the verdict. Refused by name
    /// while a declared deliverable is missing, on a stage that declares no
    /// judgment, and while this stage already has an unspent verdict.
    pub const START_WORKFLOW_REVIEW: &str = "StartWorkflowReview";
    /// `RecordWorkflowVerdict {verdict, outcome?, reason, inputs?, scores?,
    /// run? | task?, judge?}` → the run: record a judgment of the stage the run
    /// is in (issue #87).
    ///
    /// The verdict is `advance`, `loopBack` or `escalate`, with the reason and
    /// the artifact names it rested on; the ledger keeps it with the thread and
    /// subbot that produced it. A judged stage that declares `outcomes` (issue
    /// #419) also takes `outcome`, one of its declared names, and the template
    /// routes it to its own next stage — a name the stage does not declare is
    /// refused by name with nothing moved or counted. A verdict from any chat
    /// but the run's recorded review thread is refused by name — separation is
    /// identity, not instruction text — and one is spent by the move it allowed.
    /// `escalate` is a durable outcome: the run does not move on it, and the
    /// person decides.
    pub const RECORD_WORKFLOW_VERDICT: &str = "RecordWorkflowVerdict";
    /// `StartWorkflowFanOut {run? | task?, children, join?, quorum?}` →
    /// `{fanout, run}`: build independent child executions of the stage the run
    /// is in, and record their identities (issue #89).
    ///
    /// Each child is a chat the engine makes here — a child of the chat that did
    /// the work, read-only unless the caller asked otherwise, no bot, marked
    /// with `ZERON_WORKFLOW_CHILD=<child id>` — so the tool surface that could
    /// move or certify the run is absent by construction. A child reports with
    /// `workflow_child_report` alone. Each child also runs in the checkout its
    /// `cwd` names, or in the work chat's own when it names none, and the
    /// ledger records which (issue #143): the engine honors a worktree path, it
    /// does not make one. Asking twice for the same stage and visit
    /// returns the same fan-out and sends only the briefs a crash left unsent,
    /// so a restart never duplicates a child that already ran.
    pub const START_WORKFLOW_FAN_OUT: &str = "StartWorkflowFanOut";
    /// `RecordWorkflowChildOutcome {child?, outcome, reason?, content?}` →
    /// `{child, run}`: write down what one child ended with (issue #89).
    ///
    /// The content is written to the run's own directory and the row to the
    /// ledger, so the join reads an immutable reference. A child records its
    /// own; the chat walking the run may record `failed` or `cancelled` for one
    /// that cannot report, never `succeeded` on its behalf.
    pub const RECORD_WORKFLOW_CHILD_OUTCOME: &str = "RecordWorkflowChildOutcome";
    /// `JoinWorkflowFanOut {run? | task?}` → `{fanout, run}`: collect the
    /// children of the stage the run is in (issue #89).
    ///
    /// The join is the machine's, not the prose's: it refuses while a child it
    /// has not heard from is running (naming it) and while the declared rule —
    /// `all`, `any` or `quorum` — is unsatisfied (naming the children that
    /// failed). Children still running under `any`/`quorum` are cancelled with
    /// the join's reason, so every child ends with an outcome on the record, and
    /// a stage does not advance on an unjoined fan-out.
    pub const JOIN_WORKFLOW_FAN_OUT: &str = "JoinWorkflowFanOut";
    /// `AbandonWorkflowFanOut {run? | task?, reason}` → `{fanout, run}`: give up
    /// on the children of the stage the run is in, on the record (issue #89).
    ///
    /// A child that will never report must not hang the parent, and a join that
    /// silently timed out would be the silence the ledger exists to prevent: the
    /// reason is recorded, the running children are cancelled with it, and the
    /// stage may move on with the abandonment visible.
    pub const ABANDON_WORKFLOW_FAN_OUT: &str = "AbandonWorkflowFanOut";
    /// `StartTask {botId?, parentChatId?, title, brief, workflow?, criteria?,
    /// project?, issue?}` → `{task, thread, run}`: open one unit of work — a
    /// durable container with the thread doing it (issue #47, ADR 0022).
    /// `issue` links the task to a GitHub issue up front (issue #861): its URL
    /// or `owner/repo#N`; a workflow's `publish-issue` fills it when absent.
    ///
    /// A task is pure data, never a third executor: execution stays a bot's and a
    /// chat's. The thread is started through the same machinery `SpawnBotThread`
    /// uses (same limits, same durable send, same `[result for …]` return), and
    /// the task records which piece of work it belongs to. `workflow` attaches a
    /// template the bot offers — the bundled `development`, or its own
    /// `<home>/workflows/<id>.yaml` (ADR 0030); with one attached the `criteria` are
    /// **required** and frozen with the task, and a run is opened at the
    /// workflow's entry stage with this task's id, so the stage and the agreed
    /// goal belong to the same unit of work. Without one the task is plain:
    /// research, an investigation, a one-off — no stages, no frozen goal.
    ///
    /// An agent starts tasks only as the bot whose conversation is calling; a
    /// child thread holds no tasks (`create_thread` is the conversation's).
    pub const START_TASK: &str = "StartTask";
    /// `ListTasks {botId?, chatId?, open?}` → `{tasks}`, newest first: a bot's
    /// units of work with their status (open, inProgress, waitingUser, done,
    /// cancelled), the threads they hold, and — for a workflow task — its stage
    /// and run. What a sidepane lists per bot. An agent reads its own bot's.
    pub const LIST_TASKS: &str = "ListTasks";
    /// `SetTaskStatus {task, status}` → `{task}`: move a task along
    /// (`open`/`inProgress`/`waitingUser`/`done`/`cancelled`). `done` and
    /// `cancelled` close it: the row keeps every thread it held, and a closed
    /// task does not move again. An agent moves only its own bot's tasks.
    pub const SET_TASK_STATUS: &str = "SetTaskStatus";
    /// `SetTaskIssue {task, issue?}` → `{task}`: link, replace or clear the
    /// task's GitHub issue (issue #861). `issue` is a GitHub issue URL or
    /// `owner/repo#N`; absent/empty clears the link. An agent changes only its
    /// own bot's tasks.
    pub const SET_TASK_ISSUE: &str = "SetTaskIssue";
    /// `GetWorkflowSkill {workflow?, chatId?}` → the template itself — `{id, title,
    /// entry, terminal, stages, loops, contracts, skill, skillFile}`: a
    /// workflow's procedure as data, and the stage names it will accept.
    /// `development` is the one this engine ships (implement → review → fix
    /// loop → merge-proposal → merge → done); a bot's own templates live in its home
    /// (ADR 0030, [`Self::LIST_WORKFLOW_TEMPLATES`]). A template whose
    /// procedure file is missing is refused by name rather than served empty.
    pub const GET_WORKFLOW_SKILL: &str = "GetWorkflowSkill";
    /// `ListWorkflowTemplates {chatId?}` → `{templates, rejected}`: what the
    /// bot behind `chatId` can choose from (issue #145) — the bundled
    /// `development` (unless the bot's `developmentWorkflow` setting is off,
    /// issue #999) plus every `<home>/workflows/*.yaml` that loads — with each
    /// template's stages, counted edges and contracts, and the files that are
    /// there but could not be offered, each with its reason.
    ///
    /// An agent-visible read: a bot that writes a template reads it back the
    /// same way a person's sidepane does, and a file that does not load is
    /// named rather than silently missing.
    pub const LIST_WORKFLOW_TEMPLATES: &str = "ListWorkflowTemplates";
    /// `ListWorkflowUpdates {}` → `{updates}`: every locally modified seeded
    /// `development` workflow pair across this device's bot homes (issue #849),
    /// each with its bundled/local hashes and a per-file diff the app can show.
    pub const LIST_WORKFLOW_UPDATES: &str = "ListWorkflowUpdates";
    /// `UpdateWorkflowSeed {botId, templateId?}` → `{updated}`: explicitly
    /// overwrite a bot's locally modified seeded workflow files with the
    /// engine's bundled pair (issue #849). Never touches an unmarked person
    /// file or resurrects a deleted one.
    pub const UPDATE_WORKFLOW_SEED: &str = "UpdateWorkflowSeed";
    /// `KeepWorkflowSeed {botId, templateId?}` → `{kept}`: record "Keep mine"
    /// for the current bundled/local hashes, leaving the local file as it is
    /// and keeping the update notice quiet until either side changes (issue
    /// #849).
    pub const KEEP_WORKFLOW_SEED: &str = "KeepWorkflowSeed";
    /// `GetBotDashboard {botId}` → `{dashboard}`: the bot's own Dashboard
    /// script (issue #425, Phase 2), read from `dashboard.luau` in its home
    /// on the device that holds it — `{botId, state, stamp, source?, error?,
    /// file}`. `state` is `missing` (the app draws the default Dashboard),
    /// `ready` (the script, with the `stamp` it was read at) or `broken`
    /// (`error` saying why, in words a person can act on). The read is
    /// device-addressed (`targetDeviceId`): a script lives in one home, and
    /// the app asks that device for it, so the same file arrives whichever
    /// device shows the Dashboard.
    pub const GET_BOT_DASHBOARD: &str = "GetBotDashboard";
    /// `ListBotDashboards {botIds?}` → `{dashboards}`: every bot's script, or
    /// the named ones, each as [`Self::GET_BOT_DASHBOARD`] answers. A
    /// Dashboard reading many bots in one go (a template's "needs you"
    /// surface) reads this rather than one call a bot.
    pub const LIST_BOT_DASHBOARDS: &str = "ListBotDashboards";
    /// `WatchBotDashboard {botId}` → the bot's script, current value first,
    /// then a frame whenever the file changed: the hot reload a Dashboard
    /// follows. A frame is the same `{botId, state, stamp, …}` as
    /// [`Self::GET_BOT_DASHBOARD`], so a rewritten script replaces the one on
    /// screen at its next stamp, and a deleted one falls back to the default.
    pub const WATCH_BOT_DASHBOARD: &str = "WatchBotDashboard";
    /// `GetUsageReport {botId?, from?, to?, days?, timezone?, utcOffsetMinutes?}`
    /// → a [`zeron_proto::UsageReport`]: token usage and USD API-equivalent
    /// cost from the engine-local store, grouped by local day, bot, model and
    /// day×provider. Cost is `null` when no record could be priced.
    pub const GET_USAGE_REPORT: &str = "GetUsageReport";
    /// `ListBots {includeBackend?}` → `{bots}`: the bots this profile knows, each
    /// with its id, name, whether it is archived, and the device its turns run
    /// on. With `includeBackend: true` each row also carries `backend` and
    /// `pinned` (whether the bot pins its own model rather than falling back to
    /// the shared default) — the light model listing of issue #611.
    ///
    /// An agent-visible read (an agent has to know who it can write to), so its
    /// default says only what a sender needs; the home paths stay on the app's
    /// own `WatchBots`.
    pub const LIST_BOTS: &str = "ListBots";
    /// `MessageBot {bot | botId | name, text, reply?, fromChatId?}` →
    /// `{turnId, botId, chatId}`: loose, natural-language mail from one bot to
    /// another (ADR 0008).
    ///
    /// Asynchronous by construction: the message is written to the recipient's
    /// turn queue and this answers at once — the sender never waits, and the
    /// answer, when there is one, arrives later as a `[reply from …]` turn in
    /// the sender's own conversation.
    ///
    /// Refused by name (never silently dropped): an unknown bot, an archived
    /// one, a name that fits two bots, a bot whose turns run on another device,
    /// and a sender that is not writing from a bot's own conversation.
    pub const MESSAGE_BOT: &str = "MessageBot";
    /// `StartCollaboration {title, brief?, members, outcomeMode?, fromChatId?}`
    /// → `{id, chatId, collaboration, invited}`: a host bot opens a shared
    /// transcript — a chat of its own conversation's device and project — and
    /// invites other bots into it (issue #159).
    ///
    /// No member is copied into another's conversation: each invited bot is
    /// woken in the shared chat by one `[invitation from …]` turn, and the
    /// person reads the thread as one conversation they are part of.
    ///
    /// `outcomeMode` is the host's declaration of what the outcome is for
    /// (issue #303): `input` (the default) wakes the host to integrate it and
    /// report, and `passthrough` — a pure delegation, where the answer is the
    /// person's answer — posts the closer's last words into the host's own
    /// conversation as its close, with no model turn after it. An unknown mode
    /// is refused rather than read as the default.
    pub const START_COLLABORATION: &str = "StartCollaboration";
    /// `CollaborationSay {collaborationId?, to, text?, reply?, expectsReply?,
    /// expectationId?}` → `{turnId, chatId, botId, botTurns, turnBudget}`: one
    /// member hands the shared thread's turn to another (issue #159).
    ///
    /// Only the chat that is the collaboration speaks here, and as the member
    /// whose turn the queue stamped: a call cannot claim another bot's name.
    /// A turn wakes exactly its addressee, which is why two bots cannot talk
    /// past each other — an unaddressed turn does not exist.
    ///
    /// What the sender said is its run's final text, already its own utterance
    /// in the transcript (issue #254). The call is the hand-off and `text` is
    /// optional — a short addressed note — so a report is written once, in the
    /// words the turn ends with.
    pub const COLLABORATION_SAY: &str = "CollaborationSay";
    /// `DeclineCollaboration {collaborationId?, reason?}` → `{collaboration,
    /// hostTold}`: an invited member says it will not join (issue #159), and
    /// the host reads that as an `[invite declined by …]` turn — silence is
    /// not a decline.
    pub const DECLINE_COLLABORATION: &str = "DeclineCollaboration";
    /// `CloseCollaboration {collaborationId?}` → `{collaboration}`: the host
    /// ends the shared thread, and its chat is archived so no further turn is
    /// delivered (issue #159). Membership is kept: a closed thread is history.
    pub const CLOSE_COLLABORATION: &str = "CloseCollaboration";
    /// `ListCollaborations {botId?, chatId?, openOnly?}` →
    /// `{collaborations}`: the shared threads this device knows, newest first
    /// (issue #159).
    pub const LIST_COLLABORATIONS: &str = "ListCollaborations";
    /// `ListReplyExpectations {chatId?, includeClosed?, limit?}` →
    /// `{expectations}`: the durable waits a conversation is holding — the
    /// questions it asked other bots and has no answer to yet (issue #79).
    ///
    /// An agent reads what its own conversation is waiting on; the app reads
    /// every row (the sender's waiting surface). A closed row says how the wait
    /// ended: `answered`, `declined`, `cancelled` or `undeliverable`.
    pub const LIST_REPLY_EXPECTATIONS: &str = "ListReplyExpectations";
    /// `DeclineReply {expectationId, reason?, fromChatId?}` → `{expectation,
    /// alreadyClosed, senderTold}`: the bot that was asked says it will not
    /// answer. The wait closes as `declined` (never `answered`), and the asking
    /// bot is told with one `[declined by …]` turn — silence is not a decline.
    pub const DECLINE_REPLY: &str = "DeclineReply";
    /// `CancelReply {expectationId, fromChatId?}` → `{expectation,
    /// alreadyClosed}`: the asking bot no longer needs the answer, and closes
    /// its own wait. The recipient is not told; nothing was owed to it.
    pub const CANCEL_REPLY: &str = "CancelReply";
    /// `MentionBots {chatId, text, title?}` → `{mentions, unresolved}`: hand a
    /// message to every bot it names with `@handle`, from any conversation. Each
    /// named bot gets one `[mention in …]` turn in its own conversation (or
    /// `[mention]` when the message was typed there), and its reply is posted
    /// back into `chatId` attributed to it. `title` names the conversation in
    /// that label when the caller knows a better one than the chat row's own. A
    /// handle that names no bot — or
    /// more than one — is refused by name in `unresolved`, and nothing is
    /// created for it: no bot, no chat, no turn.
    pub const MENTION_BOTS: &str = "MentionBots";
    /// `NewBot {name, purpose?, harness, model?, reasoning?, projects?}` → the
    /// bot row: the settings bot creates a bot.
    ///
    /// The settings bot is the one bot Crosspond ships with, and the only way a
    /// bot is made (there is no creation form). This is its own call: the id is
    /// minted by the engine (an agent has no id to hand out), `purpose` becomes
    /// the new bot's `BOTS.md`, the named projects are linked, and its
    /// conversation is made and greeted with one `[message from Settings]`
    /// turn — so the row, the conversation and the first turn all exist before
    /// this answers.
    ///
    /// Agent-only, and only from the settings bot's own conversation: any other
    /// caller is refused by name (the app has `CreateBot`). A binding the device
    /// does not offer, an empty name, and a project that does not exist here are
    /// refused too, never guessed.
    pub const NEW_BOT: &str = "NewBot";
    /// `BotSettings {bot?, includeAvailable?}` → one bot's configuration, for
    /// the settings bot: name, id, whether its turns run here, its binding, its
    /// linked projects (with the project's name, folder and whether it is here),
    /// whether it is archived (`archivedAt`), its thread limits and send mode
    /// with their device and resolved tiers (issues #406, #428, #612), its
    /// skills and MCP servers. `bot` is an id, a unique id prefix, or an exact
    /// name; without one it answers for the settings bot itself. `includeAvailable`
    /// defaults true; false drops the device-wide `skills.available` list and
    /// the MCP server snapshot (`mcpServers.available`/`native`), leaving what
    /// the bot actually holds (issue #611). Read-only: changing the binding is
    /// `SetBotBinding`, which the same caller may also send; thread limits,
    /// send mode and archive are the person's alone (issue #612).
    pub const BOT_SETTINGS: &str = "BotSettings";
    pub const WATCH_SIDEBAR_PREFERENCES: &str = "WatchSidebarPreferences";
    pub const WATCH_DEVICES: &str = "WatchDevices";
    pub const WATCH_SESSIONS: &str = "WatchSessions";
    /// Spaces registry (device+folder pairs) from the workspace doc.
    pub const WATCH_SPACES: &str = "WatchSpaces";
    /// Entity mutations against the workspace doc (feature-inventory §2 DataRpc).
    /// Params are tagged `{op: createChat|createSpace|renameSpace|setSpaceIcon|
    /// deleteSpace|renameChat|setChatArchived|deleteChat|renameDevice|removeDevice|
    /// markChatSeen, …}`.
    pub const MUTATE: &str = "Mutate";
    /// This engine's identity → `{deviceId}` (IPC-only; never relay-forwarded —
    /// the answer is about whichever engine you are directly connected to).
    pub const LOCAL_DEVICE: &str = "LocalDevice";
    /// This engine runtime's fixed device and workspace identity.
    pub const ENGINE_INFO: &str = "EngineInfo";
    /// What a device's machine can say about itself (OS, CPU, memory,
    /// storage, GPU, load, battery, Crosspond's version): `{targetDeviceId?}` →
    /// `DeviceStats`. Another of the account's devices answers through its
    /// relay within a few seconds, or the call says it's offline or too old.
    pub const DEVICE_STATS: &str = "DeviceStats";
    /// The devices this machine lets into its direct listener, and the
    /// pairing asks waiting for a person (`{targetDeviceId?}` → `{devices,
    /// requests, listening}`). A host answers for itself; another device
    /// answers through its relay.
    pub const LIST_DIRECT_DEVICES: &str = "ListDirectDevices";
    /// Approve (`{requestId, approve: true}`) or refuse one pairing ask, and
    /// revoke a paired device (`{deviceId}` → `{ok}`). A person's click on
    /// the host machine ([`LIST_DIRECT_DEVICES`]'s peer).
    pub const RESOLVE_DIRECT_DEVICE: &str = "ResolveDirectDevice";
    /// The Crosspond hosts this machine can see on its tailnet (issue #436
    /// §2): `{}` → `{hosts: [{name, host, port, platform, url}], provider}`,
    /// `provider` `"tailscale"` or `"none"`. Listing only: a person still
    /// approves each pairing. Answered where the tailnet is, so another
    /// device's answer is that device's sweep (`{targetDeviceId?}`).
    pub const SCAN_DIRECT_HOSTS: &str = "ScanDirectHosts";
    /// What a pasted `crosspond-sync://…` string claims: `{pairing}` →
    /// `{host, port, name, url, reachable, problem?}`. The string is a
    /// credential, so it is never echoed; a string with no `name=` takes the
    /// name the host's `/healthz` answers, so a manual pairing names the
    /// machine too (issue #436 §4).
    pub const VALIDATE_DIRECT_PAIRING: &str = "ValidateDirectPairing";
    /// The hosts *this device* paired with (issue #436 §3): `{}` →
    /// `{hosts: [{id, name, address, platform?, active, seenAt?}], active?, local}`.
    /// `local` says no remote host is active (this machine is); `active` is
    /// absent then (issue #826). A row never carries its pairing string, which
    /// is a credential; this device's own book alone ([`crate::local_only`]),
    /// so a peer cannot read one.
    pub const LIST_DIRECT_HOSTS: &str = "ListDirectHosts";
    /// Add a host from a pasted `crosspond-sync://…` string
    /// (`{pairing, name?, platform?}` → the row), or replace the row at the
    /// same address.
    pub const ADD_DIRECT_HOST: &str = "AddDirectHost";
    /// Work with one of them from now on: `{id}` → `{ok, active}`. The
    /// engine dials the active host when it starts.
    /// Ask a paired host to approve this engine as a peer (issue #1200):
    /// `{id}` → `{ok, outcome: "approved" | "refused" | "timed_out", id?}`.
    /// The host's person approves the ask in Settings → Devices there; the row
    /// then carries the peer bearer and the host's engine device id.
    pub const ENROLL_DIRECT_PEER: &str = "EnrollDirectPeer";
    pub const ACTIVATE_DIRECT_HOST: &str = "ActivateDirectHost";
    /// Work locally (this machine) instead of a paired host: `{}` →
    /// `{ok, active: null, local: true}`. Every paired host stays in the
    /// book for switching back (issue #826).
    pub const DEACTIVATE_DIRECT_HOST: &str = "DeactivateDirectHost";
    /// Forget one: `{id}` → `{ok}`. Its string goes with it; the host's own
    /// list is unchanged (that is the host's `ResolveDirectDevice`).
    pub const REMOVE_DIRECT_HOST: &str = "RemoveDirectHost";
    /// Readiness barrier for the engine runtime. The call completes once stores
    /// and journals are assembled, or fails with the assembly error.
    pub const ENGINE_READY: &str = "EngineReady";
    /// Ask a headless IPC owner to drain its runtime and exit successfully.
    /// Headed IPC owners do not implement this method: closing another app's
    /// engine behind its windows would leave that process unusable.
    pub const STOP_ENGINE: &str = "StopEngine";
    /// "Keep Crosspond running after you quit": `{ keepRunningAfterQuit }`
    /// (the background engine's; this device's app only).
    pub const GET_BACKGROUND_SETTINGS: &str = "GetBackgroundSettings";
    pub const SET_BACKGROUND_SETTINGS: &str = "SetBackgroundSettings";
    /// A quitting app asks what's still working: `{ keepRunning, working }`.
    pub const QUIT_CHECK: &str = "QuitCheck";
    /// The app quits with the setting off: the engine stops once nothing is
    /// pending; `{ stopWork: true }` stops the chats still working first.
    pub const APP_QUITTING: &str = "AppQuitting";
    /// Headless IPC only: stop starting work ahead of a Cloud sleep (the
    /// edge runs `zeron quiesce` before stopping the machine). Replies
    /// `{"quiesced":true}` or `{"quiesced":false,"busy":"<why>"}`.
    pub const QUIESCE_FOR_SLEEP: &str = "QuiesceForSleep";
    pub const AUTH_STATUS: &str = "AuthStatus";
    /// One-time local→synced profile import: what's importable (unary).
    pub const LOCAL_IMPORT_STATUS: &str = "LocalImportStatus";
    /// One-time local→synced profile import: run it (stream of progress items).
    pub const IMPORT_LOCAL_WORKSPACE: &str = "ImportLocalWorkspace";
    // Repos / worktrees / folders (ControlRpc, relay-forwardable).
    pub const LIST_REPOS: &str = "ListRepos";
    pub const ADD_REPO: &str = "AddRepo";
    pub const CLONE_REPO: &str = "CloneRepo";
    /// `RegisterProject {url, bot?}` → `{project, alreadyRegistered, cloned,
    /// linkedBotId?}`: clone (or reuse) a GitHub repository, register it as a
    /// project on this device, and link it to the target bot when named.
    pub const REGISTER_PROJECT: &str = "RegisterProject";
    pub const CREATE_REPO: &str = "CreateRepo";
    pub const LIST_BRANCHES: &str = "ListBranches";
    pub const LIST_REFS: &str = "ListRefs";
    pub const LIST_GIT_HISTORY: &str = "ListGitHistory";
    /// Fuzzy commit-subject / SHA search over the complete public history.
    pub const SEARCH_GIT_HISTORY: &str = "SearchGitHistory";
    /// Resolve hosted profile images for a page of Git commit authors.
    pub const RESOLVE_GIT_AVATARS: &str = "ResolveGitAvatars";
    /// Update remote-tracking refs without changing HEAD, the index, or files.
    pub const FETCH_ALL: &str = "FetchAll";
    pub const SWITCH_REF: &str = "SwitchRef";
    pub const LIST_FOLDERS: &str = "ListFolders";
    pub const GET_WORKTREE_SETTINGS: &str = "GetWorktreeSettings";
    pub const SET_WORKTREE_SETTINGS: &str = "SetWorktreeSettings";
    /// `GetThreadLimits {}` → `{settings, resolved}`: this device's thread
    /// limits for bots (issue #406) — the tier under a bot's own overrides —
    /// and the numbers a bot with no override is actually held to.
    pub const GET_THREAD_LIMITS: &str = "GetThreadLimits";
    /// `SetThreadLimits {settings: {openPerBot?, maxPerTask?}}` → the status
    /// `GetThreadLimits` answers: this device's defaults. Every field absent is
    /// the built-in default (6, 12); a value out of its range (1..=24,
    /// 1..=48) is refused by name, never clamped, and there is no zero and no
    /// "unlimited" — the caps exist so a bot that delegates has a bound. There
    /// is no per-turn cap any more (issue #453): what one turn started refused
    /// ordinary work, and the open cap already bounds a runaway loop.
    ///
    /// The person's, not an agent's: raising a bot's fan-out is a decision about
    /// what it may do unattended, which is Settings → Bots'.
    pub const SET_THREAD_LIMITS: &str = "SetThreadLimits";
    /// `GetSendMode {}` → `{settings, resolved}`: this device's send mode
    /// (issue #428) — what a message typed while a turn runs does here, the
    /// tier under a bot's own choice — and the mode a chat with no bot above
    /// it actually sends with. `settings` is absent when nobody chose here.
    pub const GET_SEND_MODE: &str = "GetSendMode";
    /// `SetSendMode {mode: "queue" | "steer" | nil}` → the status
    /// `GetSendMode` answers: this device's default for plain chats, and what
    /// a bot that chose nothing follows. `nil` clears it back to the built-in
    /// default (steer). The person's, not an agent's — the choice is how a
    /// person drives the turn that is running.
    pub const SET_SEND_MODE: &str = "SetSendMode";
    /// The device's browse roots: home plus mounted drives/volumes.
    pub const LIST_DRIVES: &str = "ListDrives";
    /// Folders under the host's home by name (new-project picker).
    pub const SEARCH_HOME_FOLDERS: &str = "SearchHomeFolders";
    /// The new-project picker closed: drop the host's home index if unpinned.
    pub const RELEASE_HOME_FOLDER_SEARCH: &str = "ReleaseHomeFolderSearch";
    /// Fuzzy relative-path search rooted in a known chat or space checkout.
    pub const SEARCH_FILES: &str = "SearchFiles";
    // Device-local workspace filesystem operations. All are relay-forwardable;
    // WatchWorkspaceFiles is the only streaming method in this group.
    pub const LIST_WORKSPACE_DIRECTORY: &str = "ListWorkspaceDirectory";
    pub const SEARCH_WORKSPACE_FILES: &str = "SearchWorkspaceFiles";
    /// Start or keep alive a workspace's search index (fire-and-forget warm).
    pub const WARM_WORKSPACE_SEARCH: &str = "WarmWorkspaceSearch";
    /// Plain-text search over a workspace's file contents.
    pub const SEARCH_WORKSPACE_CONTENT: &str = "SearchWorkspaceContent";
    pub const READ_WORKSPACE_IMAGE: &str = "ReadWorkspaceImage";
    pub const READ_WORKSPACE_FILE: &str = "ReadWorkspaceFile";
    pub const MOVE_WORKSPACE_ENTRY: &str = "MoveWorkspaceEntry";
    pub const DELETE_WORKSPACE_ENTRY: &str = "DeleteWorkspaceEntry";
    /// An empty file or folder at a new path (never replacing one).
    pub const CREATE_WORKSPACE_ENTRY: &str = "CreateWorkspaceEntry";
    pub const WRITE_WORKSPACE_FILE: &str = "WriteWorkspaceFile";
    pub const WATCH_WORKSPACE_FILES: &str = "WatchWorkspaceFiles";
    pub const CREATE_WORKTREE: &str = "CreateWorktree";
    pub const DELETE_WORKTREE: &str = "DeleteWorktree";
    // Project Actions are private state on the device that owns the project.
    pub const LIST_PROJECT_ACTIONS: &str = "ListProjectActions";
    pub const UPSERT_PROJECT_ACTION: &str = "UpsertProjectAction";
    pub const DELETE_PROJECT_ACTION: &str = "DeleteProjectAction";
    pub const RUN_PROJECT_ACTION: &str = "RunProjectAction";
    // A chat's background processes (`Session::background_tasks`) live in
    // its host's runtime: `{chatId, taskId}`, relay-forwardable.
    pub const STOP_BACKGROUND_TASK: &str = "StopBackgroundTask";
    pub const READ_BACKGROUND_TASK_OUTPUT: &str = "ReadBackgroundTaskOutput";
    /// `{chatId, taskIds, waiting?}` → `{matched, unmatched}`: the agent says
    /// it waits on these of its background processes (or, `waiting` false,
    /// no longer), so its turn's end reads as a wait (Crosspond's MCP
    /// `wait_on_background`). An agent's always names its own chat. Refused
    /// where the runtime doesn't wake its agent when the work ends. Local:
    /// an agent's MCP server dials its chat's host.
    pub const AWAIT_BACKGROUND: &str = "AwaitBackground";
    /// `{chatId}` → `{stopped}`: the person's Stop waiting: the processes the
    /// agent said it waits on no longer hold the chat (its background agents
    /// still do). Relay-forwardable, to the chat's host.
    pub const STOP_WAITING: &str = "StopWaiting";
    /// Delegated work (`zeron_proto::delegation`), kept by the parent's host.
    /// `{chatId, childChatId, messageId, mode?, completionWake?, title?}` →
    /// `DelegatedTask`: the parent `chatId` is about to send its child this
    /// message. An agent's always names its own chat. Local, like
    /// `AWAIT_BACKGROUND`.
    pub const REGISTER_DELEGATED_TASK: &str = "RegisterDelegatedTask";
    /// `{chatId, index, handedChatId, title?, message?}` → `{ok}`: request
    /// `index` of the Crosspond call `chatId`'s agent is making is that chat, for
    /// its transcript to open. An agent's always names its own chat. Local.
    pub const NOTE_HANDED: &str = "NoteHanded";
    /// `{chatId, taskId, action, status?}` → `{ok}`: `cancel` (stops the
    /// child), `acknowledge` (a tool returned its result), `async` (a wait
    /// gave up), `discard` (its message wasn't sent). Local.
    pub const UPDATE_DELEGATED_TASK: &str = "UpdateDelegatedTask";
    /// `{chatId}` → `[DelegatedTaskView]`, oldest first. Relay-forwardable, to
    /// the parent's host.
    pub const LIST_DELEGATED_TASKS: &str = "ListDelegatedTasks";
    /// → `{enabled, chosen}`; `{enabled}` sets it: whether this device's
    /// agents delegate in the background. Relay-forwardable.
    pub const GET_ASYNC_DELEGATION: &str = "GetAsyncDelegation";
    pub const SET_ASYNC_DELEGATION: &str = "SetAsyncDelegation";
    /// `{chatId, toolId, offset}` → `ToolOutputChunk`: one command's whole
    /// output, from the run journal of the device that ran it, redacted;
    /// relay-forwardable (target the chat's host).
    pub const READ_TOOL_OUTPUT: &str = "ReadToolOutput";
    // Terminals (ControlRpc, relay-forwardable; SubscribeTerminal streams).
    pub const OPEN_TERMINAL: &str = "OpenTerminal";
    pub const SUBSCRIBE_TERMINAL: &str = "SubscribeTerminal";
    pub const WRITE_TERMINAL: &str = "WriteTerminal";
    pub const RESIZE_TERMINAL: &str = "ResizeTerminal";
    pub const CLOSE_TERMINAL: &str = "CloseTerminal";
    /// Whether closing a terminal would end a program running in it.
    pub const TERMINAL_STATUS: &str = "TerminalStatus";
    /// `{command, cwd?, chatId?, timeoutMs?, background?}` → `RunOutcome`:
    /// one shell command run to its end on the target device (no PTY, no
    /// session), its output capped and its process group killed at the
    /// timeout; with `background`, → `CommandStatus` of one left running.
    /// Relay-forwardable, as are the three below (Crosspond MCP's `run_command`,
    /// `command_output`, `stop_command`, `list_commands`).
    pub const RUN_COMMAND: &str = "RunCommand";
    /// `{id, tail?, waitMs?}` → `CommandStatus`: a background command's output
    /// since it was last read, and whether it still runs. With `waitMs` (at
    /// most 600000), waits up to that long for a running command to end before
    /// answering; omitted/0 answers at once.
    pub const READ_COMMAND_OUTPUT: &str = "ReadCommandOutput";
    /// `{id}` → `CommandStatus`: stop a background command and all it started.
    pub const STOP_COMMAND: &str = "StopCommand";
    /// `{chatId?}` → `[CommandStatus]`: the background commands a chat started.
    pub const LIST_BACKGROUND_COMMANDS: &str = "ListBackgroundCommands";
    /// `{chatId}` → stream of `[CommandStatus]`: [`LIST_BACKGROUND_COMMANDS`]
    /// now and each time one starts or ends. The chat's host follows its
    /// agent's commands on other devices with it (its background band).
    pub const WATCH_BACKGROUND_COMMANDS: &str = "WatchBackgroundCommands";
    /// `{action, owner?, ...}` → the task's or thread's GUI machine (issue
    /// #412): `start`, `status`, `list`, `stop`, `run`, `tree`, `find`,
    /// `activate`, `setValue`, `setText`, `focus`, `scroll`, `key`, `click`,
    /// `screenshot`, `ticket`. The machine runs on the device the task is
    /// worked on; `Desktop*` below is the lifecycle half the engine owns (the
    /// reaper, the cap, the viewer), this is the operation half.
    pub const DESKTOP: &str = "Desktop";
    /// `{owner?|chatId?}` → `Desktop` (or null): a machine, without starting one.
    pub const DESKTOP_STATUS: &str = "DesktopStatus";
    /// `{}` → `[Desktop]`: every GUI machine this device holds, for a viewer
    /// list and for the cap. Each row carries its summary plus `title` (the
    /// owning task's or thread's) and `chat` (a chat id that resolves back to
    /// that owner), so a list can say whose a machine is and open it (issue
    /// #518). Reading the list never starts a machine.
    pub const DESKTOP_MACHINES: &str = "DesktopMachines";
    /// `{owner?|chatId?, why?}` → `{ok}`: stop one machine and give its
    /// resources back.
    pub const DESKTOP_STOP: &str = "DesktopStop";
    /// `{owner?|chatId?}` → `{ticket, owner, width, height, expiresInSeconds}`:
    /// a short-lived way into the unauthenticated loopback display, which is
    /// what keeps it inside Crosspond's own authentication.
    ///
    /// A ticket is **spent by its first use** (`WatchDesktop`,
    /// `DesktopFrames`, `Desktop`'s `screenshot`): the string that opened one
    /// connection cannot open a second. There is no `url`, because the RFB port
    /// speaks no HTTP and the engine — not the machine — is what a viewer talks
    /// to.
    pub const DESKTOP_TICKET: &str = "DesktopTicket";
    /// `{ticket}` → stream of `{width, height, x, y, w, h, rgba}`: the live
    /// display, a whole frame first and then only the rectangles that changed
    /// (base64 RGBA). The stream ends when the connection drops or the ticket's
    /// machine stops; the ticket is spent when the stream opens.
    pub const WATCH_DESKTOP: &str = "WatchDesktop";
    /// `{owner?|chatId?}` → `{png, width, height, ticket, expiresInSeconds}`:
    /// one frame as PNG, for a caller that wants a still rather than a stream
    /// (and the fallback a viewer can use when a stream cannot open). The
    /// ticket it answers with is fresh and unspent, so a caller may follow it.
    pub const DESKTOP_FRAMES: &str = "DesktopFrames";
    /// `{owner?|chatId?, on}` → `{taken}`: the person takes the machine's
    /// pointer and keyboard (or gives them back). While `on`, every agent input
    /// call is refused with a reason, so a person dragging a slider is not
    /// fought by an agent's click.
    pub const DESKTOP_TAKEOVER: &str = "DesktopTakeover";
    /// `{owner?|chatId?, kind, ...}` → `{ok}`: the person's own input from the
    /// viewer. `pointer` (`x`, `y`, `buttons?`, `wheel?`), `key` (a chord in
    /// `key`), or `key_event` (`keysym`, `down`). Not refused by a takeover:
    /// this is the takeover.
    pub const DESKTOP_INPUT: &str = "DesktopInput";
    /// `{desktop: DesktopSettings}` → the settings as stored; `{}` reads them.
    pub const DESKTOP_SETTINGS: &str = "DesktopSettings";
    /// `{fetch: bool}` → `RuntimeStatus`: the runtime a GUI machine runs on
    /// (issue #474) — its pinned version, whether an explicit setting, the
    /// fetched copy or `PATH` is what a start would use, and how a bootstrap
    /// is going. `fetch` asks for the pinned release to be downloaded now
    /// (what a start does on its own when nothing is installed); without it
    /// this never touches the network, so a pane can ask freely.
    pub const DESKTOP_RUNTIME: &str = "DesktopRuntime";
    /// `{action, tab?, url?, ref?, text?, key?, …, owner?}` → `BrowserReply`:
    /// a bot's browser tabs in the app that shows them (issue #472). The
    /// engine resolves the owner from the calling chat and reaches the app's
    /// own door (`browser-host.json`), so a name in the call grants nothing;
    /// `list` and `open` come back with the caller's tabs, `snapshot` with a
    /// bounded tree of refs, and an act with the one line it did. A page is
    /// never addressed by JavaScript or a coordinate: only by a ref the app
    /// handed out, which its next change retires.
    pub const BROWSER: &str = "Browser";
    /// `{}` → every bot browser tab this window holds (issue #535), each with
    /// its owner's task/thread title and a chat that resolves back to it.
    /// The person's viewer reads it; an agent may not (its `Browser` call is
    /// its own chat's). Nothing here opens or starts a tab.
    pub const BROWSER_TABS: &str = "BrowserTabs";
    /// Checkout-diff stream for the target device's chats (DataRpc,
    /// relay-forwardable — diffs are produced where the checkout lives).
    pub const WATCH_CHECKOUT_DIFFS: &str = "WatchCheckoutDiffs";
    pub const WATCH_WORKSPACE_GIT_STATUS: &str = "WatchWorkspaceGitStatus";
    /// Current pull request for one checkout, resolved on the checkout's host device.
    pub const WATCH_CHECKOUT_CHANGE_REQUEST: &str = "WatchCheckoutChangeRequest";
    /// One page of a repository's open pull requests (`filter`, `after`
    /// cursor), with the total count.
    pub const LIST_CHANGE_REQUEST_PAGE: &str = "ListChangeRequestPage";
    /// Resolve a selected checkout through local Git metadata only.
    pub const GET_CHANGE_REQUEST_REPOSITORY: &str = "GetChangeRequestRepository";
    pub const GET_CHANGE_REQUEST: &str = "GetChangeRequest";
    pub const POST_CHANGE_REQUEST_COMMENT: &str = "PostChangeRequestComment";
    /// `{url, path, line, side: "LEFT" | "RIGHT", commitId, body}` → the
    /// comment: a new review thread on one line of the changes.
    pub const POST_CHANGE_REQUEST_REVIEW_COMMENT: &str = "PostChangeRequestReviewComment";
    /// `{url, thread, body}` → the comment: a reply in a review thread.
    pub const REPLY_CHANGE_REQUEST_THREAD: &str = "ReplyChangeRequestThread";
    /// `{url, thread, resolved}` → `{resolved}`: a review thread resolved or
    /// opened again.
    pub const RESOLVE_CHANGE_REQUEST_THREAD: &str = "ResolveChangeRequestThread";
    pub const GET_CHANGE_REQUEST_DIFF: &str = "GetChangeRequestDiff";
    pub const GET_CHECKOUT_DIFF: &str = "GetCheckoutDiff";
    /// Permanently restore one chat-owned checkout to its current HEAD and
    /// remove only its untracked, non-ignored paths.
    pub const DISCARD_WORKING_TREE: &str = "DiscardWorkingTree";
    pub const GET_CHECKOUT_FILE_DIFF_TEXT: &str = "GetCheckoutFileDiffText";
    // Agent accounts (ControlRpc, relay-forwardable — CLI logins are per-device).
    pub const LIST_AGENT_ACCOUNTS: &str = "ListAgentAccounts";
    pub const ACTIVATE_AGENT_ACCOUNT: &str = "ActivateAgentAccount";
    pub const FORGET_AGENT_ACCOUNT: &str = "ForgetAgentAccount";
    /// `{harness, provider, key}`: an API key for one model provider of an
    /// agent that keeps a login per provider (Pi, OpenCode, Hermes), checked
    /// with the provider and stored as the agent's own CLI stores it. This
    /// device's own IPC only ([`local_only`]): never forwarded to, or
    /// accepted from, another device — the key goes nowhere but its agent's
    /// store and its provider. Answers the snapshot (keys shown by their
    /// last four characters).
    pub const ADD_AGENT_API_KEY: &str = "AddAgentApiKey";
    /// `{harness, accountId, name}`: an API key's name (no secret: it
    /// travels to the device that holds the key like any account action).
    /// An empty name restores its default ("OpenRouter ···a1b2").
    pub const RENAME_AGENT_ACCOUNT: &str = "RenameAgentAccount";
    pub const START_AGENT_LOGIN: &str = "StartAgentLogin";
    /// `{loginId, requesterDeviceId, path}`: replay a sign-in's browser
    /// callback the requesting device caught on its own loopback (a phone
    /// signing a computer's agent in). Answers `{status, location?}`.
    pub const RELAY_AGENT_LOGIN_CALLBACK: &str = "RelayAgentLoginCallback";
    pub const COMPLETE_AGENT_LOGIN: &str = "CompleteAgentLogin";
    pub const POLL_AGENT_LOGIN: &str = "PollAgentLogin";
    pub const CANCEL_AGENT_LOGIN: &str = "CancelAgentLogin";
    pub const CONSUME_CODEX_RESET_CREDIT: &str = "ConsumeCodexResetCredit";
    // Uploads / attachments (ControlRpc, relay-forwardable — target the chat's host device).
    pub const UPLOAD_CHUNK: &str = "UploadChunk";
    pub const UPLOAD_COMMIT: &str = "UploadCommit";
    pub const READ_ATTACHMENT_CHUNK: &str = "ReadAttachmentChunk";
    /// One chunk of an image an agent's reply names in Markdown
    /// (`![alt](path)`), read only from inside that chat's working folder.
    pub const READ_CHAT_IMAGE_CHUNK: &str = "ReadChatImageChunk";
    /// One chunk of an audio file a reply names in Markdown (`![alt](path)`)
    /// or a sent audio attachment, read only from that chat's working folder
    /// (or, for an attachment, the uploads dir).
    pub const READ_CHAT_AUDIO_CHUNK: &str = "ReadChatAudioChunk";
    /// Store an agent's HTML page and show it inline in that chat's live
    /// turn (`show_visual`). Local only: the calling agent runs on this device.
    pub const PUBLISH_VISUAL: &str = "PublishVisual";
    /// Store an image file an agent shows and fold it into that chat's live
    /// turn as an image part (`show_image`). Local only, like `PublishVisual`.
    pub const PUBLISH_IMAGE: &str = "PublishImage";
    /// Lazy full-tool-output fetch from the R2 sidecar by doc-resident ref
    /// (chat2-sync A3). Edge-direct from any device — never relay-forwarded.
    pub const FETCH_TOOL_BLOB: &str = "FetchToolBlob";
    // Updates (ControlRpc, relay-forwardable — a device reports/applies its own
    // binary's update). Stream: current UpdateStatus, then every change.
    pub const UPDATE_STATUS: &str = "UpdateStatus";
    /// Download + apply the newest release on the target device (symlink-managed
    /// installs; the service restart is scheduled after the reply flushes).
    pub const APPLY_UPDATE: &str = "ApplyUpdate";
    /// Device-local agent CLI update lifecycle. The stream emits the complete
    /// ordered status list initially and after every transition.
    pub const WATCH_HARNESS_UPDATES: &str = "WatchHarnessUpdates";
    pub const CHECK_HARNESS_UPDATES: &str = "CheckHarnessUpdates";
    pub const APPLY_HARNESS_UPDATE: &str = "ApplyHarnessUpdate";
    pub const CANCEL_HARNESS_UPDATE: &str = "CancelHarnessUpdate";
    pub const DISMISS_HARNESS_UPDATE: &str = "DismissHarnessUpdate";
    pub const SET_HARNESS_UPDATE_POLICY: &str = "SetHarnessUpdatePolicy";
    // Cloud (docs/design/cloud-device.md). IPC-only: the engine calls the
    // edge's CloudAccount DO with the user's bearer; never routed by
    // targetDeviceId.
    /// The account: `{}` → `CloudStatus`.
    pub const CLOUD_STATUS: &str = "CloudStatus";
    /// Turn Cloud on (instant: mints the logical Cloud device; sandboxes are
    /// per session). `{}` → `CloudStatus`.
    pub const CLOUD_ENABLE: &str = "CloudEnable";
    /// Turn Cloud off: deletes every session sandbox (final usage captured
    /// first), revokes their vault enrollments, and removes the logical
    /// device. `{}` → `CloudStatus` (`Deleting`, then `Off`).
    pub const CLOUD_DELETE: &str = "CloudDelete";
    /// `{}` → `CloudSessions`.
    pub const CLOUD_SESSIONS: &str = "CloudSessions";
    /// `{machine}` → `CloudStatus`. The size new sessions start on.
    pub const CLOUD_SET_MACHINE: &str = "CloudSetMachine";
    /// `{reach: "devices" | "isolated"}` → `CloudStatus`. The reach new
    /// sessions start with. The person's alone ([`local_only`]).
    pub const CLOUD_SET_REACH: &str = "CloudSetReach";
    /// `{chatId, reach}` → `CloudSession`. Whether that session reaches the
    /// person's other devices; isolating closes it out of what it reached.
    /// The person's alone ([`local_only`]).
    pub const CLOUD_SESSION_SET_REACH: &str = "CloudSessionSetReach";
    /// `{chatId, machine?, wake?}` → `CloudSession`. Wake one session's sandbox
    /// (on `machine`, when given; `wake: false` only records the size for its
    /// next wake); sending to a sleeping session wakes it on its own (the host
    /// nudge). A size its disk doesn't fit is refused.
    pub const CLOUD_SESSION_WAKE: &str = "CloudSessionWake";
    /// `{chatId}` → `CloudSession`.
    pub const CLOUD_SESSION_SLEEP: &str = "CloudSessionSleep";
    /// `{chatId, machine?}` → `CloudSession`. Retry a failed lifecycle; on a
    /// session whose data expired, a fresh machine on the same repo and branch.
    pub const CLOUD_SESSION_RETRY: &str = "CloudSessionRetry";
    /// `{chatId}` → `CloudSession` (`Deleting`). Deletes the sandbox and
    /// anything uncommitted in it; the transcript stays.
    pub const CLOUD_SESSION_DELETE: &str = "CloudSessionDelete";
    /// The signed-in user's Cloud credits — balance, and use per UTC day
    /// (reconciled against the sandbox provider's own meter):
    /// `{from?: "YYYY-MM-DD", to?: "YYYY-MM-DD"}` (default: the last 30 days)
    /// → `CloudUsage`.
    pub const CLOUD_USAGE: &str = "CloudUsage";
    /// The signed-in user's plan and credits, and what can be bought:
    /// `{}` → `BillingStatus`.
    pub const BILLING_STATUS: &str = "BillingStatus";
    /// A Stripe Checkout page: `{kind: "subscription", plan}` or
    /// `{kind: "credits", packs}` → `BillingLink`.
    pub const BILLING_CHECKOUT: &str = "BillingCheckout";
    /// The Stripe Billing Portal (change plan, payment method, invoices,
    /// cancel): `{}` → `BillingLink`.
    pub const BILLING_PORTAL: &str = "BillingPortal";
    // Credential vault (IPC-only; the edge forwards to the vault Worker).
    /// `{}` → `VaultStatus`.
    pub const VAULT_STATUS: &str = "VaultStatus";
    /// Sign in to Codex on THIS device (`codex login` into a throwaway
    /// CODEX_HOME, shredded afterwards) and upload the result to the vault;
    /// the device's own Codex login and account slots are untouched.
    ///
    /// Returns as soon as the sign-in page is known, in the same shape as
    /// `StartAgentLogin`: `{authorizedDevices}` →
    /// `AgentLoginStart {loginId, url, mode: "browser", callbackPort?}`.
    /// The caller opens `url` in the browser, then drives the flow with the
    /// existing account-login methods on this same engine (NO
    /// `targetDeviceId`): `PollAgentLogin {loginId}` → `AgentLoginPoll`
    /// (`pending` — may carry a late `url`; `done` once the vault holds the
    /// credential; `error` + `message`, e.g. the vault's refusal) and
    /// `CancelAgentLogin {loginId}`. After `done`, refresh with `VaultStatus`.
    /// The flow gives up after 15 minutes. Fails up front (no browser) when
    /// the account can't use Cloud.
    pub const VAULT_CONNECT_CODEX: &str = "VaultConnectCodex";
    /// Sign in to Claude on THIS device through Claude's own OAuth flow
    /// (PKCE, loopback callback) in capture-only mode — the `claudeAiOauth`
    /// tokens go straight to the vault, never into this device's live Claude
    /// login, Keychain or an account slot, so the vault stays the only
    /// refresher: `{authorizedDevices}` → `AgentLoginStart`, driven exactly
    /// like `VaultConnectCodex` (`PollAgentLogin` / `CancelAgentLogin`). When
    /// no loopback port can be bound the start comes back with
    /// `mode: "paste-code"`: finish it with `CompleteAgentLogin {loginId,
    /// code}` (its reply is this device's unchanged `AgentAccountsSnapshot`;
    /// the upload has happened once it returns), then `VaultStatus`.
    pub const VAULT_CONNECT_CLAUDE: &str = "VaultConnectClaude";
    /// `{provider: "anthropic-key"|"openai-key", key, authorizedDevices}` →
    /// `VaultStatus`.
    pub const VAULT_PUT_API_KEY: &str = "VaultPutApiKey";
    /// `{provider, authorizedDevices}` → `VaultStatus`.
    pub const VAULT_AUTHORIZE: &str = "VaultAuthorize";
    /// `{provider}` → `VaultStatus`.
    pub const VAULT_DISCONNECT: &str = "VaultDisconnect";
    /// `{deviceId}` → `VaultStatus`.
    pub const VAULT_REVOKE_DEVICE: &str = "VaultRevokeDevice";
    // Local Vault (this device's `{data_dir}/vault/`, stage 1). All
    // IPC-only: list/status are secret-free, reveal is the person-only
    // dedicated-window action, and none are agent-callable.
    /// `{}` → `LocalVaultStatus` (`storage`, `usingKeyFile`, `notice`,
    /// `killSwitch`, record/connection counts).
    pub const LOCAL_VAULT_STATUS: &str = "LocalVaultStatus";
    /// `{}` → `{status, records: View[], connections: View[]}` — metadata only.
    pub const LOCAL_VAULT_LIST: &str = "LocalVaultList";
    /// `{id}` or `{id, connectionId}` → `{value}` — the dedicated reveal
    /// window's one-shot read; recorded in the audit log.
    pub const LOCAL_VAULT_REVEAL: &str = "LocalVaultReveal";
    /// `{id}` → `{deleted}` — forget a record and its connections.
    pub const LOCAL_VAULT_DELETE: &str = "LocalVaultDelete";
    /// `{id}` → `{deleted}` — remove one connection while keeping its
    /// sealed secret record (Settings → Vault).
    pub const LOCAL_VAULT_DELETE_CONNECTION: &str = "LocalVaultDeleteConnection";
    /// `{enabled}` → `LocalVaultStatus` — kill switch blocks all decryption
    /// while keeping metadata listable.
    pub const LOCAL_VAULT_SET_KILL_SWITCH: &str = "LocalVaultSetKillSwitch";
    /// `{}` → `{entries: AuditEntry[]}` — secret-free operation log.
    pub const LOCAL_VAULT_AUDIT: &str = "LocalVaultAudit";
    // Stage 2 person-only host actions: browser Vault fill approval and
    // plugin Vault connection sharing / external-action confirmation.
    /// `{requestId, connectionId?, cancel?}` → `{requestId, outcome}` —
    /// the person's trusted-screen approval of one browser Vault fill. Never
    /// returns the value and never callable with an agent token.
    pub const BROWSER_LOGIN_APPROVE: &str = "BrowserLoginApprove";
    /// `{}` → `{ requests: [{requestId, tabId, generation, origin, service,
    /// ref, fieldKind, accounts, expiresAt}] }` — metadata-only pending fill
    /// requests for Crosspond's own trusted approval screen. Person-only.
    pub const BROWSER_LOGIN_PENDING: &str = "BrowserLoginPending";
    /// `{pluginId, connectionId, actions}` → metadata of the per-connection
    /// plugin grant. A person's action in Settings; never auto-shared on
    /// plugin install and never callable by an agent.
    pub const PLUGIN_VAULT_ALLOW: &str = "PluginVaultAllow";
    /// `{pluginId, connectionId}` → `{revoked: true}`.
    pub const PLUGIN_VAULT_REVOKE: &str = "PluginVaultRevoke";
    /// `{pluginId}` → `{connections: [{id, service, accountLabel, status}]}`
    /// — metadata only for the trusted consent/settings screen.
    pub const PLUGIN_VAULT_CONNECTIONS: &str = "PluginVaultConnections";
    /// `{confirmationId}` → pending external-action metadata (content hash,
    /// summary); never a secret.
    pub const VAULT_ACTION_GET: &str = "VaultActionGet";
    /// `{confirmationId, allow}` → `{confirmationId, confirmed}` — the
    /// person's one-time confirmation of an exact external action content.
    pub const VAULT_ACTION_CONFIRM: &str = "VaultActionConfirm";
    /// `{service, accountLabel?, scopes, clientId, clientSecret?,
    /// authorizationEndpoint, tokenEndpoint, redirectUri, allowedEndpoints}`
    /// → `{authorizationUrl, state, expiresAt}` — start the person's PKCE
    /// OAuth connect flow in Settings. Person-only.
    pub const VAULT_OAUTH_START: &str = "VaultOAuthStart";
    /// `{state, code}` → connection metadata — complete the person's PKCE
    /// flow, store the OAuth bundle in the Vault (refresh stays there), and
    /// never return tokens. Person-only.
    pub const VAULT_OAUTH_COMPLETE: &str = "VaultOAuthComplete";
    /// `{service, accountLabel?, username?, email?, secret, totpSecret?,
    /// allowedEndpoints}` → connection metadata — save an app-specific
    /// password connection from Settings. Never returns the secret.
    /// Person-only.
    pub const VAULT_CONNECTION_SAVE: &str = "VaultConnectionSave";
    /// `{authorizedDevices}` → `GithubDeviceFlow`.
    pub const GITHUB_CONNECT_START: &str = "GithubConnectStart";
    /// `{flowId}` → `GithubConnectProgress`.
    pub const GITHUB_CONNECT_POLL: &str = "GithubConnectPoll";
    /// The GitHub logins connected for Cloud: `{}` → `{accounts: VaultAccount[]}`.
    pub const GITHUB_ACCOUNTS: &str = "GithubAccounts";
    /// Disconnect one login, leaving the others: `{slot}` → `{accounts}`. Its
    /// sessions stay on it, and say so, until it's connected again.
    pub const GITHUB_ACCOUNT_FORGET: &str = "GithubAccountForget";
    /// The login new sessions try first: `{slot}` → `{accounts}`.
    pub const GITHUB_ACCOUNT_ACTIVATE: &str = "GithubAccountActivate";
    /// Repositories the account's vault-held GitHub logins can see, merged,
    /// newest push first: `{query?}` → `{repos: GithubRepo[]}`. Answered via
    /// the edge (the vault calls GitHub; the tokens never leave it), so any
    /// signed-in device can list them; a Cloud session device answers with
    /// its own grant. Fails with a `github_not_connected:`-prefixed message
    /// when GitHub isn't connected.
    pub const LIST_GITHUB_REPOS: &str = "ListGithubRepos";
    /// `{repo, defaultBranch?}` → `RepoRef[]`: the branches a Cloud session
    /// of `repo` (`owner/name`) can start from, through the user's GitHub
    /// connection (the vault calls GitHub), the default first.
    pub const LIST_CLOUD_BRANCHES: &str = "ListCloudBranches";

    // ── Plugins (the plugins contract; local IPC only but PluginDeliver) ──
    /// `{}` → `{dirs: {plugins, templates}, plugins: PluginItem[]}`, by name.
    pub const LIST_PLUGINS: &str = "ListPlugins";
    /// `{}` → stream of `ListPlugins`' reply: the current list at once, then
    /// each change.
    pub const WATCH_PLUGINS: &str = "WatchPlugins";
    /// `{id, allow, hash, review?}` → `PluginItem`. Allowing needs `review`,
    /// minted by [`REVIEW_PLUGIN`] for the same `id` and `hash`: only Crosspond's
    /// consent window holds one. Declining (`allow: false`) needs none.
    /// Allowing is this device's alone: never over the relay.
    pub const DECIDE_PLUGIN: &str = "DecidePlugin";
    /// `{id, hash}` → `{review}`: a one-time capability for one decision
    /// about plugin `id` as shown (`hash`) — `DecidePlugin {allow: true}` or
    /// `SignPlugin {id}` — good for a few minutes, and only to whoever asked
    /// for it. Minted for a consent window's own host only: this device's
    /// (full-token local IPC), or another of the account's devices' over the
    /// verified device link (`targetDeviceId`: its sheet shows this device's
    /// plugin). Never an agent. A peer's review allows; it never signs.
    pub const REVIEW_PLUGIN: &str = "ReviewPlugin";
    /// `{id, off}` → `PluginItem` (an allowed plugin only).
    pub const SET_PLUGIN_OFF: &str = "SetPluginOff";
    /// `{id}` → `{}`: the folder moves to `plugins/.removed/`.
    pub const REMOVE_PLUGIN: &str = "RemovePlugin";
    /// `{id, name, description?, permissions?}` → `PluginItem`.
    pub const NEW_PLUGIN: &str = "NewPlugin";
    /// `{id}` → `PluginItem`, or `{path}` → `VerifyPlugin`'s reply; both
    /// with `files` (how many files the signature covers).
    pub const SIGN_PLUGIN: &str = "SignPlugin";
    /// `{path}` → `{author, status, hash, error?}`.
    pub const VERIFY_PLUGIN: &str = "VerifyPlugin";
    /// `{}` → `{device: {id, name}, tools: [..]}`.
    pub const LIST_PLUGIN_TOOLS: &str = "ListPluginTools";
    /// `{}` → stream of `ListPluginTools`' reply.
    pub const WATCH_PLUGIN_TOOLS: &str = "WatchPluginTools";
    /// `{mcp_name | plugin+tool, args, chatId?}` → `{ok: true, value}`.
    pub const CALL_PLUGIN_TOOL: &str = "CallPluginTool";
    /// `{}` → stream (the app) of `{callId, plugin, tool, args, chatId?}`;
    /// the latest subscriber wins.
    pub const SERVE_PLUGIN_TOOLS: &str = "ServePluginTools";
    /// `{callId, ok, value?, error?}` → `{}`.
    pub const PLUGIN_TOOL_RESULT: &str = "PluginToolResult";
    /// `{plugin, to: deviceId | "*", data}` → `{results: {deviceId: outcome}}`.
    pub const PLUGIN_SEND: &str = "PluginSend";
    /// Peer to peer over the device link: `{plugin, from, author_key?, data}`
    /// → `{outcome}`. The one plugin method a peer may call.
    pub const PLUGIN_DELIVER: &str = "PluginDeliver";
    /// The app (a plugin's window): `{plugin, method, args?, device?,
    /// timeout?}` → `{ok: true, value}` | `{ok: false, reason, message}`.
    /// Its service on this device, or on `device` (sent there as
    /// [`SERVE_PLUGIN_CALL`] with the plugin's version and signing key).
    /// `method: "@watch"` has `device`'s service events reach this device's
    /// windows while they're open.
    pub const CALL_PLUGIN_SERVICE: &str = "CallPluginService";
    /// Peer to peer over the device link: `{plugin, version, authorKey?,
    /// from, method, args?, timeout?}` → as `CallPluginService`. Refused
    /// with a reason unless the plugin is installed, on and allowed here,
    /// in the same version, by the same author. A peer may call it.
    pub const SERVE_PLUGIN_CALL: &str = "ServePluginCall";
    /// The app (a plugin's window): `{plugin, op, args?, device?}` →
    /// `{ok: true, value}` | `{ok: false, reason, message}`. The agents'
    /// usage, accounts and models as that plugin was allowed them on this
    /// device, or on `device` (sent there as [`SERVE_PLUGIN_AGENTS`]).
    /// `op: "listen"` with `listeners: [{key, event, opts}]` says what its
    /// windows here listen for (`zeron.on`).
    pub const PLUGIN_AGENTS: &str = "PluginAgents";
    /// Peer to peer over the device link: `{plugin, version, authorKey?,
    /// op, args?}` → as `PluginAgents`. Refused unless the caller is a
    /// device the link verified and the plugin is installed and on here,
    /// in the same version, by the same author; then what this device
    /// allowed it decides. A peer may call it.
    pub const SERVE_PLUGIN_AGENTS: &str = "ServePluginAgents";
    /// `{}` → stream (the app) of `{plugin, from: {id, name}, data, at}`.
    pub const WATCH_PLUGIN_CHANNEL: &str = "WatchPluginChannel";
    /// `{}` → `{key, registered}`.
    pub const PLUGIN_SIGNING_KEY: &str = "PluginSigningKey";
    /// Another of your devices says it revoked a signing key: this device
    /// looks up its own key at once (nothing in the call is trusted; it only
    /// hastens the regular check). Answered to peers; not to agents.
    pub const CHECK_PLUGIN_KEY: &str = "CheckPluginKey";
    /// Templates (whole replacements of Crosspond's interface): `{}` → `{dir,
    /// active, templates: [{id, name, description, author, version,
    /// zeron_version, builtin, active, status: "ok" | "errors" | "out_of_date"
    /// | "broken", error?, dir, preview?, imported?: {key, author}}], pending:
    /// [{pending, id, name, key, author, hash, ignored, …}]}`, Crosspond's own
    /// first. "out_of_date":
    /// its `zeron_version` isn't this Crosspond's (a real update since it was made).
    pub const LIST_TEMPLATES: &str = "ListTemplates";
    /// `{id, name?, from?}` → `{id, dir, files: [rel], map}`: a full copy of
    /// Crosspond's app (overlaid with `from`'s files) to edit.
    pub const CREATE_TEMPLATE: &str = "CreateTemplate";
    /// `{id}` → `{active}`: the template the window runs (the app switches
    /// live).
    pub const USE_TEMPLATE: &str = "UseTemplate";
    /// `{id}` → `{id, active, root_error?, file_errors: {rel: error},
    /// out_of_date: [rel], files, inherits}`.
    pub const TEMPLATE_STATUS: &str = "TemplateStatus";
    /// `{id}` → `{deleted, active}`: set aside in the templates folder's
    /// `.removed`.
    pub const DELETE_TEMPLATE: &str = "DeleteTemplate";
    /// `{id, path}` → `{id, path, files, key}`: the template as a signed
    /// package (`path`, a `.zeron-template` file), signed with this device's
    /// plugin key in the template domain. Never-templated files are left out.
    pub const EXPORT_TEMPLATE: &str = "ExportTemplate";
    /// `{path}` → yours (signed by this device's key): installed,
    /// `{installed, name, author, ignored}`; anyone else's: kept for you to
    /// allow in Crosspond, `{pending, id, name, …, key, author, hash, ignored,
    /// needs_consent: true}`. Unsigned or tampered packages are refused.
    pub const IMPORT_TEMPLATE: &str = "ImportTemplate";
    /// `{pending, allow, hash}` → `{installed, name, author}` or
    /// `{declined}`: the consent window's answer for a waiting package
    /// (checked again; `hash` is the package as shown). Only Crosspond's consent
    /// window calls it.
    pub const DECIDE_TEMPLATE: &str = "DecideTemplate";
    /// `{pending, hash}` → `{review}`: as [`REVIEW_PLUGIN`], for
    /// `DecideTemplate {allow: true}` on that waiting package.
    pub const REVIEW_TEMPLATE: &str = "ReviewTemplate";
    /// Each template installed from a link checked there for a newer
    /// version (`{id?}`): `{updates, errors}`.
    pub const CHECK_TEMPLATE_UPDATES: &str = "CheckTemplateUpdates";
    /// The update found for a template, installed in its place (`{id}`).
    pub const UPDATE_TEMPLATE: &str = "UpdateTemplate";
    /// `{}` → `{screens: [{module, file, title, description, elements}],
    /// map}`: each screen's named elements (`#id`, `.class`) from its source;
    /// `DescribeElements` is the live window's.
    pub const DESCRIBE_APP: &str = "DescribeApp";
    /// Themes (the window's colours, apart from its template; all data,
    /// this device's, in the data dir: `zeron_theme::catalog`): `{}` →
    /// `{themes: [{id, name, source, editable, variants: {light?, dark?},
    /// in_use, template?, problem?}], wearing: {light, dark}, chosen, guide}`.
    pub const LIST_THEMES: &str = "ListThemes";
    /// `{id}` → `{id, name, source, editable, light?, dark?, adjusted, note?}`:
    /// a theme's palettes, in the shape `CreateTheme` takes.
    pub const GET_THEME: &str = "GetTheme";
    /// `{name, light?, dark?}` (palettes) or `{name?, vscode}` (a VS Code
    /// colour theme's JSON) → `{id, name, variants, adjusted}`: a theme of
    /// yours.
    pub const CREATE_THEME: &str = "CreateTheme";
    /// `{id, name?, light?, dark?}` (a palette, or null to take that scheme
    /// away) → `{id, name, variants, adjusted}`: yours only.
    pub const UPDATE_THEME: &str = "UpdateTheme";
    /// `{id}` → `{deleted}`: yours only; a scheme it was worn for goes back.
    pub const DELETE_THEME: &str = "DeleteTheme";
    /// `{id, slot?: "light" | "dark" | "both"}` → `{theme, name, worn_for,
    /// chosen}`: what the window wears.
    pub const USE_THEME: &str = "UseTheme";
    /// `{}` → stream (the app) of `{changed: true}`, after each change the
    /// theme methods make, for the window to read the files again.
    pub const WATCH_THEMES: &str = "WatchThemes";
    /// `{}` → `{elements: [{selector, place, about, provides, present}],
    /// everywhere, how}`: where plugins can place their nodes, as the main
    /// window running now has it (it writes the map as its template
    /// changes).
    pub const DESCRIBE_ELEMENTS: &str = "DescribeElements";
    /// `{id, snapshot?}` → `{id, name, status, error?, permissions, allowed,
    /// open, on_in_window?, placements?: [{at, how, count, regions}],
    /// problem?, hidden?, failed?, pages?, snapshot?}`: where a plugin's nodes
    /// landed in the window, for an agent to check its work (and, with
    /// `snapshot`, a picture of the window cut to them).
    pub const PLUGIN_STATUS: &str = "PluginStatus";
    /// `{dir}` → the list: the app's folder of Crosspond's own plugins, scanned
    /// with yours (allowed what they ask, on unless turned off, never
    /// removed).
    pub const SET_BUILTIN_PLUGINS: &str = "SetBuiltinPlugins";
    /// `{path}` (a `.zeron-plugin` file) or `{url, ref?, folder?}` (a
    /// package link, a GitHub release, a git repository) → `{plugin,
    /// update, from?, added, removed, waiting}`: someone else's plugin
    /// installed, verified first; it waits for you in the app (`waiting`)
    /// unless it's signed by your own key. Over an installed one only when
    /// the same key signed both (an update).
    ///
    /// From another of your devices (`targetDeviceId`), a file there comes
    /// as `{upload, name?}`: what `StagePluginPackage` took, and its name.
    pub const INSTALL_PLUGIN: &str = "InstallPlugin";
    /// `{upload?, data}` → `{upload, bytes}`: a piece (base64, at most
    /// 384 KiB) of a `.zeron-plugin` file on its way to this device from
    /// another of yours, added to `upload` (none: a new one). Then
    /// `InstallPlugin {upload}`. Good only to whoever sent it, for minutes.
    pub const STAGE_PLUGIN_PACKAGE: &str = "StagePluginPackage";
    /// `{id?}` → `{updates: [{id, name, version, added, removed,
    /// refused?}], errors: [{id, name, error}]}`: each installed plugin's
    /// source checked for a new version (listed on its item as `update`).
    pub const CHECK_PLUGIN_UPDATES: &str = "CheckPluginUpdates";
    /// `{id}` → as `InstallPlugin`: the update found for it installed
    /// (checked first when none was found yet). Refused when someone else
    /// signed it or it was changed; new permissions wait for you again.
    pub const UPDATE_PLUGIN: &str = "UpdatePlugin";
    /// `{id, to?}` → `{path, bytes}`: a plugin as a `.zeron-plugin` package
    /// (an own plugin is re-signed first), into the folder or file `to`
    /// (absolute), else `<data dir>/plugin-exports`. Only this device's own
    /// app or CLI names `to`: an agent's export goes to plugin-exports.
    pub const EXPORT_PLUGIN: &str = "ExportPlugin";
    /// `{source, title, body, session?}` → `{outcome: "posted" | "off" |
    /// "held" | "paced" | "unavailable"}`: a banner asked for (a plugin's),
    /// shown as the engine's own are, under the same Settings, at most a few
    /// a minute for each `source`; clicking it opens `session`.
    pub const POST_NOTIFICATION: &str = "PostNotification";

    // ── Managed MCP servers ──────────────────────────────────────────────────
    pub const WATCH_MCP_SERVERS: &str = "WatchMcpServers";
    pub const LIST_MCP_SERVERS: &str = "ListMcpServers";
    pub const UPSERT_MCP_SERVER: &str = "UpsertMcpServer";
    pub const SET_MCP_SERVER_ENABLED: &str = "SetMcpServerEnabled";
    pub const DELETE_MCP_SERVER: &str = "DeleteMcpServer";
    pub const START_MCP_AUTH: &str = "StartMcpAuth";
    /// An agent asks for a change to the MCP servers; it waits for the
    /// person (`ResolveMcpRequest`, this device's app alone).
    pub const REQUEST_MCP_CHANGE: &str = "RequestMcpChange";
    pub const GET_MCP_REQUEST: &str = "GetMcpRequest";
    pub const RESOLVE_MCP_REQUEST: &str = "ResolveMcpRequest";
    pub const POLL_MCP_AUTH: &str = "PollMcpAuth";
    pub const CANCEL_MCP_AUTH: &str = "CancelMcpAuth";
    pub const DISCONNECT_MCP_AUTH: &str = "DisconnectMcpAuth";
    pub const REFRESH_MCP_SERVERS: &str = "RefreshMcpServers";
}

/// Methods answered only over this device's own local IPC, never to a peer
/// device through the device-room relay ([`HostRelay`] refuses them): they
/// hand the caller this device's credentials.
pub fn local_only(method: &str) -> bool {
    matches!(
        method,
        // This device's background engine: whether it outlives its app.
        |methods::GET_BACKGROUND_SETTINGS| methods::SET_BACKGROUND_SETTINGS
            // This host's direct-sync pairing string carries its bearer: a
            // paired peer asking through the relay would be handed the
            // credential the relay itself authenticates with.
            | methods::GET_DIRECT_SYNC
            | methods::SET_DIRECT_SYNC_ENABLED
            | methods::SET_DIRECT_SYNC_KIND
            // This device's paired hosts: every row is a host this device may
            // dial, and the book behind them is a credential store.
            | methods::LIST_DIRECT_HOSTS
            | methods::ADD_DIRECT_HOST
            | methods::ENROLL_DIRECT_PEER
            | methods::ACTIVATE_DIRECT_HOST
            | methods::DEACTIVATE_DIRECT_HOST
            | methods::REMOVE_DIRECT_HOST
            | methods::QUIT_CHECK
            | methods::APP_QUITTING
            // An API key typed into this device's app: stored here alone.
            | methods::ADD_AGENT_API_KEY
            | methods::REVIEW_TEMPLATE
            // Plugins: authoring, tools and the window's channel stay this
            // device's. Your other devices may list, review, allow, turn
            // off, install and remove plugins here (the account's own
            // devices: Settings → Plugins' device switcher), deliver a
            // message, and call a service (`ServePluginCall`).
            | methods::NEW_PLUGIN
            | methods::SIGN_PLUGIN
            | methods::VERIFY_PLUGIN
            | methods::LIST_PLUGIN_TOOLS
            | methods::WATCH_PLUGIN_TOOLS
            | methods::CALL_PLUGIN_TOOL
            | methods::SERVE_PLUGIN_TOOLS
            | methods::PLUGIN_TOOL_RESULT
            | methods::PLUGIN_SEND
            | methods::CALL_PLUGIN_SERVICE
            | methods::PLUGIN_AGENTS
            | methods::WATCH_PLUGIN_CHANNEL
            | methods::PLUGIN_SIGNING_KEY
            | methods::LIST_TEMPLATES
            | methods::CREATE_TEMPLATE
            | methods::USE_TEMPLATE
            | methods::TEMPLATE_STATUS
            | methods::DELETE_TEMPLATE
            | methods::EXPORT_TEMPLATE
            | methods::IMPORT_TEMPLATE
            | methods::DECIDE_TEMPLATE
            | methods::CHECK_TEMPLATE_UPDATES
            | methods::UPDATE_TEMPLATE
            | methods::DESCRIBE_APP
            | methods::DESCRIBE_ELEMENTS
            // Themes: this device's library and choice, never another's.
            | methods::LIST_THEMES
            | methods::GET_THEME
            | methods::CREATE_THEME
            | methods::UPDATE_THEME
            | methods::DELETE_THEME
            | methods::USE_THEME
            | methods::WATCH_THEMES
            | methods::SET_BUILTIN_PLUGINS
            | methods::POST_NOTIFICATION
            | methods::EXPORT_PLUGIN
            // What a Cloud chat reaches: this device's app sets it, never
            // another device (a Cloud machine among them) and never an agent.
            | methods::CLOUD_SET_REACH
            | methods::CLOUD_SESSION_SET_REACH
            // Local Vault is this device's own secret store; reveal hands a
            // secret to the person's dedicated window and never crosses IPC
            // peers, the relay, or an agent.
            | methods::LOCAL_VAULT_STATUS
            | methods::LOCAL_VAULT_LIST
            | methods::LOCAL_VAULT_REVEAL
            | methods::LOCAL_VAULT_DELETE
            | methods::LOCAL_VAULT_DELETE_CONNECTION
            | methods::LOCAL_VAULT_SET_KILL_SWITCH
            | methods::LOCAL_VAULT_AUDIT
            | methods::BROWSER_LOGIN_APPROVE
            | methods::BROWSER_LOGIN_PENDING
            | methods::PLUGIN_VAULT_ALLOW
            | methods::PLUGIN_VAULT_REVOKE
            | methods::PLUGIN_VAULT_CONNECTIONS
            | methods::VAULT_ACTION_GET
            | methods::VAULT_ACTION_CONFIRM
            | methods::VAULT_OAUTH_START
            | methods::VAULT_OAUTH_COMPLETE
            | methods::VAULT_CONNECTION_SAVE
            // Managed MCP server mutations and OAuth flows carry secrets or
            // drive loopback auth callbacks: never cross the peer relay.
            | methods::UPSERT_MCP_SERVER
            | methods::SET_MCP_SERVER_ENABLED
            | methods::DELETE_MCP_SERVER
            | methods::START_MCP_AUTH
            | methods::POLL_MCP_AUTH
            | methods::CANCEL_MCP_AUTH
            | methods::DISCONNECT_MCP_AUTH
            // What an agent asks for is this device's to answer, here.
            | methods::REQUEST_MCP_CHANGE
            | methods::GET_MCP_REQUEST
            | methods::RESOLVE_MCP_REQUEST
            // Vault input cards: an agent may ask in its own chat and poll for
            // the created reference; answering is the person's app alone
            // (`RESPOND_VAULT_SECRET` is not in this list).
            | methods::REQUEST_VAULT_SECRET
            | methods::GET_VAULT_SECRET_REQUEST
            | methods::RESPOND_VAULT_SECRET
            // Privileged-command cards: same device-local card shape; only
            // the app answers, handing the password to the host executor.
            | methods::REQUEST_PRIVILEGED_COMMAND
            | methods::GET_PRIVILEGED_COMMAND_REQUEST
            | methods::RESPOND_PRIVILEGED_COMMAND
            // Shared Bot v1 PR 4: the Dashboard's shared-members widget reads
            // this device's local replica/owner documents. It is a local read
            // only, never a peer-relay method.
            | methods::WATCH_SHARED_BOTS
            | methods::GET_SHARED_BOTS
            // Shared Bot v2 PR 3: owner room management is local app only.
            | methods::CREATE_SHARED_ROOM
            | methods::UPDATE_SHARED_ROOM
            | methods::SET_SHARED_ROOM_ARCHIVED
            // Local owner creation is answered only on this device's app.
            | methods::CREATE_SHARED_BOT
            // Shared Bot v1 PR 5: member outbox, pre-send preview, local bot
            // links and shared-to-local-bot quoting are this device's app.
            | methods::PREVIEW_SHARED_MESSAGE
            | methods::ENQUEUE_SHARED_OUTBOX_ITEM
            | methods::LIST_SHARED_OUTBOX
            | methods::FLUSH_SHARED_OUTBOX
            | methods::DISCARD_SHARED_OUTBOX_ITEM
            | methods::LINK_SHARED_BOT
            | methods::UNLINK_SHARED_BOT
            | methods::SEND_SHARED_MESSAGE_TO_LOCAL_BOT
            // Shared Bot v1 PR 6: owner-only shared memory preview/apply/
            // rollback and shared-memory-to-local-bot quoting stay on this
            // device's own app. No member or model write path exists.
            | methods::PREVIEW_SHARED_MEMORY_EDIT
            | methods::APPLY_SHARED_MEMORY_EDIT
            | methods::ROLLBACK_SHARED_MEMORY_ENTRY
            | methods::SEND_SHARED_MEMORY_ENTRY_TO_LOCAL_BOT
            // Shared Bot v2 PR 4: an owner declining a member's shared memory
            // proposal is local owner app only. Submissions and withdrawals
            // travel over the authenticated peer link below.
            | methods::DECLINE_SHARED_MEMORY_PROPOSAL
            // Shared Bot v2 PR 1: user/device keys and device-link offers,
            // answers and grants are local identity material. Never peer-,
            // relay- or agent-reachable.
            | methods::CREATE_USER_ID
            | methods::GET_USER_ID
            | methods::CREATE_DEVICE_LINK_OFFER
            | methods::APPROVE_DEVICE_LINK_OFFER
            | methods::ACCEPT_DEVICE_LINK_ANSWER
            | methods::LIST_DEVICE_GRANTS
            // Shared Bot v2 PR 2: legacy device grant binding is local owner
            // approval, and the device list read is this device's own view.
            | methods::APPROVE_SHARED_BOT_MEMBER_DEVICE
            | methods::LIST_SHARED_BOT_MEMBER_DEVICES
    )
}

/// Methods a peer may reach over a *direct* engine link (`wss /device/ws`).
/// This is a true allow-list: the direct link is only for the mesh seams, so a
/// method not named here is refused before it reaches the service, even
/// though the same method may be forwarded through the edge relay. The edge
/// relay keeps its historical surface [`peer_refused`] describes.
///
/// The link-dial readiness probe (`ListHarnesses {readinessProbe: true}`) is
/// liveness traffic, not a peer method surface, and stays reachable here so
/// `LinkCache::dial` works under both the viewer and peer guards. Only that
/// parameterized ListHarnesses probe is allowed — `EngineReady` and ordinary
/// `ListHarnesses` stay outside the peer allow-list.
pub fn peer_allowed(method: &str, params: &serde_json::Value) -> bool {
    if peer_refused(method, params) {
        return false;
    }
    if method == methods::LIST_HARNESSES
        && params.get(crate::device_room::READINESS_PROBE_PARAM)
            == Some(&serde_json::Value::Bool(true))
    {
        return true;
    }
    matches!(
        method,
        // Discovery: a dialer proves it reached the device it meant to.
        methods::LOCAL_DEVICE
            // Mesh seams. Registered here before their handlers land (S2/S4).
            | methods::ACCEPT_SPAWN_INTENT
            | methods::APPLY_ROW_WRITE
            // The peer delivery fallback for a chat2 host that has no room.
            | methods::RELAY_COMMAND
            // A peer-hosted chat's host wakes its own chat2 room to drain
            // rows the sender pushed there.
            | methods::NUDGE_CHAT
            // Queued attachment bytes (image/file sends, and the doc-host
            // transfer escort) land on the chat's host device.
            | methods::UPLOAD_CHUNK
            | methods::UPLOAD_COMMIT
            // Plugin delivery and calls between a person's devices: service
            // calls, service events/messages, agent ops and key-revocation
            // notices. The receiving host still verifies the plugin, author,
            // version and its own allow decision.
            | methods::PLUGIN_DELIVER
            | methods::SERVE_PLUGIN_CALL
            | methods::SERVE_PLUGIN_AGENTS
            | methods::CHECK_PLUGIN_KEY
            // A device's app asking the peer to start its own update; the
            // target device still runs its own updater and refuses if it has
            // none.
            | methods::APPLY_UPDATE
            // Shared Bot v1 (PR 3): invite/accept/revoke, profile and message
            // submission, and pull-only document/memory replica sync travel
            // over existing pinned direct peer links. The engine still
            // verifies the authenticated peer device and membership state.
            | methods::SHARED_BOT_INVITE
            | methods::ACCEPT_SHARED_BOT_INVITE
            | methods::REVOKE_SHARED_BOT_MEMBER
            | methods::UPDATE_MY_SHARED_MEMBER_PROFILE
            | methods::SUBMIT_SHARED_MESSAGE
            | methods::SUBMIT_SHARED_MEMORY_PROPOSAL
            | methods::WITHDRAW_SHARED_MEMORY_PROPOSAL
            | methods::PULL_SHARED_BOT_DOCUMENT
            | methods::PULL_SHARED_MEMORY_DOCUMENT
            | methods::PULL_SHARED_BOT_REPLICA
            // Shared Bot v2 PR 2: add-device carries both device-key
            // signatures and a DeviceGrant; device revocation travels as the
            // owner's notice to the revoked device. The engine still checks
            // the authenticated peer against the device row and owner device.
            | methods::REVOKE_SHARED_BOT_MEMBER_DEVICE
            | methods::LINK_SHARED_BOT_DEVICE
            | methods::ADD_SHARED_BOT_MEMBER_DEVICE
    )
}

/// Methods a peer device may not have answered here even though they're
/// relay-forwardable: a file path names a file on the caller's device,
/// never this one (it sends the file itself: `StagePluginPackage`).
///
/// Your other devices manage this device's plugins (Settings → Plugins'
/// device switcher): list, install (from a link or a file sent here),
/// review, allow, decline, turn off, update and remove. Allowing still
/// needs a review minted for exactly what that device's consent window
/// showed, good only to that device (`plugins/reviews.rs`); an agent's
/// token can't mint one anywhere, and its engine forwards a mint or an
/// allow only for its own app (engine `rpc.rs`).
pub fn peer_refused(method: &str, params: &serde_json::Value) -> bool {
    if local_only(method) {
        return true;
    }
    match method {
        methods::INSTALL_PLUGIN => params.get("path").is_some_and(|path| !path.is_null()),
        _ => false,
    }
}

/// Methods only this device's own app may send on to another device: what
/// a consent window does (a review, an allow) and sending it a file. Never
/// an agent's, whose engine refuses to carry them.
pub fn app_forward_only(method: &str, params: &serde_json::Value) -> bool {
    match method {
        methods::REVIEW_PLUGIN | methods::STAGE_PLUGIN_PACKAGE => true,
        methods::DECIDE_PLUGIN => params
            .get("allow")
            .is_none_or(|allow| allow != &serde_json::Value::Bool(false)),
        methods::INSTALL_PLUGIN => params.get("upload").is_some_and(|upload| !upload.is_null()),
        _ => false,
    }
}

/// The methods an agent's `zeron mcp` server may call with the
/// agent-scoped IPC token: what its tools need and nothing that grants
/// power. An allow-list, so a method added later stays the app's until
/// it's listed here. Never here: deciding or reviewing (`Decide*`,
/// `Review*`), signing (`SignPlugin`, `PluginSigningKey`), updating
/// (`UpdatePlugin`, `UpdateTemplate`, the engine's and harnesses'),
/// credentials (`AccessToken`, sign-in, `StepUp`, `DeleteAccount`),
/// terminals, files, vault and agent logins, and a command's whole output
/// (`ReadToolOutput`: an agent reads a chat as its doc keeps it).
/// Running a command (`RunCommand`, on any of the person's devices) is
/// here, and the engine allows it only to an agent whose chat runs with
/// full access (its agent gate).
pub fn agent_allowed(method: &str) -> bool {
    matches!(
        method,
        // Discovery.
        methods::ENGINE_INFO
            | methods::LOCAL_DEVICE
            | methods::WATCH_DEVICES
            | methods::DEVICE_STATS
            | methods::LIST_DIRECT_DEVICES
            | methods::SCAN_DIRECT_HOSTS
            | methods::VALIDATE_DIRECT_PAIRING
            | methods::WATCH_SPACES
            | methods::WATCH_CHATS
            | methods::WATCH_SESSIONS
            | methods::WATCH_DOC_MESSAGES
            | methods::LIST_HARNESSES
            | methods::LIST_MODELS
            | methods::LIST_AGENT_ACCOUNTS
            // Chats: create, message, steer, archive; projects: register a
            // folder on this device (`Mutate`; the engine's gate checks and
            // attributes it, ADR 0057).
            | methods::MUTATE
            | methods::REGISTER_PROJECT
            | methods::QUEUE_MESSAGE
            | methods::QUEUE_COMMAND
            // A bot may list pending approval cards under its own conversation
            // (issue #745); the ledger refuses it resolving a person-only one.
            | methods::LIST_INPUT_REQUESTS
            | methods::LIST_PENDING_INPUTS
            // Showing the person something in the calling chat.
            | methods::PUBLISH_VISUAL
            | methods::PUBLISH_IMAGE
            // Saying what the calling chat's agent waits on.
            | methods::AWAIT_BACKGROUND
            // What the calling chat delegated to its children.
            | methods::REGISTER_DELEGATED_TASK
            | methods::UPDATE_DELEGATED_TASK
            | methods::NOTE_HANDED
            | methods::LIST_DELEGATED_TASKS
            // A bot's own threads: started and listed by the bot itself, from
            // its own conversation (ADR 0006). The engine's agent gate pins
            // both to the bot whose conversation is calling, so an agent can
            // only ever start a thread as itself — the child inherits that
            // bot's binding and never a wider access.
            | methods::SPAWN_BOT_THREAD
            | methods::LIST_BOT_THREADS
            // A bot opens a new top-level conversation of its own (issue
            // #455, ADR 0086): the engine pins it to the bot whose conversation
            // is calling and refuses anything that is not one, so an agent can
            // never open a chat as another bot. There is no count or daily cap.
            | methods::NEW_BOT_CONVERSATION
            // A bot's own tasks: the containers around the work it hands to
            // those threads (issue #47, ADR 0022). Same gate as the threads
            // themselves — the engine pins every call to the bot whose
            // conversation is calling, so a bot starts, reads and moves only its
            // own units of work, and a child thread (which is not that
            // conversation) holds none.
            | methods::START_TASK
            | methods::LIST_TASKS
            | methods::SET_TASK_STATUS
            | methods::SET_TASK_ISSUE
            // A bot's own automations: its standing wirings, made and read from
            // its own conversation (ADR 0017). The engine's gate pins every one
            // of these to the bot whose conversation is calling, so an agent
            // cannot make one for another bot, read another bot's, or post an
            // event as one.
            | methods::CREATE_AUTOMATION
            | methods::LIST_AUTOMATIONS
            | methods::SET_AUTOMATION_PAUSED
            | methods::DELETE_AUTOMATION
            | methods::LIST_AUTOMATION_RUNS
            | methods::POST_AUTOMATION_EVENT
            // A bot's own commitments: what it owes and has not closed
            // (ADR 0018). Same gate as automations: the engine pins every call
            // to the bot whose conversation is calling, so one bot can neither
            // read nor close another's obligations.
            | methods::CREATE_COMMITMENT
            | methods::LIST_COMMITMENTS
            | methods::UPDATE_COMMITMENT
            | methods::CLOSE_COMMITMENT
            // A task's workflow position: the bot that walks it records its
            // stages and loop rounds from the chat it is running in (issue #46,
            // ADR 0021). The engine pins every call to that chat's runs, so one
            // session can neither read nor move another task's position, and a
            // write only says where the bot decided to go next.
            | methods::START_WORKFLOW
            | methods::GET_WORKFLOW_STATE
            | methods::WORKFLOW_WAIT
            | methods::ADVANCE_WORKFLOW
            | methods::SET_WORKFLOW_CRITERIA
            | methods::LIST_WORKFLOW_RUNS
            | methods::GET_WORKFLOW_SKILL
            | methods::LIST_WORKFLOW_TEMPLATES
            // A bot's own Dashboard script (issue #425, Phase 2): the bot
            // writes `dashboard.luau` in its home with its ordinary file
            // tools, and reads it back here the same way a person's Dashboard
            // does. The engine scopes the read to a bot the caller names, and
            // serves the file as data — never as a turn or a call.
            | methods::GET_BOT_DASHBOARD
            | methods::LIST_BOT_DASHBOARDS
            | methods::WATCH_BOT_DASHBOARD
            // The two primitives of issue #87, carried by subbot identity in
            // issue #240: a stage's declared deliverable, and the verdict the
            // reviewer subbot's thread records. The review thread may send only
            // the verdict; the work chat may record deliverables and open a
            // review, never verdicts of its own.
            | methods::RECORD_WORKFLOW_ARTIFACT
            | methods::WORKFLOW_MERGE
            | methods::START_WORKFLOW_REVIEW
            | methods::RECORD_WORKFLOW_VERDICT
            // Cross-chat execution (issue #89): a stage fans out into children
            // the engine builds (read-only by construction where the caller asks
            // for judgment), each child reports its own outcome, and the parent
            // joins them on a declared rule. The engine pins a child to its own
            // row and the work chat to its own run, so neither can speak for
            // another context.
            | methods::START_WORKFLOW_FAN_OUT
            | methods::RECORD_WORKFLOW_CHILD_OUTCOME
            | methods::JOIN_WORKFLOW_FAN_OUT
            | methods::ABANDON_WORKFLOW_FAN_OUT
            // A task's GUI machine (issue #412): the desktop an agent starts and
            // drives for what a shell cannot reach. The engine resolves the
            // owner from the calling chat and refuses a machine that is not
            // that chat's, so a name in the call grants nothing; the display
            // itself stays closed behind a ticket only this engine mints.
            | methods::DESKTOP
            | methods::DESKTOP_STATUS
            | methods::DESKTOP_STOP
            | methods::DESKTOP_TICKET
            | methods::DESKTOP_RUNTIME
            // A bot's browser tabs (issue #472): the pages the app shows,
            // asked through its own loopback door. The engine takes the owner
            // from the calling chat, so a tab named in the call is still only
            // that chat's, and the pages run this app's scripts, never a
            // caller's JavaScript.
            | methods::BROWSER
            // Searching its own memory: an agent reads the topic files with its
            // own file tools anyway (they are ordinary files in its home), so
            // this is a ranking, not a new reach. The engine scopes it to the
            // bot whose conversation is calling.
            | methods::MEMORY_SEARCH
            // Mail between bots: who else is here, and writing to one. A sender
            // can only be a bot's own conversation (the engine checks), and a
            // message only queues a turn in the recipient's chat.
            | methods::LIST_BOTS
            | methods::MESSAGE_BOT
            // Collaboration threads (issue #159): a bot opens one from its own
            // conversation, and speaks or closes it from the shared chat. The
            // engine pins every call to the calling chat and takes the speaker
            // from the ledger, so an agent can neither open a thread as another
            // bot nor speak with another member's voice.
            | methods::START_COLLABORATION
            | methods::COLLABORATION_SAY
            | methods::DECLINE_COLLABORATION
            | methods::CLOSE_COLLABORATION
            | methods::LIST_COLLABORATIONS
            // The waits under that mail (issue #79): the asking conversation
            // reads and cancels its own, and the asked one declines. The engine
            // pins every call to the bot whose conversation is calling, so
            // neither can end another pair's wait.
            | methods::LIST_REPLY_EXPECTATIONS
            | methods::DECLINE_REPLY
            | methods::CANCEL_REPLY
            // Making and configuring bots: the settings bot's job (design 3.9).
            // The engine accepts these from the settings bot's own conversation
            // only, and `DeleteBot` refuses the settings bot itself whoever
            // asks — a bot that could make or remove identities is a settings
            // surface, not a wider reach for every bot.
            | methods::NEW_BOT
            | methods::BOT_SETTINGS
            | methods::SET_BOT_BINDING
            | methods::SET_BOT_THREADS
            | methods::SET_BOT_DECISION_MODEL
            // The shared bot default (issue #85): the settings bot reads it
            // before it makes a bot, so it can say what an unpinned bot will
            // actually run instead of pinning a catalog model (issue #108).
            // Writing it (`SetBotModelDefault`, issue #607) is on the list for
            // the same reason `SetBotBinding` is: the engine accepts it from
            // the settings bot's own conversation only (`settings_writer`),
            // so no other agent reaches it — the allow-list admits the
            // method, the engine pins the caller.
            | methods::GET_BOT_MODEL_DEFAULT
            | methods::SET_BOT_MODEL_DEFAULT
            | methods::RENAME_BOT
            | methods::DELETE_BOT
            // A bot's capability set: which shared skills and which MCP
            // servers its turns hold (ADR 0023). The same work a person does
            // in the bot's settings, and the settings surface is machine-
            // operable — the engine pins the write to the settings bot's own
            // conversation, and the reading side is a library listing.
            | methods::LIST_SHARED_SKILLS
            | methods::SET_BOT_SKILLS
            | methods::SET_BOT_TOOL_PROFILE
            | methods::SET_BOT_MCP_SERVERS
            | methods::SET_BOT_DEVELOPMENT_WORKFLOW
            // A bot's project links (issue #610): originally the app's alone,
            // opened to the settings bot's own conversation as a settings
            // surface (`settings_writer` pins that caller). The allow-list
            // admits the methods; the engine still refuses every other agent.
            | methods::LINK_BOT_PROJECT
            | methods::UNLINK_BOT_PROJECT
            // Subbots (ADR 0046, issue #239): the identities a bot's threads
            // can run as. Same surface and same gate as making a bot — the
            // engine accepts these from the settings bot's own conversation
            // only, and `SetSubbotDone` refuses the `worker` whoever asks.
            | methods::CREATE_SUBBOT
            | methods::LIST_SUBBOTS
            | methods::CONFIGURE_SUBBOT
            | methods::SET_SUBBOT_DONE
            // And the per-bot role binding those identities fill (issue #241):
            // a bot's own row says which subbot runs `implementer`, `reviewer`, …
            | methods::SET_ROLE_BINDING
            | methods::LIST_ROLE_BINDINGS
            // Preset recipes (issue #640): the settings bot makes, duplicates
            // and applies them; reading the list is free.
            | methods::LIST_PRESETS
            | methods::CREATE_PRESET
            | methods::UPDATE_PRESET
            | methods::DUPLICATE_PRESET
            | methods::DELETE_PRESET
            | methods::PREVIEW_PRESET_APPLY
            | methods::APPLY_PRESET
            // (A mention is not here: it hands a bot work in a conversation
            // the agent is not part of, so it is the app's — `MentionBots` is
            // in no allow-list, like `WakeBot`.)
            // Commands on any of the person's devices (Crosspond MCP's
            // run_command & co.): full access only (the engine's agent gate).
            | methods::RUN_COMMAND
            | methods::READ_COMMAND_OUTPUT
            | methods::STOP_COMMAND
            | methods::LIST_BACKGROUND_COMMANDS
            // Plugins: authoring, installing (lands waiting for the person),
            // checking for updates, exporting (to Crosspond's plugin-exports
            // folder only: the engine refuses an agent's `to`), and their
            // tools.
            | methods::LIST_PLUGINS
            | methods::PLUGIN_STATUS
            | methods::NEW_PLUGIN
            | methods::INSTALL_PLUGIN
            | methods::CHECK_PLUGIN_UPDATES
            | methods::EXPORT_PLUGIN
            | methods::LIST_PLUGIN_TOOLS
            | methods::WATCH_PLUGIN_TOOLS
            | methods::CALL_PLUGIN_TOOL
            | methods::DESCRIBE_ELEMENTS
            // Templates: authoring and switching (the app shows an
            // unapproved one as a preview until the person keeps it), and
            // importing (lands waiting for the person).
            | methods::LIST_TEMPLATES
            | methods::DESCRIBE_APP
            | methods::CREATE_TEMPLATE
            | methods::USE_TEMPLATE
            | methods::TEMPLATE_STATUS
            | methods::DELETE_TEMPLATE
            | methods::EXPORT_TEMPLATE
            | methods::IMPORT_TEMPLATE
            // MCP servers: reading them (no secret is in the list), and
            // asking for a change, which waits for the person (only this
            // device's app answers it: `ResolveMcpRequest` isn't here).
            | methods::LIST_MCP_SERVERS
            | methods::REQUEST_MCP_CHANGE
            | methods::GET_MCP_REQUEST
            // Vault input cards: an agent may ask in its own chat and poll for
            // the created reference; answering is the person's app alone
            // (`RespondVaultSecret` isn't here).
            | methods::REQUEST_VAULT_SECRET
            | methods::GET_VAULT_SECRET_REQUEST
            // Privileged-command cards: an agent may ask in its own
            // full-access chat and poll the run's status/output; only the
            // person's app answers (`RespondPrivilegedCommand` isn't here).
            | methods::REQUEST_PRIVILEGED_COMMAND
            | methods::GET_PRIVILEGED_COMMAND_REQUEST
            // Themes: data only (no consent: a theme can't run anything),
            // read, made, changed, deleted (yours only) and worn. Not the
            // window's watch.
            | methods::LIST_THEMES
            | methods::GET_THEME
            | methods::CREATE_THEME
            | methods::UPDATE_THEME
            | methods::DELETE_THEME
            | methods::USE_THEME
    )
}

/// Stable capability error codes transported without provider stderr.
pub mod capability_errors {
    pub const PULL_REQUESTS_CLI_UNAVAILABLE: &str = "pull_requests.cli_unavailable";
    pub const PULL_REQUESTS_AUTHENTICATION: &str = "pull_requests.authentication";
    pub const PULL_REQUESTS_RATE_LIMITED: &str = "pull_requests.rate_limited";
    pub const PULL_REQUESTS_TIMEOUT: &str = "pull_requests.timeout";
    pub const PULL_REQUESTS_DECODE: &str = "pull_requests.decode";
    pub const PULL_REQUESTS_COMMAND_FAILED: &str = "pull_requests.command_failed";
    /// `ReadToolOutput`: the host's journal doesn't hold that command (an
    /// old chat, or one whose journal is gone).
    pub const TOOL_OUTPUT_UNAVAILABLE: &str = "tool_output.unavailable";
    /// `ReadToolOutput`: the command has no result yet.
    pub const TOOL_OUTPUT_NOT_FINISHED: &str = "tool_output.not_finished";
}

#[derive(Debug, thiserror::Error)]
pub enum RpcError {
    #[error("unknown method: {0}")]
    UnknownMethod(String),
    #[error("bad params: {0}")]
    BadParams(String),
    /// Stable machine-readable capability failure preserved across transports.
    #[error("capability error: {0}")]
    Capability(String),
    #[error("{0}")]
    Failed(String),
    #[error("transport: {0}")]
    Transport(String),
    #[error("connection closed")]
    Closed,
}

/// A client-originated frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientFrame {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub params: serde_json::Value,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancel: bool,
}

/// A server-originated frame. Exactly one of `ok` / `err` / `item` / `done` is meaningful.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerFrame {
    pub id: u64,
    /// `"ok": null` is a reply whose value is `null` (for example an absent
    /// `Option`), distinct from a frame without `ok`.
    #[serde(
        default,
        deserialize_with = "present_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub ok: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub err: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub done: bool,
}

fn present_value<'de, D>(deserializer: D) -> Result<Option<serde_json::Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde_json::Value::deserialize(deserializer).map(Some)
}

/// What a service returns for one invocation.
pub enum RpcReply {
    /// Unary response — sent as `{id, ok}`.
    Value(serde_json::Value),
    /// Stream — each item sent as `{id, item}`, then `{id, done: true}` when it ends.
    Stream(BoxStream<'static, serde_json::Value>),
}

impl RpcReply {
    /// Serialize a value into a unary reply.
    pub fn value<T: Serialize>(value: &T) -> Result<Self, RpcError> {
        serde_json::to_value(value)
            .map(RpcReply::Value)
            .map_err(|e| RpcError::Failed(format!("serialize response: {e}")))
    }
}

/// Server-side dispatch: one implementation serves every transport.
#[async_trait]
pub trait RpcService: Send + Sync + 'static {
    async fn handle(&self, method: &str, params: serde_json::Value) -> Result<RpcReply, RpcError>;
}

/// Deserialize typed params out of the envelope's `params` value.
pub fn parse_params<T: serde::de::DeserializeOwned>(
    params: serde_json::Value,
) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(|e| RpcError::BadParams(e.to_string()))
}

/// Spawn an in-memory server for `service` and return a connected client.
/// Same envelopes, same dispatch loop as the WebSocket path — the in-process UI
/// transport (ARCHITECTURE §1 "zero serialization shortcuts").
pub fn memory_client(service: Arc<dyn RpcService>) -> RpcClient {
    let (client_out, server_in) = tokio::sync::mpsc::channel::<String>(256);
    let (server_out, client_in) = tokio::sync::mpsc::channel::<String>(256);
    tokio::spawn(serve_connection(service, server_out, server_in));
    RpcClient::new(client_out, client_in)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use std::sync::Mutex;

    struct TestService;

    struct CancelAwareService {
        dropped: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    }

    struct DropSignal(Option<tokio::sync::oneshot::Sender<()>>);

    impl Drop for DropSignal {
        fn drop(&mut self) {
            if let Some(dropped) = self.0.take() {
                let _ = dropped.send(());
            }
        }
    }

    #[async_trait]
    impl RpcService for CancelAwareService {
        async fn handle(
            &self,
            method: &str,
            _params: serde_json::Value,
        ) -> Result<RpcReply, RpcError> {
            if !matches!(
                method,
                methods::WATCH_CHECKOUT_CHANGE_REQUEST | methods::WATCH_HARNESS_UPDATES | "Silent"
            ) {
                return Err(RpcError::UnknownMethod(method.into()));
            }
            let guard = DropSignal(self.dropped.lock().unwrap().take());
            let stream = futures::stream::unfold(guard, |guard| async move {
                let item = std::future::pending::<Option<(serde_json::Value, DropSignal)>>().await;
                drop(guard);
                item
            });
            if method == methods::WATCH_HARNESS_UPDATES {
                // Update watches send an initial status snapshot, then may stay
                // quiet indefinitely. Legacy peers do not send a readiness frame.
                return Ok(RpcReply::Stream(
                    futures::stream::once(async { serde_json::json!([]) })
                        .chain(stream)
                        .boxed(),
                ));
            }
            Ok(RpcReply::Stream(stream.boxed()))
        }
    }

    #[async_trait]
    impl RpcService for TestService {
        async fn handle(
            &self,
            method: &str,
            params: serde_json::Value,
        ) -> Result<RpcReply, RpcError> {
            match method {
                "Echo" => Ok(RpcReply::Value(params)),
                "Count" => {
                    let n = params.get("n").and_then(|v| v.as_u64()).unwrap_or(0);
                    Ok(RpcReply::Stream(
                        futures::stream::iter((0..n).map(|i| serde_json::json!(i))).boxed(),
                    ))
                }
                "Never" => Ok(RpcReply::Stream(futures::stream::pending().boxed())),
                "Boom" => Err(RpcError::Failed("boom".into())),
                "Capability" => Err(RpcError::Capability(
                    capability_errors::PULL_REQUESTS_AUTHENTICATION.into(),
                )),
                other => Err(RpcError::UnknownMethod(other.into())),
            }
        }
    }

    #[test]
    fn a_bot_turn_is_written_by_the_app_not_by_an_agent() {
        // A wake is a turn in a bot's conversation: it grants the bot work to
        // do, so it is this device's app alone (an agent token cannot reach it),
        // and it is not routed through the peer relay (the queue is a local
        // file, and the chat's host is the only device that can start a turn).
        for method in [
            methods::WAKE_BOT,
            methods::LIST_BOT_TURNS,
            methods::MENTION_BOTS,
        ] {
            assert!(!agent_allowed(method), "{method}");
            assert!(
                !local_only(method),
                "{method}: a wake may come from a peer's app"
            );
        }
    }

    #[test]
    fn a_bot_thread_is_started_as_the_bot_and_forwarded_where_it_runs() {
        // A bot starts a thread as itself, from its own conversation: the
        // tool's agent token must reach both methods (ADR 0006), and the
        // engine's agent gate pins them to the bot whose conversation is
        // calling — so this is an allow-list entry, not a grant of power (the
        // engine refuses an archived bot, a chat that is not a bot's, and a
        // device that is not this one).
        for method in [methods::SPAWN_BOT_THREAD, methods::LIST_BOT_THREADS] {
            assert!(
                agent_allowed(method),
                "{method}: a bot starts its own threads"
            );
            assert!(
                !local_only(method),
                "{method}: a peer's app starts a thread where the bot runs"
            );
        }
        // What stays the app's alone: a turn is written by the app, and the
        // bot's rows are the app's (there is no agent verb for either).
        for method in [
            methods::WAKE_BOT,
            methods::LIST_BOT_TURNS,
            methods::CREATE_BOT,
        ] {
            assert!(!agent_allowed(method), "{method}");
        }
    }

    #[test]
    fn opening_a_bots_conversation_is_a_legacy_lookup_not_a_creation() {
        // Issue #425's Phase 3: the method stays for older clients, but it is
        // a lookup — the chat the bot row already names — and never a chat
        // made on the person's behalf. It is not an agent verb, so a bot
        // cannot use it to open anything either.
        assert!(
            !agent_allowed(methods::OPEN_BOT_CONVERSATION),
            "opening a conversation is the app's, not an agent's"
        );
        assert_eq!(
            methods::OPEN_BOT_CONVERSATION,
            "OpenBotConversation",
            "the wire name older clients send is unchanged"
        );
        // The app's deliberate `+` (and a bot's own bounded conversation) are
        // the ways a chat is made, and neither is the legacy call.
        assert_ne!(methods::NEW_BOT_CHAT, methods::OPEN_BOT_CONVERSATION);
        assert_ne!(
            methods::NEW_BOT_CONVERSATION,
            methods::OPEN_BOT_CONVERSATION
        );
    }

    #[test]
    fn a_bot_opens_its_own_conversation_and_the_engine_pins_it() {
        // Issue #455: a bot opens a new top-level conversation of its own. It is
        // an agent's reach (the tool speaks through the run's token), and the
        // engine's gate — not this list — is what pins the bot to the calling
        // conversation and refuses a thread, a plain chat or an archived bot.
        assert!(
            agent_allowed(methods::NEW_BOT_CONVERSATION),
            "a bot's own conversation opens one"
        );
        // The app's own `NewBotChat` (issue #180) stays the person's: a bot
        // opens its own conversation through its own method, never the app's.
        assert!(
            !agent_allowed(methods::NEW_BOT_CHAT),
            "the person's `+` is theirs"
        );
        // The new chat is hosted where the bot lives; a peer's app may reach it
        // (a bot's row syncs), so it is not local-only.
        assert!(!local_only(methods::NEW_BOT_CONVERSATION));
    }

    #[test]
    fn a_bots_projects_are_linked_by_the_app_or_the_settings_bot() {
        // A link widens where a bot's threads run, so it stays the person's
        // judgement: the app and the settings bot's own conversation may make
        // it (issue #610), and the engine's `settings_writer` pins that caller
        // — admitting the method here grants no other agent anything.
        for method in [methods::LINK_BOT_PROJECT, methods::UNLINK_BOT_PROJECT] {
            assert!(agent_allowed(method), "{method}");
            // The link is a row on the bot, which syncs: a peer's app edits it.
            assert!(!local_only(method), "{method}");
        }
    }

    #[test]
    fn a_bots_thread_limits_are_the_persons_to_set() {
        // Issue #406: a bot's fan-out is a decision about what it may do
        // unattended, so neither the bot's own override nor this device's
        // default is an agent's to write — the bound exists to be somebody
        // else's judgement. Both are the device's file/row, written where the
        // engine that enforces them runs.
        for method in [methods::SET_BOT_THREAD_LIMITS, methods::SET_THREAD_LIMITS] {
            assert!(!agent_allowed(method), "{method}");
        }
        assert!(!local_only(methods::SET_THREAD_LIMITS));
        assert!(!local_only(methods::SET_BOT_THREAD_LIMITS));
    }

    #[test]
    fn how_a_mid_turn_message_arrives_is_the_persons_to_choose() {
        // Issue #428: whether a message sent while a turn runs is steered into
        // it or queued behind it is how a person drives the turn, so neither
        // the bot's own mode nor this device's default is an agent's to write.
        // Both are the device's file/row, written where the engine's sender
        // reads them.
        for method in [methods::SET_BOT_SEND_MODE, methods::SET_SEND_MODE] {
            assert!(!agent_allowed(method), "{method}");
            assert!(!local_only(method), "{method}");
        }
    }

    #[test]
    fn a_bots_zeron_tool_profile_is_the_settings_surface_and_syncs() {
        // Issue #659: the settings bot may change a bot's tool profile from its
        // own conversation; the engine's `settings_writer` pins that caller,
        // and the profile lives on the synced bot row like its other settings.
        assert!(agent_allowed(methods::SET_BOT_TOOL_PROFILE));
        assert!(!local_only(methods::SET_BOT_TOOL_PROFILE));
    }

    #[test]
    fn a_bots_development_workflow_setting_is_the_settings_surface_and_syncs() {
        // Issue #999: the app and the settings bot's own conversation may
        // toggle a bot's development workflow; the engine's `settings_writer`
        // pins the agent caller, and the setting lives on the synced bot row.
        assert!(agent_allowed(methods::SET_BOT_DEVELOPMENT_WORKFLOW));
        assert!(!local_only(methods::SET_BOT_DEVELOPMENT_WORKFLOW));
    }

    #[test]
    fn a_bot_reads_and_the_settings_bot_writes_the_shared_bot_default() {
        // Issues #108/#607: Settings says what an unpinned bot will actually
        // run, so the read is on the agent allow-list; the write joins it
        // exactly as `SetBotBinding` did — the engine's `settings_writer`
        // accepts it only from the settings bot's own conversation, so
        // admission here grants no other agent anything.
        assert!(agent_allowed(methods::GET_BOT_MODEL_DEFAULT));
        assert!(agent_allowed(methods::SET_BOT_MODEL_DEFAULT));
    }

    #[test]
    fn a_bot_searches_its_own_memory_from_its_own_conversation() {
        // `memory_search` is the bot's tool, offered where the engine stamps
        // `ZERON_BOT_ID`: an agent's token has to reach the method (the run is
        // the bot), and the engine scopes it to the bot whose conversation is
        // calling. What it answers is a ranking of files the agent can already
        // read with its own file tools — so this is not a grant of reach.
        assert!(agent_allowed(methods::MEMORY_SEARCH));
        // The files live on the device that runs the bot's turns: a search
        // aimed at that device is forwarded like any other read of its folders.
        assert!(!local_only(methods::MEMORY_SEARCH));
    }

    #[test]
    fn this_hosts_pairing_string_never_crosses_the_relay() {
        // The string carries the bearer the direct listener authenticates
        // with, so it is answered over this device's own IPC alone: not to a
        // paired peer through the relay, and not to an agent's token either
        // (never on the allow-list, which is what keeps it the app's).
        assert!(local_only(methods::GET_DIRECT_SYNC));
        assert!(peer_refused(
            methods::GET_DIRECT_SYNC,
            &serde_json::Value::Null
        ));
        assert!(!agent_allowed(methods::GET_DIRECT_SYNC));
        assert!(local_only(methods::SET_DIRECT_SYNC_ENABLED));
        assert!(peer_refused(
            methods::SET_DIRECT_SYNC_ENABLED,
            &serde_json::Value::Null
        ));
        assert!(!agent_allowed(methods::SET_DIRECT_SYNC_ENABLED));
        assert!(local_only(methods::SET_DIRECT_SYNC_KIND));
        assert!(peer_refused(
            methods::SET_DIRECT_SYNC_KIND,
            &serde_json::Value::Null
        ));
        assert!(!agent_allowed(methods::SET_DIRECT_SYNC_KIND));
        // The host book's deactivate (issue #826) is this device's alone too.
        assert!(local_only(methods::DEACTIVATE_DIRECT_HOST));
        assert!(peer_refused(
            methods::DEACTIVATE_DIRECT_HOST,
            &serde_json::Value::Null
        ));
        assert!(!agent_allowed(methods::DEACTIVATE_DIRECT_HOST));
    }

    #[test]
    fn what_a_cloud_chat_reaches_is_set_by_this_devices_app_alone() {
        for method in [methods::CLOUD_SET_REACH, methods::CLOUD_SESSION_SET_REACH] {
            assert!(local_only(method), "{method}");
            assert!(peer_refused(method, &serde_json::Value::Null), "{method}");
            assert!(!agent_allowed(method), "{method}");
        }
    }

    #[test]
    fn managed_mcp_server_mutations_and_auth_are_local_only_and_never_agent_allowed() {
        for method in [
            methods::UPSERT_MCP_SERVER,
            methods::SET_MCP_SERVER_ENABLED,
            methods::DELETE_MCP_SERVER,
            methods::START_MCP_AUTH,
            methods::POLL_MCP_AUTH,
            methods::CANCEL_MCP_AUTH,
            methods::DISCONNECT_MCP_AUTH,
        ] {
            assert!(local_only(method), "{method}");
            assert!(peer_refused(method, &serde_json::Value::Null), "{method}");
            assert!(!agent_allowed(method), "{method}");
        }
        for method in [methods::WATCH_MCP_SERVERS, methods::REFRESH_MCP_SERVERS] {
            assert!(!local_only(method), "{method}");
            assert!(!agent_allowed(method), "{method}");
        }
        // An agent reads the (secret-free) list, and asks; the person answers,
        // in this device's app alone.
        assert!(!local_only(methods::LIST_MCP_SERVERS));
        assert!(agent_allowed(methods::LIST_MCP_SERVERS));
        for method in [methods::REQUEST_MCP_CHANGE, methods::GET_MCP_REQUEST] {
            assert!(local_only(method), "{method}");
            assert!(agent_allowed(method), "{method}");
        }
        assert!(local_only(methods::RESOLVE_MCP_REQUEST));
        assert!(peer_refused(
            methods::RESOLVE_MCP_REQUEST,
            &serde_json::Value::Null
        ));
        assert!(!agent_allowed(methods::RESOLVE_MCP_REQUEST));
    }

    #[test]
    fn vault_secret_cards_are_device_local_and_only_the_app_answers_them() {
        for method in [methods::REQUEST_VAULT_SECRET, methods::GET_VAULT_SECRET_REQUEST] {
            assert!(local_only(method), "{method}");
            assert!(peer_refused(method, &serde_json::Value::Null), "{method}");
            assert!(agent_allowed(method), "{method}");
        }
        assert!(local_only(methods::RESPOND_VAULT_SECRET));
        assert!(peer_refused(methods::RESPOND_VAULT_SECRET, &serde_json::Value::Null));
        assert!(!agent_allowed(methods::RESPOND_VAULT_SECRET));
    }

    #[test]
    fn privileged_command_cards_are_device_local_and_only_the_app_answers_them() {
        for method in [
            methods::REQUEST_PRIVILEGED_COMMAND,
            methods::GET_PRIVILEGED_COMMAND_REQUEST,
        ] {
            assert!(local_only(method), "{method}");
            assert!(peer_refused(method, &serde_json::Value::Null), "{method}");
            assert!(agent_allowed(method), "{method}");
        }
        assert!(local_only(methods::RESPOND_PRIVILEGED_COMMAND));
        assert!(peer_refused(
            methods::RESPOND_PRIVILEGED_COMMAND,
            &serde_json::Value::Null
        ));
        assert!(!agent_allowed(methods::RESPOND_PRIVILEGED_COMMAND));
    }

    #[test]
    fn plugin_methods_are_local_only_but_managing_delivering_and_serving() {
        for method in [
            methods::NEW_PLUGIN,
            methods::SIGN_PLUGIN,
            methods::VERIFY_PLUGIN,
            methods::LIST_PLUGIN_TOOLS,
            methods::WATCH_PLUGIN_TOOLS,
            methods::CALL_PLUGIN_TOOL,
            methods::SERVE_PLUGIN_TOOLS,
            methods::PLUGIN_TOOL_RESULT,
            methods::PLUGIN_SEND,
            methods::CALL_PLUGIN_SERVICE,
            methods::WATCH_PLUGIN_CHANNEL,
            methods::PLUGIN_SIGNING_KEY,
            methods::LIST_TEMPLATES,
            methods::CREATE_TEMPLATE,
            methods::USE_TEMPLATE,
            methods::TEMPLATE_STATUS,
            methods::DELETE_TEMPLATE,
            methods::EXPORT_TEMPLATE,
            methods::IMPORT_TEMPLATE,
            methods::DECIDE_TEMPLATE,
            methods::CHECK_TEMPLATE_UPDATES,
            methods::UPDATE_TEMPLATE,
            methods::DESCRIBE_APP,
            methods::LIST_THEMES,
            methods::GET_THEME,
            methods::CREATE_THEME,
            methods::UPDATE_THEME,
            methods::DELETE_THEME,
            methods::USE_THEME,
            methods::WATCH_THEMES,
        ] {
            assert!(local_only(method), "{method}");
        }
        assert!(!local_only(methods::PLUGIN_DELIVER));
        assert!(!local_only(methods::SERVE_PLUGIN_CALL));
        assert!(local_only(methods::PLUGIN_AGENTS));
        assert!(!local_only(methods::SERVE_PLUGIN_AGENTS));
        // Never an agent's: a plugin's grants are its own.
        assert!(
            !agent_allowed(methods::PLUGIN_AGENTS) && !agent_allowed(methods::SERVE_PLUGIN_AGENTS)
        );
        // Your other devices manage this one's plugins (Settings → Plugins).
        for method in [
            methods::LIST_PLUGINS,
            methods::WATCH_PLUGINS,
            methods::DECIDE_PLUGIN,
            methods::SET_PLUGIN_OFF,
            methods::REMOVE_PLUGIN,
            methods::INSTALL_PLUGIN,
            methods::STAGE_PLUGIN_PACKAGE,
            methods::REVIEW_PLUGIN,
            methods::CHECK_PLUGIN_UPDATES,
            methods::UPDATE_PLUGIN,
            methods::PLUGIN_STATUS,
        ] {
            assert!(!local_only(method), "{method}");
        }
    }

    #[tokio::test]
    async fn memory_call_stream_and_error() {
        let client = memory_client(Arc::new(TestService));

        let echoed = client
            .call("Echo", serde_json::json!({"x": 1}))
            .await
            .unwrap();
        assert_eq!(echoed, serde_json::json!({"x": 1}));

        let mut items = client
            .subscribe("Count", serde_json::json!({"n": 3}))
            .await
            .unwrap();
        let mut seen = Vec::new();
        while let Some(v) = items.recv().await {
            seen.push(v);
        }
        assert_eq!(
            seen,
            vec![
                serde_json::json!(0),
                serde_json::json!(1),
                serde_json::json!(2)
            ]
        );

        let err = client
            .call("Boom", serde_json::Value::Null)
            .await
            .unwrap_err();
        assert!(matches!(err, RpcError::Failed(m) if m == "boom"));

        let err = client
            .call("Capability", serde_json::Value::Null)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            RpcError::Capability(code)
                if code == capability_errors::PULL_REQUESTS_AUTHENTICATION
        ));
    }

    #[tokio::test]
    async fn checked_stream_acknowledges_support_and_preserves_unknown_method() {
        let client = memory_client(Arc::new(TestService));

        let mut items = client
            .subscribe_checked("Count", serde_json::json!({"n": 1}))
            .await
            .unwrap();
        assert_eq!(items.recv().await, Some(serde_json::json!(0)));
        assert_eq!(items.recv().await, None);

        let error = match client
            .subscribe_checked("FutureStream", serde_json::Value::Null)
            .await
        {
            Ok(_) => panic!("old service must reject unknown stream"),
            Err(error) => error,
        };
        assert!(matches!(error, RpcError::UnknownMethod(method) if method == "FutureStream"));
    }

    #[tokio::test]
    async fn dropping_checked_subscription_cancels_pending_server_stream() {
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        let client = memory_client(Arc::new(CancelAwareService {
            dropped: Mutex::new(Some(dropped_tx)),
        }));
        let stream = client
            .subscribe_checked(
                methods::WATCH_CHECKOUT_CHANGE_REQUEST,
                serde_json::Value::Null,
            )
            .await
            .unwrap();

        drop(stream);

        tokio::time::timeout(std::time::Duration::from_secs(1), dropped_rx)
            .await
            .expect("server stream cancelled")
            .expect("drop signal");
    }

    #[tokio::test]
    async fn scoped_subscription_returns_before_first_item_and_cancels_silence() {
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        let service = Arc::new(CancelAwareService {
            dropped: Mutex::new(Some(dropped_tx)),
        });
        let client = memory_client(service.clone());
        let stream = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            client.subscribe_scoped("Silent", serde_json::Value::Null),
        )
        .await
        .unwrap()
        .unwrap();
        while service.dropped.lock().unwrap().is_some() {
            tokio::task::yield_now().await;
        }
        drop(stream);
        tokio::time::timeout(std::time::Duration::from_secs(1), dropped_rx)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn dropping_one_device_update_watch_preserves_the_other() {
        let (first_tx, first_rx) = tokio::sync::oneshot::channel();
        let (second_tx, mut second_rx) = tokio::sync::oneshot::channel();
        let first = memory_client(Arc::new(CancelAwareService {
            dropped: Mutex::new(Some(first_tx)),
        }));
        let second = memory_client(Arc::new(CancelAwareService {
            dropped: Mutex::new(Some(second_tx)),
        }));
        let first_watch = first
            .subscribe_checked(methods::WATCH_HARNESS_UPDATES, serde_json::Value::Null)
            .await
            .unwrap();
        let second_watch = second
            .subscribe_checked(methods::WATCH_HARNESS_UPDATES, serde_json::Value::Null)
            .await
            .unwrap();

        drop(first_watch);
        tokio::time::timeout(std::time::Duration::from_secs(1), first_rx)
            .await
            .expect("first device's quiet stream cancelled")
            .expect("first drop signal");
        assert!(matches!(
            second_rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));

        drop(second_watch);
        tokio::time::timeout(std::time::Duration::from_secs(1), second_rx)
            .await
            .expect("second device's quiet stream cancelled")
            .expect("second drop signal");
    }

    #[tokio::test]
    async fn unary_null_reply_resolves_the_call() {
        let client = memory_client(Arc::new(TestService));
        let reply = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            client.call("Echo", serde_json::Value::Null),
        )
        .await
        .expect("a null reply is a reply")
        .unwrap();
        assert_eq!(reply, serde_json::Value::Null);
        let frame: ServerFrame = serde_json::from_str(r#"{"id":1,"ok":null}"#).unwrap();
        assert_eq!(frame.ok, Some(serde_json::Value::Null));
        let frame: ServerFrame = serde_json::from_str(r#"{"id":1,"done":true}"#).unwrap();
        assert_eq!(frame.ok, None);
    }

    /// Serve `TestService` on an ephemeral port behind `token`.
    async fn serve_test(token: &str) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(serve_ws_listener(
            listener,
            Arc::new(TestService),
            token.to_string(),
        ));
        port
    }

    #[tokio::test]
    async fn websocket_round_trip() {
        let token = ipc_auth::generate_token().unwrap();
        let port = serve_test(&token).await;

        let client = connect_ws(&format!("ws://127.0.0.1:{port}"), Some(&token))
            .await
            .unwrap();
        let echoed = client
            .call("Echo", serde_json::json!("hello"))
            .await
            .unwrap();
        assert_eq!(echoed, serde_json::json!("hello"));

        let mut items = client
            .subscribe("Count", serde_json::json!({"n": 2}))
            .await
            .unwrap();
        assert_eq!(items.recv().await, Some(serde_json::json!(0)));
        assert_eq!(items.recv().await, Some(serde_json::json!(1)));
        assert_eq!(items.recv().await, None);
    }

    /// A reply past tungstenite's default 16 MiB frame cap (a long chat's
    /// transcript watch) must arrive, not drop the connection.
    #[tokio::test]
    async fn websocket_carries_messages_past_the_default_frame_cap() {
        let token = ipc_auth::generate_token().unwrap();
        let port = serve_test(&token).await;
        // Multi-byte chars so fragment boundaries land mid-codepoint.
        let big = "é".repeat(9_500_000);

        let client = connect_ws(&format!("ws://127.0.0.1:{port}"), Some(&token))
            .await
            .unwrap();
        let echoed = client.call("Echo", serde_json::json!(big)).await.unwrap();
        assert_eq!(echoed.as_str().map(str::len), Some(big.len()));
        assert_eq!(client.close_reason(), None);

        // A peer still on tungstenite's default limits (an older app build)
        // reassembles the fragmented reply too.
        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
        let mut req = format!("ws://127.0.0.1:{port}")
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
        let (mut legacy, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        let request = serde_json::to_string(&ClientFrame {
            id: 1,
            method: Some("Echo".into()),
            params: serde_json::json!(big),
            cancel: false,
        })
        .unwrap();
        // It sends one unfragmented frame past 16 MiB: the raised cap takes it.
        assert!(request.len() > 16 << 20);
        legacy.send(Message::Text(request)).await.unwrap();
        let reply = loop {
            match legacy.next().await.unwrap().unwrap() {
                Message::Text(text) => break text,
                _ => continue,
            }
        };
        let frame: ServerFrame = serde_json::from_str(&reply).unwrap();
        assert_eq!(
            frame.ok.and_then(|v| v.as_str().map(str::len)),
            Some(big.len())
        );
    }

    /// Raw handshake status for a dial with the given headers (`None` = served).
    async fn handshake_status(port: u16, headers: &[(&str, &str)]) -> Option<u16> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut req = format!("ws://127.0.0.1:{port}")
            .into_client_request()
            .unwrap();
        for (name, value) in headers {
            req.headers_mut().insert(
                tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(name.as_bytes())
                    .unwrap(),
                value.parse().unwrap(),
            );
        }
        match tokio_tungstenite::connect_async(req).await {
            Ok(_) => None,
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                Some(response.status().as_u16())
            }
            Err(other) => panic!("unexpected handshake failure: {other}"),
        }
    }

    #[tokio::test]
    async fn handshake_with_origin_header_is_rejected() {
        let token = ipc_auth::generate_token().unwrap();
        let port = serve_test(&token).await;
        let bearer = format!("Bearer {token}");

        // A browser page opening ws://127.0.0.1:{port} always sends Origin;
        // the server must refuse the handshake before serving any RPC — even
        // when the bearer is right.
        assert_eq!(
            handshake_status(
                port,
                &[
                    ("origin", "https://evil.example"),
                    ("authorization", &bearer)
                ]
            )
            .await,
            Some(403),
            "handshake carrying an Origin header must be rejected"
        );

        // A native viewport (no Origin) still connects and can call RPC — the
        // reject must not be a blanket denial.
        let client = connect_ws(&format!("ws://127.0.0.1:{port}"), Some(&token))
            .await
            .unwrap();
        let echoed = client.call("Echo", serde_json::json!("ok")).await.unwrap();
        assert_eq!(echoed, serde_json::json!("ok"));
    }

    /// Answers every method with the caller it ran as.
    struct WhoAsked;
    #[async_trait]
    impl RpcService for WhoAsked {
        async fn handle(
            &self,
            _method: &str,
            _params: serde_json::Value,
        ) -> Result<RpcReply, RpcError> {
            Ok(RpcReply::Value(serde_json::json!(format!(
                "{:?}",
                crate::caller()
            ))))
        }
    }

    /// R6/R16: the agent-scoped token (what `zeron mcp` holds) reaches its
    /// tools' methods as an agent, and nothing that decides, signs, updates
    /// or hands out credentials; the full token still reaches everything.
    #[tokio::test]
    async fn the_agent_token_refuses_everything_that_grants_power() {
        let tokens = ipc_auth::IpcTokens::generate().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(serve_ws_listener_scoped(
            listener,
            Arc::new(WhoAsked),
            tokens.clone(),
        ));
        let url = format!("ws://127.0.0.1:{port}");

        let agent = connect_ws(&url, Some(&tokens.agent)).await.unwrap();
        for method in [
            methods::DECIDE_PLUGIN,
            methods::REVIEW_PLUGIN,
            methods::STAGE_PLUGIN_PACKAGE,
            methods::SIGN_PLUGIN,
            methods::PLUGIN_SIGNING_KEY,
            methods::DECIDE_TEMPLATE,
            methods::REVIEW_TEMPLATE,
            methods::UPDATE_PLUGIN,
            methods::UPDATE_TEMPLATE,
            methods::APPLY_UPDATE,
            methods::SET_PLUGIN_OFF,
            methods::REMOVE_PLUGIN,
            methods::SET_BUILTIN_PLUGINS,
            methods::OPEN_TERMINAL,
            methods::WRITE_TERMINAL,
            methods::WRITE_WORKSPACE_FILE,
            // The window's own watch of the theme files.
            methods::WATCH_THEMES,
            methods::READ_TOOL_OUTPUT,
        ] {
            assert!(!agent_allowed(method), "{method}");
            match agent.call(method, serde_json::json!({})).await {
                Err(RpcError::Failed(message)) => assert!(
                    message.contains("isn't open to agents"),
                    "{method}: {message}"
                ),
                other => panic!("an agent reached {method}: {other:?}"),
            }
        }
        let asked = agent
            .call(methods::LIST_PLUGINS, serde_json::json!({}))
            .await
            .unwrap();
        assert!(asked.as_str().unwrap().starts_with("Agent"), "{asked}");
        // Exporting a plugin reaches the engine as the agent's, which keeps
        // it to Crosspond's plugin-exports folder (R29).
        let asked = agent
            .call(methods::EXPORT_PLUGIN, serde_json::json!({}))
            .await
            .unwrap();
        assert!(asked.as_str().unwrap().starts_with("Agent"), "{asked}");
        // A command reaches the engine as the agent's, which runs it only
        // for a chat with full access.
        let asked = agent
            .call(methods::RUN_COMMAND, serde_json::json!({}))
            .await
            .unwrap();
        assert!(asked.as_str().unwrap().starts_with("Agent"), "{asked}");
        // The theme tools' methods, exactly: data only.
        for method in [
            methods::LIST_THEMES,
            methods::GET_THEME,
            methods::CREATE_THEME,
            methods::UPDATE_THEME,
            methods::DELETE_THEME,
            methods::USE_THEME,
        ] {
            assert!(agent_allowed(method), "{method}");
            let asked = agent.call(method, serde_json::json!({})).await.unwrap();
            assert!(
                asked.as_str().unwrap().starts_with("Agent"),
                "{method}: {asked}"
            );
        }

        let app = connect_ws(&url, Some(&tokens.full)).await.unwrap();
        for method in [methods::DECIDE_PLUGIN, methods::REVIEW_TEMPLATE] {
            let asked = app.call(method, serde_json::json!({})).await.unwrap();
            assert_eq!(asked, serde_json::json!("Local"), "{method}");
        }
    }

    /// A connection presenting the **shared** agent token cannot name a chat
    /// by setting `x-zeron-chat`: the header is a claim, and the run token is
    /// the authority. A run's own token pins the connection to the chat the
    /// engine minted it for.
    ///
    /// This is half of the hole issue #433 found: the shared token plus a
    /// forged `x-zeron-chat` reached another chat's tasks, threads, memory and
    /// transcript, and `PublishVisual` into another live turn. Here the
    /// engine's own pinned-method rule (`CALLING_CHAT_METHODS`) is what a
    /// forged header meets: the connection names no chat at all, so the call
    /// is refused, and the run token's chat is the only one a call acts on.
    ///
    /// The other half is the engine's own: the argument-addressed methods
    /// (`WatchDocMessages` and the queue, which are not calling-chat methods)
    /// used to trust the `chatId` they were handed. That is tested against a
    /// real `EngineRpc` in `crates/engine/tests/agent_scope_ws.rs`, because a
    /// stub like this one cannot see it.
    #[tokio::test]
    async fn a_forged_chat_header_on_the_shared_agent_token_names_no_chat() {
        let tokens = ipc_auth::IpcTokens::generate().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(serve_ws_listener_scoped(
            listener,
            Arc::new(WhatChat),
            tokens.clone(),
        ));
        let url = format!("ws://127.0.0.1:{port}");

        // The shared token + `x-zeron-chat: victim` still arrives as an agent
        // with no chat: the header is never the caller's identity.
        let spoofed = dial_with(&url, &tokens.agent, Some((ipc_auth::CHAT_HEADER, "victim"))).await;
        let seen = spoofed
            .call(methods::PUBLISH_VISUAL, serde_json::json!({}))
            .await;
        match seen {
            Err(RpcError::Failed(message)) => assert!(
                message.contains("names none") || message.contains("acts on the calling chat only"),
                "{message}"
            ),
            other => panic!("a forged header reached PublishVisual: {other:?}"),
        }
        // A read that needs a bot's conversation resolves nothing either: the
        // caller names no chat, so the engine's own gate has nothing to use.
        let asked = spoofed
            .call(methods::LIST_TASKS, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(asked, serde_json::json!("agent:none"), "{asked}");

        // A run token names its chat, and only it.
        let run = tokens.runs.mint("mine").unwrap();
        let pinned = dial_with(&url, run.token(), Some((ipc_auth::CHAT_HEADER, "victim"))).await;
        let asked = pinned
            .call(methods::LIST_TASKS, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(asked, serde_json::json!("agent:mine"), "{asked}");
        // Its own chat's visual is accepted; another chat's is not.
        let own = pinned
            .call(
                methods::PUBLISH_VISUAL,
                serde_json::json!({ "chatId": "mine" }),
            )
            .await
            .unwrap();
        assert_eq!(own, serde_json::json!("agent:mine"), "{own}");
        let refused = pinned
            .call(
                methods::PUBLISH_VISUAL,
                serde_json::json!({ "chatId": "victim" }),
            )
            .await
            .unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("acts on the calling chat only"),
            "{refused}"
        );
        // The app's full token is the person: no chat claim applies.
        let app = dial_with(&url, &tokens.full, Some((ipc_auth::CHAT_HEADER, "victim"))).await;
        let asked = app
            .call(methods::LIST_TASKS, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(asked, serde_json::json!("local"), "{asked}");
    }

    /// Answers the chat a call runs as: `local`, `agent:<chat>`, or
    /// `agent:none` when the caller names no chat (a shared agent token).
    struct WhatChat;
    #[async_trait]
    impl RpcService for WhatChat {
        async fn handle(
            &self,
            _method: &str,
            _params: serde_json::Value,
        ) -> Result<RpcReply, RpcError> {
            let who = match crate::caller() {
                crate::Caller::Local => "local".to_owned(),
                crate::Caller::Agent { chat: Some(chat) } => format!("agent:{chat}"),
                crate::Caller::Agent { chat: None } => "agent:none".to_owned(),
                other => format!("{other:?}"),
            };
            Ok(RpcReply::Value(serde_json::json!(who)))
        }
    }

    /// Dial `url` with `token` and any extra headers (a chat claim).
    async fn dial_with(url: &str, token: &str, headers: Option<(&str, &str)>) -> RpcClient {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = url.into_client_request().unwrap();
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
        if let Some((name, value)) = headers {
            request.headers_mut().insert(
                tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(name.as_bytes())
                    .unwrap(),
                value.parse().unwrap(),
            );
        }
        let (ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        let (out_tx, out_rx) = tokio::sync::mpsc::channel::<String>(256);
        let (in_tx, in_rx) = tokio::sync::mpsc::channel::<String>(256);
        let client = RpcClient::new(out_tx, in_rx);
        tokio::spawn(async move {
            crate::ws::pump(ws, out_rx, in_tx).await;
        });
        client
    }

    /// Your other devices review, allow and install plugins here (the
    /// review decides who may allow, `plugins/reviews.rs`); a path on their
    /// disk, signing with this device's key, templates' consent and
    /// credentials stay this device's.
    #[test]
    fn peers_may_review_allow_and_install_but_not_sign_or_name_a_path() {
        let hash = "ab".repeat(32);
        assert!(!peer_refused(
            methods::DECIDE_PLUGIN,
            &serde_json::json!({"id": "x", "allow": true, "hash": hash, "review": "r"})
        ));
        assert!(!peer_refused(
            methods::DECIDE_PLUGIN,
            &serde_json::json!({"id": "x", "allow": false})
        ));
        assert!(!peer_refused(
            methods::REVIEW_PLUGIN,
            &serde_json::json!({"id": "x", "hash": hash})
        ));
        assert!(!peer_refused(
            methods::STAGE_PLUGIN_PACKAGE,
            &serde_json::json!({"data": ""})
        ));
        assert!(!peer_refused(
            methods::INSTALL_PLUGIN,
            &serde_json::json!({"upload": "u"})
        ));
        assert!(peer_refused(
            methods::INSTALL_PLUGIN,
            &serde_json::json!({"path": "/x"})
        ));
        assert!(!peer_refused(
            methods::INSTALL_PLUGIN,
            &serde_json::json!({"url": "https://x", "path": null})
        ));
        assert!(peer_refused(
            methods::REVIEW_TEMPLATE,
            &serde_json::json!({})
        ));
        assert!(peer_refused(methods::SIGN_PLUGIN, &serde_json::json!({})));
    }

    /// What a consent window sends another device is never an agent's: no
    /// agent token reaches these here, and its engine won't carry them.
    #[test]
    fn approvals_and_files_go_to_another_device_only_from_the_app() {
        for (method, params) in [
            (methods::REVIEW_PLUGIN, serde_json::json!({})),
            (methods::STAGE_PLUGIN_PACKAGE, serde_json::json!({})),
            (methods::DECIDE_PLUGIN, serde_json::json!({"allow": true})),
            (methods::DECIDE_PLUGIN, serde_json::json!({"allow": "yes"})),
            (methods::INSTALL_PLUGIN, serde_json::json!({"upload": "u"})),
        ] {
            assert!(app_forward_only(method, &params), "{method} {params}");
            assert!(
                !agent_allowed(method) || method == methods::INSTALL_PLUGIN,
                "{method}"
            );
        }
        assert!(!app_forward_only(
            methods::DECIDE_PLUGIN,
            &serde_json::json!({"allow": false})
        ));
        assert!(!app_forward_only(
            methods::INSTALL_PLUGIN,
            &serde_json::json!({"url": "https://x"})
        ));
        assert!(!app_forward_only(
            methods::LIST_PLUGINS,
            &serde_json::json!({})
        ));
    }

    #[tokio::test]
    async fn handshake_requires_the_engine_bearer() {
        let token = ipc_auth::generate_token().unwrap();
        let port = serve_test(&token).await;

        // Any local process can reach the port; without the token it gets 401.
        assert_eq!(handshake_status(port, &[]).await, Some(401));
        let wrong = format!("Bearer {}", ipc_auth::generate_token().unwrap());
        assert_eq!(
            handshake_status(port, &[("authorization", &wrong)]).await,
            Some(401)
        );
        assert_eq!(
            handshake_status(port, &[("authorization", &token)]).await,
            Some(401),
            "the Bearer scheme is required"
        );
        let url = format!("ws://127.0.0.1:{port}");
        assert!(connect_ws(&url, None).await.is_err());
        let error = match connect_ws(&url, Some("not-the-token")).await {
            Ok(_) => panic!("a wrong token must not be served"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("401"), "{error}");

        // The right token is served.
        let right = format!("Bearer {token}");
        assert_eq!(
            handshake_status(port, &[("authorization", &right)]).await,
            None
        );
        let client = connect_ws(&url, Some(&token)).await.unwrap();
        assert_eq!(
            client.call("Echo", serde_json::json!(7)).await.unwrap(),
            serde_json::json!(7)
        );
    }

    #[tokio::test]
    async fn connect_ipc_reads_the_published_token_at_dial_time() {
        let dir = tempfile::tempdir().unwrap();
        // Engine start #1.
        let first = ipc_auth::issue_token(dir.path()).unwrap();
        let first_port = serve_test(&first).await;
        let client = connect_ipc(first_port, Some(dir.path())).await.unwrap();
        assert_eq!(
            client.call("Echo", serde_json::json!(1)).await.unwrap(),
            serde_json::json!(1)
        );

        // Engine restart: a new token replaces the file. The next dial picks
        // it up without any client-side configuration.
        let second = ipc_auth::issue_token(dir.path()).unwrap();
        let second_port = serve_test(&second).await;
        let client = connect_ipc(second_port, Some(dir.path())).await.unwrap();
        assert_eq!(
            client.call("Echo", serde_json::json!(2)).await.unwrap(),
            serde_json::json!(2)
        );

        // A client holding only the stale file is refused with a clear reason.
        let stale = tempfile::tempdir().unwrap();
        ipc_auth::write_token(&ipc_auth::token_path(stale.path()), &first).unwrap();
        let error = match connect_ipc(second_port, Some(stale.path())).await {
            Ok(_) => panic!("a rotated token must not be served"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("rejected"), "{error}");
    }

    #[test]
    fn shared_bot_pr3_methods_are_allowed_to_pinned_direct_peers() {
        for method in [
            methods::SHARED_BOT_INVITE,
            methods::ACCEPT_SHARED_BOT_INVITE,
            methods::REVOKE_SHARED_BOT_MEMBER,
            methods::UPDATE_MY_SHARED_MEMBER_PROFILE,
            methods::SUBMIT_SHARED_MESSAGE,
            methods::SUBMIT_SHARED_MEMORY_PROPOSAL,
            methods::WITHDRAW_SHARED_MEMORY_PROPOSAL,
            methods::PULL_SHARED_BOT_DOCUMENT,
            methods::PULL_SHARED_MEMORY_DOCUMENT,
            methods::PULL_SHARED_BOT_REPLICA,
        ] {
            assert!(peer_allowed(method, &serde_json::json!({})), "{method}");
            assert!(!local_only(method), "{method} crosses the peer seam");
        }
    }

    #[test]
    fn shared_bot_v2_pr5_replica_pull_is_peer_allowed_and_never_local_only_or_agent_allowed() {
        let method = methods::PULL_SHARED_BOT_REPLICA;
        assert!(peer_allowed(method, &serde_json::json!({})), "{method}");
        assert!(!peer_refused(method, &serde_json::json!({})), "{method}");
        assert!(!local_only(method), "{method}");
        assert!(!agent_allowed(method), "{method}");
    }

    #[test]
    fn shared_bot_pr4_read_is_local_only_and_never_peer_or_agent_allowed() {
        for method in [methods::GET_SHARED_BOTS, methods::WATCH_SHARED_BOTS] {
            assert!(local_only(method), "{method}");
            assert!(
                !peer_allowed(method, &serde_json::json!({})),
                "{method}: never relayed to a peer"
            );
            assert!(!agent_allowed(method), "{method}");
        }
    }

    #[test]
    fn shared_bot_pr5_writer_methods_are_local_only_and_never_peer_or_agent_allowed() {
        for method in [
            methods::PREVIEW_SHARED_MESSAGE,
            methods::ENQUEUE_SHARED_OUTBOX_ITEM,
            methods::LIST_SHARED_OUTBOX,
            methods::FLUSH_SHARED_OUTBOX,
            methods::DISCARD_SHARED_OUTBOX_ITEM,
            methods::LINK_SHARED_BOT,
            methods::UNLINK_SHARED_BOT,
            methods::SEND_SHARED_MESSAGE_TO_LOCAL_BOT,
        ] {
            assert!(local_only(method), "{method}");
            assert!(
                !peer_allowed(method, &serde_json::json!({})),
                "{method}: never relayed to a peer"
            );
            assert!(!agent_allowed(method), "{method}");
        }
    }

    #[test]
    fn shared_bot_pr6_memory_methods_are_local_only_and_never_peer_or_agent_allowed() {
        for method in [
            methods::PREVIEW_SHARED_MEMORY_EDIT,
            methods::APPLY_SHARED_MEMORY_EDIT,
            methods::ROLLBACK_SHARED_MEMORY_ENTRY,
            methods::SEND_SHARED_MEMORY_ENTRY_TO_LOCAL_BOT,
            methods::DECLINE_SHARED_MEMORY_PROPOSAL,
        ] {
            assert!(local_only(method), "{method}");
            assert!(
                !peer_allowed(method, &serde_json::json!({})),
                "{method}: never relayed to a peer"
            );
            assert!(!agent_allowed(method), "{method}: never a model tool path");
        }
    }

    #[test]
    fn shared_bot_v2_pr3_room_methods_are_local_only_and_never_peer_or_agent_allowed() {
        for method in [
            methods::CREATE_SHARED_ROOM,
            methods::UPDATE_SHARED_ROOM,
            methods::SET_SHARED_ROOM_ARCHIVED,
        ] {
            assert!(local_only(method), "{method}");
            assert!(peer_refused(method, &serde_json::Value::Null), "{method}");
            assert!(!peer_allowed(method, &serde_json::Value::Null), "{method}");
            assert!(!agent_allowed(method), "{method}");
        }
    }

    #[test]
    fn shared_bot_v2_pr1_identity_methods_are_local_only() {
        for method in [
            methods::CREATE_USER_ID,
            methods::GET_USER_ID,
            methods::CREATE_DEVICE_LINK_OFFER,
            methods::APPROVE_DEVICE_LINK_OFFER,
            methods::ACCEPT_DEVICE_LINK_ANSWER,
            methods::LIST_DEVICE_GRANTS,
        ] {
            assert!(local_only(method), "{method}");
            assert!(peer_refused(method, &serde_json::Value::Null), "{method}");
            assert!(!peer_allowed(method, &serde_json::Value::Null), "{method}");
        }
    }

    #[tokio::test]
    async fn dropping_stream_receiver_cancels_server_side() {
        let client = memory_client(Arc::new(TestService));
        let items = client
            .subscribe("Never", serde_json::Value::Null)
            .await
            .unwrap();
        drop(items);
        // The next unary call still works — the dead stream didn't wedge the connection.
        let echoed = client.call("Echo", serde_json::json!(2)).await.unwrap();
        assert_eq!(echoed, serde_json::json!(2));
    }
}
