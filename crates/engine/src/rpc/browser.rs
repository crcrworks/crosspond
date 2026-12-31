//! A bot's browser tabs on the IPC (issue #472): the engine's half.
//!
//! The pages live in the app that shows them, so the engine's job here is
//! exactly three things, and each is the same discipline ADR 0071 set for GUI
//! machines:
//!
//! - **Ownership is attribution.** A tab records the chat that opened it, or
//!   the person for one they opened. The engine takes the calling chat from
//!   the transport ([`super::bot_threads::calling_chat`]), never from the
//!   arguments, so `open` attributes a new tab to the real caller; any chat may
//!   list, inspect and act on any tab in the window (issue #1040).
//! - **One door, this device's.** The app writes its door (`browser-host.json`)
//!   into the engine's own data dir: a loopback port, a bearer minted for that
//!   run, the app's pid and version. Nothing on the public network, no CDP
//!   port, and a call that comes back refused says which — the app is not up,
//!   or the door is stale.
//! - **The answer, as it is.** A `BrowserReply` crosses untouched (bounded
//!   snapshots are bounded in `zeron_browser`), and a refusal is
//!   `BrowserError`'s own words so a model reads why a ref went stale rather
//!   than a generic failure.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde_json::{Value, json};
use zeron_browser::door;
use zeron_proto::browser::{
    BrowserCall, BrowserLoginRequest, BrowserReply, BrowserSecretHandoff, HANDOFF_TTL_MS,
    LoginAccount,
};
use zeron_proto::vault::{ConnectionKind, ConnectionStatus, SecretMaterial};
use zeron_rpc::{RpcError, RpcReply, methods};

/// A metadata-only login request the person may approve in the trusted
/// screen. It lives in the engine until one fill, cancel or expiry; it never
/// carries a secret value.
#[derive(Clone)]
struct PendingLogin {
    owner: String,
    request: BrowserLoginRequest,
}

fn pending_logins() -> &'static Mutex<HashMap<String, PendingLogin>> {
    static PENDING: OnceLock<Mutex<HashMap<String, PendingLogin>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn origin_allowed(connection: &zeron_proto::vault::Connection, origin: &str) -> bool {
    connection
        .allowed_endpoints
        .iter()
        .any(|endpoint| zeron_browser::origin_of(endpoint).as_deref() == Some(origin))
}

