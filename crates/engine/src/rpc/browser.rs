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

use serde_json::{Value, json};
use zeron_browser::door;
use zeron_proto::browser::{BrowserCall, BrowserReply};
use zeron_rpc::{RpcError, RpcReply, methods};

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

    /// The app's door, as it last wrote it, when its window is alive: a stale
    /// file left by a window that closed is forgotten rather than dialled.
    fn browser_door(&self) -> Result<door::Door, RpcError> {
        let data_dir = self.repos.data_dir().to_path_buf();
        let Some(host) = door::read(&data_dir) else {
            return Err(RpcError::Failed(
                "the browser's tabs are open in Crosspond's window, and it isn't running: open the app, or ask the person to"
                    .to_owned(),
            ));
        };
        if host.pid != 0 && !process_alive(host.pid) {
            // (A door left by a window that closed: the next launch writes
            // its own, so this only saves a caller a dial that cannot answer.)
            door::forget(&data_dir);
            return Err(RpcError::Failed(
                "Crosspond's window has closed: its browser tabs went with it".to_owned(),
            ));
        }
        Ok(host)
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
        // (A name in the call grants nothing: the tab is looked up in the
        // caller's own list by the app, and another chat's is no tab.)
        let host = self.browser_door()?;
        let reply: Result<BrowserReply, String> =
            tokio::task::spawn_blocking(move || door::ask(&host, &owner, call))
                .await
                .map_err(|err| RpcError::Failed(format!("the browser's answer was lost: {err}")))?;
        match reply {
            Ok(reply) => RpcReply::value(&reply),
            Err(why) => Err(RpcError::Failed(why)),
        }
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
    fn this_process_is_alive_and_a_freed_pid_is_not() {
        assert!(process_alive(std::process::id()));
        // (A pid near the top of the range is not one a test runs as; on a
        // system without /proc it simply answers "alive", which is the safe
        // reading.)
        #[cfg(target_os = "linux")]
        assert!(!process_alive(4_194_303));
    }
}