/// RFC 6238 TOTP (SHA-1, 30 s, 6 digits) over a base32 secret. The code is
/// handed to the browser handoff and is never returned to an agent nor
/// registered in the known-secret registry (§5.4).
fn totp_now(secret: &str, unix_secs: u64) -> Result<String, String> {
    use hmac::{Hmac, Mac};
    use sha1::Sha1;
    let cleaned: String = secret
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '=')
        .collect::<String>()
        .to_ascii_uppercase();
    if cleaned.is_empty() {
        return Err("the one-time-code secret is empty".into());
    }
    let mut bytes = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for ch in cleaned.bytes() {
        let value = match ch {
            b'A'..=b'Z' => (ch - b'A') as u32,
            b'2'..=b'7' => (ch - b'2' + 26) as u32,
            _ => return Err("the one-time-code secret isn't base32".into()),
        };
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    let counter = unix_secs / 30;
    let mut mac = Hmac::<Sha1>::new_from_slice(&bytes)
        .map_err(|_| "the one-time-code secret isn't usable".to_owned())?;
    mac.update(&counter.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = (digest[digest.len() - 1] & 0x0f) as usize;
    let binary = ((digest[offset] & 0x7f) as u32) << 24
        | (digest[offset + 1] as u32) << 16
        | (digest[offset + 2] as u32) << 8
        | digest[offset + 3] as u32;
    Ok(format!("{:06}", binary % 1_000_000))
}

fn value_for_field(
    field_kind: &str,
    material: &SecretMaterial,
    connection: &zeron_proto::vault::Connection,
) -> Result<String, String> {
    let secret = material.expose_for_grant();
    let pick = |names: &[&str]| -> Option<String> {
        match secret {
            Value::String(text) => Some(text.clone()),
            Value::Object(map) => names
                .iter()
                .find_map(|name| map.get(*name).and_then(Value::as_str).map(str::to_owned)),
            _ => None,
        }
    };
    match field_kind {
        "password" => {
            // A plain string secret is the password; an object names it.
            if let Value::String(text) = secret {
                return Ok(text.clone());
            }
            pick(&["password", "appPassword", "app_password", "value", "secret"])
                .ok_or_else(|| "the connection has no password for this field".to_owned())
        }
        "username" | "email" => pick(&["username", "email", "login", "account"])
            .or_else(|| connection.account_label.clone())
            .ok_or_else(|| "the connection has no account name for this field".to_owned()),
        "one-time-code" => {
            let seed = pick(&["totp", "totpSecret", "totp_secret", "secret", "seed"])
                .or_else(|| match secret {
                    Value::String(text) => Some(text.clone()),
                    _ => None,
                })
                .ok_or_else(|| "the connection has no one-time-code secret".to_owned())?;
            totp_now(&seed, (now_ms() / 1000) as u64)
        }
        other => Err(format!("`{other}` isn't a login field kind")),
    }
}

/// `BrowserLoginApprove {requestId, connectionId?, cancel?}` — the person's
/// trusted screen approval. The Vault value crosses only a dedicated
/// [`BrowserSecretHandoff`] over the app's loopback door; the reply names the
/// outcome, never the value. One request, one fill.
/// Pending fill requests as metadata only, for the person's trusted screen.
/// Never includes a secret value.
pub(crate) fn pending_login_requests() -> Vec<BrowserLoginRequest> {
    let now = now_ms();
    let Ok(mut map) = pending_logins().lock() else {
        return Vec::new();
    };
    map.retain(|_, p| p.request.expires_at > now);
    let mut requests: Vec<BrowserLoginRequest> =
        map.values().map(|p| p.request.clone()).collect();
    requests.sort_by_key(|r| r.expires_at);
    requests
}

pub(crate) async fn approve_login(
    rpc: &EngineRpc,
    vault: &std::sync::Arc<crate::local_vault::LocalVault>,
    params: Value,
) -> Result<RpcReply, RpcError> {
    if matches!(zeron_rpc::caller(), zeron_rpc::Caller::Agent { .. }) {
        return Err(RpcError::Failed(
            "Only the person approves a Vault fill in Crosspond's own screen".into(),
        ));
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Params {
        request_id: String,
        #[serde(default)]
        connection_id: Option<String>,
        #[serde(default)]
        cancel: bool,
    }
    let p: Params = serde_json::from_value(params).map_err(|_| {
        RpcError::BadParams("expected {requestId, connectionId?}".into())
    })?;
    let pending = pending_logins()
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&p.request_id))
        .ok_or_else(|| {
            RpcError::Failed(
                "That Vault fill request is no longer pending: ask again from the browser".into(),
            )
        })?;
    if p.cancel {
        return RpcReply::value(&json!({
            "requestId": p.request_id,
            "outcome": "cancelled",
        }));
    }
    let now = now_ms();
    if pending.request.expires_at <= now {
        return Err(RpcError::Failed(
            "That Vault fill request has expired: ask again from the browser".into(),
        ));
    }
    let connection_id = p.connection_id.ok_or_else(|| {
        RpcError::BadParams("the approval names the Vault connection the person chose".into())
    })?;
    let connection = vault
        .get_connection(&connection_id)
        .map_err(|err| RpcError::Failed(format!("Local Vault unavailable: {err}")))?
        .ok_or_else(|| RpcError::Failed("connection not found".into()))?;
    if connection.kind == ConnectionKind::Plugin {
        return Err(RpcError::Failed(
            "A plugin-owned connection's grant is never handed to a browser fill".into(),
        ));
    }
    if connection.status != ConnectionStatus::Connected {
        return Err(RpcError::Failed("connection is not connected".into()));
    }
    if connection.service != pending.request.service {
        return Err(RpcError::Failed(format!(
            "the connection is for `{}`, not `{}`",
            connection.service, pending.request.service
        )));
    }
    if !origin_allowed(&connection, &pending.request.origin) {
        return Err(RpcError::Failed(
            "the connection isn't allowed for this page's origin".into(),
        ));
    }
    let auth_ref = connection
        .auth_ref
        .as_deref()
        .ok_or_else(|| RpcError::Failed("connection has no secret".into()))?;
    // Internal grant/injection access: audited under `browser.autofill`;
    // kill-switch, connection state and decryption are checked in the Vault.
    let material = vault
        .material_for_use(auth_ref, "browser.autofill", Some(&connection.id))
        .map_err(|err| RpcError::Failed(format!("Vault refused the grant: {err}")))?;
    let value = value_for_field(&pending.request.field_kind, &material, &connection)
        .map_err(RpcError::Failed)?;
    if value.is_empty() || value.len() > 4096 {
        return Err(RpcError::Failed(
            "the Vault value can't fill this field".into(),
        ));
    }
    let nonce = uuid::Uuid::new_v4().to_string();
    let handoff = BrowserSecretHandoff {
        request_id: pending.request.request_id.clone(),
        tab_id: pending.request.tab_id.clone(),
        generation: pending.request.generation,
        origin: pending.request.origin.clone(),
        target_ref: pending.request.target_ref.clone(),
        field_kind: pending.request.field_kind.clone(),
        nonce,
        expires_at: now + HANDOFF_TTL_MS,
        value,
    };
    let host = rpc.browser_door()?;
    let owner = pending.owner.clone();
    let outcome = tokio::task::spawn_blocking(move || door::ask_handoff(&host, &owner, handoff))
        .await
        .map_err(|err| RpcError::Failed(format!("the browser's answer was lost: {err}")))?
        .map_err(RpcError::Failed)?;
    let outcome = match outcome {
        zeron_proto::browser::BrowserHandoffOutcome::Succeeded => "succeeded",
        zeron_proto::browser::BrowserHandoffOutcome::Cancelled => "cancelled",
    };
    RpcReply::value(&json!({
        "requestId": p.request_id,
        "outcome": outcome,
    }))
}

use super::{EngineRpc, parse_params};

impl EngineRpc {
    /// The chat this call acts for when it opens a tab. The app's own caller
    /// (pinned to the chat its token names), then the chat it carried.
    fn browser_owner(&self, chat_id: Option<&str>) -> Result<String, RpcError> {
        let calling = match zeron_rpc::caller() {
            zeron_rpc::Caller::Agent { .. } => super::bot_threads::calling_chat(),
            _ => super::bot_threads::calling_chat().or_else(|| chat_id.map(str::to_owned)),
        };
        calling.ok_or_else(|| {
            RpcError::Failed(
                "a browser call belongs to a chat: this call names none, and an agent's run says which chat it serves so an opened tab has an owner"
                    .to_owned(),
            )
        })
    }

    pub(crate) async fn browser_rpc(
        &self,
        method: &str,
        params: Value,
    ) -> Result<RpcReply, RpcError> {
        match method {
            methods::BROWSER => self.browser_call(params).await,
            methods::BROWSER_TABS => self.browser_tabs().await,
            other => Err(RpcError::UnknownMethod(other.to_owned())),
        }
    }

    /// The app's door, when its window is alive: a stale file left by a
    /// window that closed is removed rather than dialled, while another live
    /// host's door in the same data dir stays discoverable.
    fn browser_door(&self) -> Result<door::Door, RpcError> {
        let data_dir = self.repos.data_dir().to_path_buf();
        let candidates = door::read_all(&data_dir);
        if candidates.is_empty() {
            return Err(RpcError::Failed(
                "the browser's tabs are open in Crosspond's window, and it isn't running: open the app, or ask the person to"
                    .to_owned(),
            ));
        }
        let mut live = None;
        for host in candidates {
            if host.pid != 0 && !process_alive(host.pid) {
                // (A door left by a window that closed: remove only that door,
                // so another live app sharing the data dir stays found.)
                door::remove(&data_dir, &host);
                continue;
            }
            if live.is_none() {
                live = Some(host);
            }
        }
        live.ok_or_else(|| {
            RpcError::Failed(
                "Crosspond's window has closed: its browser tabs went with it".to_owned(),
            )
        })
    }

    /// Every bot browser tab the window holds, for the person's viewer (issue
    /// #535): the app's whole registry, with the task or thread each owner
    /// resolves to. It never opens a tab, and an agent never gets it (see
    /// `agent_gate`).
    async fn browser_tabs(&self) -> Result<RpcReply, RpcError> {
        let host = self.browser_door()?;
        let tabs = tokio::task::spawn_blocking(move || door::ask_all(&host))
            .await
            .map_err(|err| RpcError::Failed(format!("the browser's answer was lost: {err}")))?
            .map_err(RpcError::Failed)?;
        let rows: Vec<Value> = tabs
            .into_iter()
            // (The viewer lists the bots' tabs: a tab the person opened in
            // the Browser is already theirs, not a bot's work to watch.)
            .filter(|tab| tab.owner != zeron_browser::PERSON)
            .map(|tab| {
                let (title, chat) = self.desktop_owner_context(&tab.owner);
                let is_task = self.doc_host.tasks().is_some_and(|tasks| {
                    tasks.of_chat(&tab.owner).is_some()
                        || !tasks.of_parent(&tab.owner, false).is_empty()
                });
                json!({
                    "id": tab.id,
                    "web": tab.web,
                    "owner": tab.owner,
                    "title": title,
                    "chat": chat,
                    "isTask": is_task,
                    "url": tab.url,
                    "pageTitle": tab.page_title,
                    "loading": tab.loading,
                    "takenOver": tab.taken_over,
                    "visible": tab.visible,
                })
            })
            .collect();
        RpcReply::value(&rows)
    }

    /// `Browser {action, …}` → a reply, asked of the app's door.
    async fn browser_call(&self, params: Value) -> Result<RpcReply, RpcError> {
        let call: BrowserCall = parse_params(params.clone())?;
        let chat = params
            .get("chatId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let owner = self.browser_owner(chat.as_deref())?;
        if call.verb() == "goal" {
            return self.browser_goal(owner, call).await;
        }
        // `autofill` is the host/internal verb: an agent may request a login
        // (metadata only), but only the person approves the fill in the
        // trusted screen. A call naming a connection never fills directly.
        if call.verb() == "autofill" {
            return Err(RpcError::Failed(
                "The person approves a Vault fill in Crosspond's own screen: request `login`, then let them choose the account"
                    .into(),
            ));
        }
        // (The caller is attribution for `open`, not a boundary: the app's
        // registry resolves a named tab across the whole window.)
        let host = self.browser_door()?;
        let owner_for_call = owner.clone();
        let reply: Result<BrowserReply, String> =
            tokio::task::spawn_blocking(move || door::ask(&host, &owner_for_call, call))
                .await
                .map_err(|err| RpcError::Failed(format!("the browser's answer was lost: {err}")))?;
        match reply {
            Ok(mut reply) => {
                if let Some(request) = reply.login.as_mut() {
                    self.enrich_login(&owner, request)?;
                    // The trusted screen reads the account metadata from the
                    // person-only pending list; an agent's tool reply only
                    // says that a login request exists (metadata, never a
                    // Vault enumeration and never a value).
                    if matches!(zeron_rpc::caller(), zeron_rpc::Caller::Agent { .. }) {
                        request.accounts.clear();
                    }
                    RpcReply::value(&reply)
                } else {
                    RpcReply::value(&reply)
                }
            }
            Err(why) => Err(RpcError::Failed(why)),
        }
    }

    /// Add the Vault account metadata (labels/status only, never secrets) to
    /// a login request and remember it for the person's trusted-screen
    /// approval. The request is bound to the calling chat's owner from the
    /// transport; the person's screen later names it by id.
    fn enrich_login(
        &self,
        owner: &str,
        request: &mut BrowserLoginRequest,
    ) -> Result<(), RpcError> {
        let vault = self.local_vault()?;
        let connections = vault
            .list_connections()
            .map_err(|err| RpcError::Failed(format!("Local Vault unavailable: {err}")))?;
        let records = vault
            .list_secret_views()
            .map_err(|err| RpcError::Failed(format!("Local Vault unavailable: {err}")))?;
        let mut accounts = Vec::new();
        for connection in connections {
            if connection.kind == ConnectionKind::Plugin
                || connection.status != ConnectionStatus::Connected
                || connection.service != request.service
                || !origin_allowed(&connection, &request.origin)
            {
                continue;
            }
            let meta = connection
                .auth_ref
                .as_deref()
                .and_then(|id| records.iter().find(|view| view.id == id));
            let username = meta
                .and_then(|view| view.identifiers.get("username").cloned())
                .or_else(|| meta.and_then(|view| view.identifiers.get("login").cloned()));
            let email = meta
                .and_then(|view| view.identifiers.get("email").cloned())
                .or_else(|| {
                    connection
                        .account_label
                        .as_deref()
                        .filter(|label| label.contains('@'))
                        .map(str::to_owned)
                });
            accounts.push(LoginAccount {
                connection_id: connection.id.clone(),
                service: connection.service.clone(),
                account_label: connection.account_label.clone(),
                username,
                email,
                available: true,
            });
        }
        request.accounts = accounts;
        let pending = PendingLogin {
            owner: owner.to_owned(),
            request: request.clone(),
        };
        let now = now_ms();
        let mut map = pending_logins()
            .lock()
            .map_err(|_| RpcError::Failed("the Vault fill requests are unavailable".into()))?;
        map.retain(|_, p| p.request.expires_at > now);
        map.insert(request.request_id.clone(), pending);
        Ok(())
    }

    /// `Browser {action: "goal", goal, maxSteps?, tab?}`: the opt-in Decision
    /// Model fast loop over the existing browser door. Off by default; when a
    /// Decision Model is selected in Settings → Models its provider key comes
    /// from Settings → Providers, every click/scroll/wait still goes through
    /// the same bounded snapshot/ref path, and ambiguity escalates with the
    /// latest snapshot and trace.
    async fn browser_goal(
        &self,
        owner: String,
        call: BrowserCall,
    ) -> Result<RpcReply, RpcError> {
        let goal = call.goal_text().map(str::to_owned).ok_or_else(|| {
            RpcError::BadParams("`goal` needs a `goal` stating what to accomplish".into())
        })?;
        let Some(binding) = self.registry.browser_decision_model() else {
            return Err(RpcError::Failed(
                "the browser's Decision Model fast loop is Off: choose a Decision Model in Settings → Models, or use the browser's manual actions (snapshot, click, fill, scroll, wait)"
                    .into(),
            ));
        };
        let harness = self.registry.resolve(binding.harness).map_err(|error| {
            RpcError::Failed(format!(
                "the browser's Decision Model {} cannot run on this device: {error}",
                binding.harness.as_str()
            ))
        })?;
        if harness.decision_providers().is_empty() {
            return Err(RpcError::Failed(format!(
                "{} is not a Decision Model: pick a Decision Model in Settings → Models for the browser fast loop",
                binding.harness.as_str()
            )));
        }
        let model = binding
            .model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .unwrap_or(zeron_proto::decision::decision_default_model())
            .to_owned();
        let provider = zeron_proto::decision::decision_provider_for(&model).ok_or_else(|| {
            RpcError::Failed(format!(
                "`{model}` is not a configured Decision Model provider for the browser fast loop"
            ))
        })?;
        let Some(key) = self.agent_accounts.decision_api_key(provider.id) else {
            return Err(RpcError::Failed(format!(
                "the browser's Decision Model {} ({model}) has no API key on this device: add one in Settings → Providers under Decision Model → {}",
                provider.label, provider.label
            )));
        };
        let host = self.browser_door()?;
        let max_steps = call.step_cap();
        let initial_tab = call.tab.clone();
        let model_for_decide = model.clone();
        let key_for_decide = key.clone();
        let decider = move |input: String, questions: Value| {
            let harness = harness.clone();
            let key = key_for_decide.clone();
            let model = model_for_decide.clone();
            async move {
                crate::browser_loop::decide_with_retry(
                    || {
                        let harness = harness.clone();
                        let key = key.clone();
                        let model = model.clone();
                        let input = input.clone();
                        let questions = questions.clone();
                        async move {
                            harness
                                .decide_for(Some(key.as_str()), Some(model.as_str()), &input, questions)
                                .await
                        }
                    },
                    crate::browser_loop::DECISION_DEADLINE,
                    crate::browser_loop::DECISION_ATTEMPTS,
                )
                .await
            }
        };
        let browser = move |call: BrowserCall| {
            let host = host.clone();
            let owner = owner.clone();
            async move {
                match tokio::task::spawn_blocking(move || door::ask(&host, &owner, call)).await {
                    Ok(reply) => reply,
                    Err(err) => Err(format!("the browser's answer was lost: {err}")),
                }
            }
        };
        let outcome =
            crate::browser_loop::run(&goal, max_steps, initial_tab, decider, browser).await;
        let said = outcome.explanation.clone();
        let status = outcome.status;
        let reply = json!({
            "action": "goal",
            "status": status,
            "escalated": matches!(status, crate::browser_loop::LoopStatus::Escalated),
            "reason": outcome.reason,
            "explanation": outcome.explanation,
            "said": said,
            "trace": outcome.trace,
            "snapshot": outcome.snapshot,
            "tab": outcome.tab,
            "goal": goal,
            "maxSteps": max_steps,
        });
        RpcReply::value(&reply)
    }
}

/// Whether `pid` names a process still running (a door from a window that
/// closed answers nothing, and a bot should be told at once).
fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // (A pid above pid_t::MAX would wrap to a negative pid, and signal 0
        // on -1 probes every process the caller may signal.)
        if pid > libc::pid_t::MAX as u32 {
            return false;
        }
        // SAFETY: signal 0 asks about the process and does nothing to it.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_reads_the_wire_the_tool_sends() {
        let call: BrowserCall = parse_params(serde_json::json!({
            "action": "click",
            "tab": "tab-2",
            "ref": "e7",
        }))
        .unwrap();
        assert_eq!(call.verb(), "click");
        assert_eq!(call.tab.as_deref(), Some("tab-2"));
        assert_eq!(call.reference(), Some("e7"));
    }

    #[test]
    fn totp_matches_rfc_6238_test_vectors() {
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        assert_eq!(totp_now(secret, 59).unwrap(), "287082");
        assert_eq!(totp_now(secret, 1111111109).unwrap(), "081804");
        assert_eq!(totp_now("gezd gnbv gy3t qojq gezd gnbv gy3t qojq", 59).unwrap(), "287082");
        assert!(totp_now("not-base32!", 59).is_err());
        assert!(totp_now("", 59).is_err());
    }

    #[test]
    fn a_connection_is_allowed_only_for_its_exact_origin() {
        let connection = zeron_proto::vault::Connection {
            id: "c".into(),
            kind: zeron_proto::vault::ConnectionKind::Provider,
            service: "google".into(),
            allowed_endpoints: vec!["https://accounts.example/login".into()],
            auth_ref: None,
            scopes: Vec::new(),
            account_label: None,
            allowed_devices: Vec::new(),
            allowed_consumers: Vec::new(),
            status: zeron_proto::vault::ConnectionStatus::Connected,
            generation: 0,
            created_at: 0,
            updated_at: 0,
        };
        assert!(origin_allowed(&connection, "https://accounts.example"));
        assert!(!origin_allowed(&connection, "https://accounts.example.evil"));
        assert!(!origin_allowed(&connection, "http://accounts.example"));
        assert!(!origin_allowed(&connection, "https://sub.accounts.example"));
    }

    #[test]
    fn this_process_is_alive_and_a_freed_pid_is_not() {
        assert!(process_alive(std::process::id()));
        // (A pid near the top of the range is not one a test runs as; on a
        // system without /proc it simply answers "alive", which is the safe
        // reading.)
        #[cfg(target_os = "linux")]
        assert!(!process_alive(4_194_303));
        // A pid above pid_t::MAX must not wrap to a negative pid_t.
        #[cfg(unix)]
        assert!(!process_alive(u32::MAX));
    }
}
