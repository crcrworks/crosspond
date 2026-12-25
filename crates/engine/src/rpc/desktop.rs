//! GUI machines for agents (issue #412): the engine's half.
//!
//! The supervisor ([`zeron_desktop::Supervisor`]) owns the machines; this module
//! is what a caller — the `desktop` MCP tool, the app's live viewer — reaches
//! through RPC. Three things belong here rather than there, because they need
//! the engine's own knowledge:
//!
//! - **Ownership.** A machine belongs to a task (the durable container, ADR
//!   0022) or, when there is no task, to the thread using it. The owner is
//!   resolved here, from the chat the call came from, so an agent cannot reach
//!   another task's machine by naming it: a thread's owner is its own task.
//! - **Lifetime.** A machine whose task is closed, that nobody has used, that
//!   the engine is shutting down, or that was left behind by a previous engine
//!   is stopped here — the reaper runs at boot and on a timer.
//! - **The display.** The port is bound to loopback and has no authentication
//!   (smolvm's own documentation says so), so a viewer and a screenshot go
//!   through a short-lived ticket minted only for a caller Crosspond has already
//!   authenticated. The live viewer in the app is a WebSocket proxy in front of
//!   the port, and it redeems the ticket on the way in.

use serde::Deserialize;
use serde_json::{Value, json};
use zeron_desktop::supervisor::DesktopError;
use zeron_desktop::{
    Desktop, DesktopSettings, Isolation, MachineOptions, NamedMount, Profile, Supervisor,
};
use zeron_rpc::{RpcError, RpcReply, methods};

use super::{EngineRpc, parse_params};

/// How often the reaper looks at its machines.
pub const REAP_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DesktopOwnerParams {
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    why: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DesktopRuntimeParams {
    /// Download the pinned runtime when nothing is installed (a start does
    /// this by itself; a pane's "Get it" button asks explicitly).
    #[serde(default)]
    fetch: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DesktopSettingsParams {
    #[serde(default)]
    desktop: Option<DesktopSettings>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DesktopTakeoverParams {
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    on: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DesktopInputParams {
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    chat_id: Option<String>,
    /// `pointer`, `wheel`, `key`, `key_event` or `type`.
    kind: String,
    #[serde(default)]
    x: Option<u16>,
    #[serde(default)]
    y: Option<u16>,
    #[serde(default)]
    buttons: Option<u8>,
    #[serde(default)]
    wheel: Option<i32>,
    #[serde(default)]
    dy: Option<i32>,
    #[serde(default)]
    keysym: Option<u32>,
    #[serde(default)]
    down: Option<bool>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

/// The live stream a viewer's ticket opens: one `WatchDesktop` call, one
/// connection, until it ends.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WatchDesktopParams {
    ticket: String,
}

fn failed(err: DesktopError) -> RpcError {
    RpcError::Failed(err.to_string())
}

impl EngineRpc {
    /// The machine a call is about: the named owner, else the task (or thread)
    /// the calling chat belongs to. A thread that is part of a task uses the
    /// task's machine — that is what makes a login survive review.
    ///
    /// **Naming an owner does not grant it.** An agent runs as the chat its MCP
    /// server names (`Caller::Agent { chat }`), and that chat may only reach the
    /// machine it would have reached on its own: its own task, or itself. So the
    /// owner is resolved for the caller first and a name is checked against it,
    /// which is what makes "one machine per task" also mean "and not someone
    /// else's". The app and another of the person's devices are the person
    /// acting — they may name any owner, as they may for every other tool.
    ///
    /// Where the chat comes from is the engine's, never the request's: an
    /// in-process run is `agent_service`'s, and a `zeron mcp` over WS presents
    /// a **run token** the engine minted for one chat
    /// ([`zeron_rpc::ipc_auth::RunTokens`]); `x-zeron-chat` is only a record.
    /// An agent whose connection names no chat (the shared agent token) is
    /// refused outright rather than trusted with `chatId` from the arguments.
    pub(crate) fn desktop_owner(
        &self,
        named: Option<&str>,
        chat_id: Option<&str>,
    ) -> Result<(String, bool), RpcError> {
        let named = named.map(str::trim).filter(|owner| !owner.is_empty());
        // An agent's chat is the transport's, never the request's: the engine
        // mints the run's token for a chat, so `chatId` in a call is a claim and
        // not an authority. An agent whose token names no chat (a hand-started
        // `zeron mcp`, a WS token that only claimed one) has no own machine at
        // all, and naming an owner cannot give it one.
        let agent = matches!(zeron_rpc::caller(), zeron_rpc::Caller::Agent { .. });
        let chat = if agent {
            super::bot_threads::calling_chat()
        } else {
            match (chat_id, super::bot_threads::calling_chat()) {
                (_, Some(calling)) => Some(calling),
                (carried, None) => carried.map(str::to_owned),
            }
        };
        if agent && chat.is_none() {
            return Err(RpcError::Failed(
                "a GUI machine belongs to a task or a thread: this agent's run names no chat, so it has no machine of its own".to_owned(),
            ));
        }
        let own = chat.as_deref().and_then(|chat| self.owner_of_chat(chat));
        if let Some(owner) = named {
            if let Some(bot) = owner.strip_prefix("bot:") {
                let my_bot = own
                    .as_ref()
                    .and_then(|(mine, is_task)| self.bot_of_owner(mine, *is_task));
                if agent && my_bot.as_deref() != Some(bot) {
                    return Err(RpcError::Failed(format!(
                        "`{owner}` is not this chat's VM: a chat reaches only its own bot's persistent VM, never another's"
                    )));
                }
                return Ok((owner.to_owned(), false));
            }
            if let Some((mine, _)) = own.as_ref()
                && agent
                && mine != owner
            {
                return Err(RpcError::Failed(format!(
                    "`{owner}` is not this chat's GUI machine: a chat reaches its own task's machine (or its own), never another's"
                )));
            }
            let is_task = self
                .doc_host
                .tasks()
                .and_then(|tasks| tasks.get(owner))
                .is_some();
            return Ok((owner.to_owned(), is_task));
        }
        match own {
            Some((owner, is_task)) => Ok((owner, is_task)),
            None => Err(RpcError::Failed(
                "a GUI machine belongs to a task or a thread: name `owner`, or call from a chat"
                    .to_owned(),
            )),
        }
    }

    /// The bot whose VM a chat belongs to (issue #1098): a task's `bot_id`,
    /// a task conversation's bot, or the chat row's bot. `None` for a plain
    /// person chat with no bot.
    fn bot_of_chat(&self, chat: &str) -> Option<String> {
        if let Some(task) = self.doc_host.tasks().and_then(|tasks| tasks.of_chat(chat))
            && !task.bot_id.trim().is_empty()
        {
            return Some(task.bot_id);
        }
        if let Some(task) = self
            .doc_host
            .tasks()
            .and_then(|tasks| tasks.of_parent(chat, false).into_iter().next())
            && !task.bot_id.trim().is_empty()
        {
            return Some(task.bot_id);
        }
        self.workspace
            .chat(chat)
            .ok()
            .flatten()
            .and_then(|chat| chat.bot_id)
            .filter(|bot| !bot.trim().is_empty())
    }

    /// The bot an owner names/resolves to.
    fn bot_of_owner(&self, owner: &str, is_task: bool) -> Option<String> {
        if let Some(bot) = owner.strip_prefix("bot:") {
            return Some(bot.to_owned());
        }
        if is_task {
            self.doc_host
                .tasks()
                .and_then(|tasks| tasks.get(owner))
                .map(|task| task.bot_id)
                .filter(|bot| !bot.trim().is_empty())
        } else {
            self.bot_of_chat(owner)
        }
    }

    /// Resolve the target machine for a `Desktop` action (issue #1098):
    /// explicit `isolation`, or persistent per-bot by default in bot contexts
    /// when no legacy task/chat row exists for the base owner.
    async fn desktop_target(
        &self,
        desktop: &Supervisor,
        action: &str,
        named: Option<&str>,
        chat_id: Option<&str>,
        requested_isolation: Option<&str>,
    ) -> Result<(String, bool, Option<String>, Isolation), RpcError> {
        let (base, is_task) = self.desktop_owner(named, chat_id)?;
        if let Some(bot) = base.strip_prefix("bot:") {
            return Ok((base.clone(), false, Some(bot.to_owned()), Isolation::Bot));
        }
        let bot = self.bot_of_owner(&base, is_task);
        let explicit = requested_isolation
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let isolation = match explicit {
            Some("isolated") => Isolation::Isolated,
            Some("bot") => Isolation::Bot,
            Some(other) => {
                return Err(RpcError::Failed(format!(
                    "`{other}` is not a machine isolation (use `bot` for the persistent per-bot VM or `isolated` for a disposable task/chat VM)"
                )));
            }
            None => {
                if bot.is_some() {
                    let base_row = desktop.has_row(&base).await;
                    let bot_owner = format!("bot:{}", bot.as_deref().unwrap_or_default());
                    let bot_row = desktop.has_row(&bot_owner).await;
                    let prefer_bot = if base_row {
                        false
                    } else {
                        match action {
                            "start" | "ensure" | "exec" | "run" => true,
                            "status" | "stop" | "reset" => {
                                bot_row || action == "status" || action == "reset"
                            }
                            _ => bot_row,
                        }
                    };
                    if prefer_bot {
                        Isolation::Bot
                    } else {
                        Isolation::Isolated
                    }
                } else {
                    Isolation::Isolated
                }
            }
        };
        match isolation {
            Isolation::Bot => {
                let bot = bot.ok_or_else(|| {
                    RpcError::Failed(
                        "this chat has no bot owner for a persistent VM; use `isolation: \"isolated\"` for a disposable VM"
                            .to_owned(),
                    )
                })?;
                Ok((format!("bot:{bot}"), false, Some(bot), Isolation::Bot))
            }
            Isolation::Isolated => Ok((base, is_task, None, Isolation::Isolated)),
        }
    }

    /// Which machine a chat reaches on its own: its task's (a thread of one, or
    /// the task's own conversation), else itself.
    fn owner_of_chat(&self, chat: &str) -> Option<(String, bool)> {
        if let Some(task) = self.doc_host.tasks().and_then(|tasks| tasks.of_chat(chat)) {
            return Some((task.task_id, true));
        }
        // A task's conversation that holds no thread row yet still reaches its
        // task — the bot's own conversation starts the work.
        if let Some(task) = self
            .doc_host
            .tasks()
            .and_then(|tasks| tasks.of_parent(chat, false).into_iter().next())
        {
            return Some((task.task_id, true));
        }
        Some((chat.to_owned(), false))
    }

    /// What a person needs to tell a machine apart in a list of them (issue
    /// #518): the task's title (or the thread's), and a chat id that resolves
    /// back to this owner — one of the task's own thread chats, or the thread
    /// itself.
    ///
    /// A task's owner is `task-…`, which no viewer can open by itself, so a
    /// row hands the pane a chat `desktop_owner` finds the task again through.
    /// It is a **thread** chat, not `parent_chat_id`: nothing refuses a second
    /// task on one conversation, and `owner_of_chat` falls back to the newest
    /// task of a parent — an older task's row would open the newer task's
    /// machine. A thread chat is held by one task (`of_chat`), so the row
    /// points at exactly the machine it names.
    pub(crate) fn desktop_owner_context(&self, owner: &str) -> (String, String) {
        if let Some(task) = self.doc_host.tasks().and_then(|tasks| tasks.get(owner)) {
            let chat = task
                .threads
                .first()
                .map(|thread| thread.chat_id.clone())
                .unwrap_or(task.parent_chat_id);
            return (task.title, chat);
        }
        let title = self
            .workspace
            .chat(owner)
            .ok()
            .flatten()
            .and_then(|chat| chat.title)
            .unwrap_or_default();
        (title, owner.to_owned())
    }

    pub(crate) async fn desktop_rpc(
        &self,
        method: &str,
        params: Value,
    ) -> Result<RpcReply, RpcError> {
        let Some(desktop) = self.desktops() else {
            return Err(RpcError::Failed(
                "this engine has no GUI machines (a bare test assembly)".to_owned(),
            ));
        };
        match method {
            methods::DESKTOP_STATUS => {
                let p: DesktopOwnerParams = parse_params(params)?;
                let (owner, _) = self.desktop_owner(p.owner.as_deref(), p.chat_id.as_deref())?;
                // The viewer reads `taken` to say whether the agent's own input
                // is being refused right now, so it belongs in the one status
                // an agent and the pane both read.
                let taken = desktop.taken_over(&owner).await;
                // What a start would use for a runtime (issue #474), and the
                // one thing that makes a first start visible: while the pinned
                // release is being fetched, a row that would otherwise read
                // `none` says so instead, with the download's own numbers — so
                // the pane follows the fetch rather than waiting out a blank
                // screen.
                let runtime = desktop.runtime_status().await;
                let downloading = runtime
                    .as_ref()
                    .is_some_and(|runtime| runtime.state == "downloading");
                // The **row**, not only a live machine: a start that failed
                // (a fetch that could not reach the network, a runtime that
                // would not unpack) keeps its reason on the row, and the pane
                // reads it here — the alternative is telling the person "no
                // machine yet" after the engine just said why there is none.
                let machine = desktop.row(&owner).await;
                RpcReply::value(&match (machine, downloading) {
                    (Some(machine), _) => {
                        let mut summary = machine.summary();
                        summary["taken"] = json!(taken);
                        summary["runtime"] = json!(runtime);
                        Some(summary)
                    }
                    (None, true) => {
                        // (No row, no owner: a placeholder the engine is not
                        // standing behind — the pane says "fetching" and asks
                        // again `desktop.open` once it has answered.)
                        Some(json!({
                            "owner": owner,
                            "state": "provisioning",
                            "runtime": runtime,
                            "taken": taken,
                        }))
                    }
                    (None, false) => None,
                })
            }
            methods::DESKTOP_RUNTIME => {
                // `fetch` is a start's own answer to "there is none": a pane
                // reads the status, and an agent (or a person pressing a
                // button) may ask for the download now. Without it, nothing
                // here touches the network.
                let p: DesktopRuntimeParams = parse_params(params)?;
                let status = if p.fetch.unwrap_or(false) {
                    desktop.bootstrap_runtime().await
                } else {
                    desktop
                        .runtime_status()
                        .await
                        .unwrap_or_else(|| zeron_desktop::RuntimeStatus::new("absent"))
                };
                RpcReply::value(&status)
            }
            methods::DESKTOP_MACHINES => {
                // The machines as the supervisor keeps them, plus what a person
                // needs to tell whose they are (issue #518): the task's (or
                // thread's) title, and a chat id that resolves back to this
                // owner, so a viewer opened from the list follows the right
                // machine. Nothing here starts one.
                let mut machines: Vec<Value> = desktop
                    .list()
                    .await
                    .iter()
                    .map(|machine| {
                        let mut summary = machine.summary();
                        let (title, chat) = self.desktop_owner_context(&machine.owner);
                        summary["title"] = json!(title);
                        summary["chat"] = json!(chat);
                        summary
                    })
                    .collect();
                // Newest first: the one a person just started is the one they
                // are looking for, and the supervisor keeps them oldest first
                // for the cap's sake.
                machines.reverse();
                RpcReply::value(&machines)
            }
            methods::DESKTOP_STOP => {
                let p: DesktopOwnerParams = parse_params(params)?;
                let (owner, _) = self.desktop_owner(p.owner.as_deref(), p.chat_id.as_deref())?;
                let why = p.why.unwrap_or_else(|| "stopped on request".to_owned());
                desktop.stop(&owner, &why).await.map_err(failed)?;
                RpcReply::value(&json!({ "ok": true, "owner": owner }))
            }
            methods::DESKTOP_TICKET => {
                let p: DesktopOwnerParams = parse_params(params)?;
                let (owner, _) = self.desktop_owner(p.owner.as_deref(), p.chat_id.as_deref())?;
                let (ticket, _port) = desktop.ticket(&owner).await.map_err(failed)?;
                let machine = desktop.get(&owner).await.ok_or_else(|| {
                    RpcError::Failed(format!("there is no GUI machine for {owner}"))
                })?;
                // No URL: the display's port speaks RFB, not HTTP, so nothing
                // there could answer a WebSocket upgrade. The door is this
                // engine's `WatchDesktop` (or `DesktopFrames`), which pass the
                // ticket through [`Supervisor::redeem`] — once.
                RpcReply::value(&json!({
                    "ticket": ticket,
                    "owner": owner,
                    "width": machine.width,
                    "height": machine.height,
                    "expiresInSeconds": zeron_desktop::TICKET_TTL.as_secs(),
                    "spentOnUse": true,
                }))
            }
            methods::WATCH_DESKTOP => self.desktop_live(desktop, params).await,
            methods::DESKTOP_FRAMES => {
                // One still, and a fresh ticket with it: the viewer's fallback
                // when a stream cannot open (and what a plain screenshot of
                // the pane is). The PNG goes back as it is encoded, never
                // scaled: a viewer wants the machine's own pixels.
                let p: DesktopOwnerParams = parse_params(params)?;
                let (owner, _) = self.desktop_owner(p.owner.as_deref(), p.chat_id.as_deref())?;
                let (ticket, _) = desktop.ticket(&owner).await.map_err(failed)?;
                let (_, frame) = desktop
                    .screenshot_with_ticket(
                        &owner,
                        &ticket,
                        None,
                        Some(zeron_desktop::image::HARD_MAX_SIDE),
                    )
                    .await
                    .map_err(failed)?;
                let png = zeron_desktop::to_png(&frame).map_err(RpcError::Failed)?;
                RpcReply::value(&json!({
                    "owner": owner,
                    "ticket": ticket,
                    "width": frame.width,
                    "height": frame.height,
                    "png": base64::Engine::encode(
                        &base64::engine::general_purpose::STANDARD,
                        &png
                    ),
                    "expiresInSeconds": zeron_desktop::TICKET_TTL.as_secs(),
                }))
            }
            methods::DESKTOP_TAKEOVER => {
                let p: DesktopTakeoverParams = parse_params(params)?;
                let (owner, _) = self.desktop_owner(p.owner.as_deref(), p.chat_id.as_deref())?;
                // A takeover only means something over a machine that is
                // there: naming one that is not is refused by name, as every
                // other desktop call is.
                if desktop.get(&owner).await.is_none() {
                    return Err(RpcError::Failed(format!(
                        "there is no GUI machine for {owner}: there is nothing to operate"
                    )));
                }
                desktop.take_over(&owner, p.on).await;
                RpcReply::value(&json!({ "owner": owner, "taken": p.on }))
            }
            methods::DESKTOP_INPUT => self.desktop_input(desktop, params).await,
            methods::DESKTOP_SETTINGS => {
                let p: DesktopSettingsParams = parse_params(params)?;
                if let Some(settings) = p.desktop {
                    desktop.set_settings(settings).await.map_err(failed)?;
                }
                RpcReply::value(&desktop.settings().await)
            }
            methods::DESKTOP => self.desktop_call(desktop, params).await,
            other => Err(RpcError::UnknownMethod(other.to_owned())),
        }
    }

    /// `WatchDesktop {ticket}`: the display, live, from the ticket a viewer
    /// was given.
    ///
    /// The ticket is spent here, so one ticket is one connection (which is
    /// what makes a 2-minute ticket a door and not a password). Each item is
    /// one rectangle that changed — `{width, height, x, y, w, h, rgba}` with
    /// RGBA in base64 — which a viewer blits into the picture it already has:
    /// a whole frame would be 4 MB per frame at 1280×800, which is not a
    /// stream, it is a slideshow.
    ///
    /// The stream ends when its consumer goes (the viewer closed the tab, or
    /// the engine restarted the socket): the session is dropped with it and
    /// the display connection closes, whether or not the guest ever drew
    /// again. A machine that stops takes its frames' source with it.
    async fn desktop_live(
        &self,
        desktop: &Supervisor,
        params: Value,
    ) -> Result<RpcReply, RpcError> {
        let p: WatchDesktopParams = parse_params(params)?;
        // Who the ticket belongs to is the engine's own record, not the
        // caller's word: a viewer — and an agent — can only follow the ticket
        // it was handed, and the gate is the ticket itself.
        let owner = desktop.owner_of_ticket(&p.ticket).await.ok_or_else(|| {
            RpcError::Failed("that display ticket has expired: ask for the screen again".to_owned())
        })?;
        // The session is the stream: while the stream is polled the session
        // lives, and when the consumer goes (the viewer closed, the socket
        // dropped) the session drops with it, which is what closes the
        // display connection — not a frame failing to send, which a guest
        // that never draws would never cause.
        let session = desktop.live(&owner, &p.ticket).await.map_err(failed)?;
        let stream = futures::stream::unfold(session, move |mut session| async move {
            let frame = session.recv().await?;
            let value = json!({
                "width": frame.width,
                "height": frame.height,
                "x": frame.x,
                "y": frame.y,
                "w": frame.w,
                "h": frame.h,
                "rgba": base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    &frame.rgba
                ),
            });
            Some((value, session))
        });
        Ok(RpcReply::Stream(Box::pin(stream)))
    }

    /// `DesktopInput`: the person's own pointer and keys, from the viewer.
    ///
    /// It is not refused by a takeover — it *is* the takeover (the engine
    /// knows the person is operating because `DesktopTakeover` said so, and
    /// that is what refuses the agent). Coordinates are the machine's own
    /// pixels: the viewer maps its drawn box first, so nothing here has to
    /// guess a scale.
    async fn desktop_input(
        &self,
        desktop: &Supervisor,
        params: Value,
    ) -> Result<RpcReply, RpcError> {
        let p: DesktopInputParams = parse_params(params)?;
        let (owner, _) = self.desktop_owner(p.owner.as_deref(), p.chat_id.as_deref())?;
        let mut request = json!({ "action": p.kind });
        let mut put = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                request[key] = value;
            }
        };
        put("x", p.x.map(|x| json!(x)));
        put("y", p.y.map(|y| json!(y)));
        put("buttons", p.buttons.map(|b| json!(b)));
        put("wheel", p.wheel.map(|w| json!(w)));
        put("dy", p.dy.map(|d| json!(d)));
        put("keysym", p.keysym.map(|k| json!(k)));
        put("down", p.down.map(|d| json!(d)));
        put("key", p.key.map(|k| json!(k)));
        put("text", p.text.map(|t| json!(t)));
        desktop
            .person_input(&owner, &request)
            .await
            .map_err(failed)?;
        RpcReply::value(&json!({ "ok": true, "owner": owner }))
    }

    /// The operation half: everything an agent does to its machine.
    async fn desktop_call(
        &self,
        desktop: &Supervisor,
        params: Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Call {
            action: String,
            #[serde(default)]
            owner: Option<String>,
            #[serde(default)]
            chat_id: Option<String>,
            /// Start on request even when idle (the tool's `start`).
            #[serde(default)]
            is_task: Option<bool>,
            #[serde(default)]
            request: Option<Value>,
            #[serde(default)]
            crop: Option<(u16, u16, u16, u16)>,
            /// Crop to this element's own bounds (read here, from the tree).
            #[serde(default)]
            element: Option<String>,
            #[serde(default)]
            max_side: Option<u32>,
            /// An explicit folder to share with the machine, read-write.
            #[serde(default)]
            worktree: Option<String>,
            /// A named environment recipe for this start (built-in or from
            /// `desktop.json` `recipes`).
            #[serde(default)]
            recipe: Option<String>,
            /// Named mounts for this start (host-backed `ro`/`rw` or scratch).
            #[serde(default)]
            mounts: Option<Vec<NamedMount>>,
            /// `run`: a shell command inside the machine.
            #[serde(default)]
            command: Option<String>,
            /// `run`/`exec`: how long it may take, in seconds.
            #[serde(default)]
            timeout_secs: Option<u64>,
            /// `start`: `bot` (persistent per-bot) or `isolated` (the existing
            /// disposable task/chat VM).
            #[serde(default)]
            isolation: Option<String>,
            /// `start`: `headless` or `desktop`.
            #[serde(default)]
            profile: Option<String>,
            /// `exec`: working directory inside the guest.
            #[serde(default)]
            cwd: Option<String>,
            /// `exec`: stdin text to pipe into the command.
            #[serde(default)]
            stdin: Option<String>,
        }
        let call: Call = parse_params(params)?;
        let (owner, is_task, bot_id, isolation) = self
            .desktop_target(
                desktop,
                call.action.as_str(),
                call.owner.as_deref(),
                call.chat_id.as_deref(),
                call.isolation.as_deref(),
            )
            .await?;
        let requested_profile = match call
            .profile
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            None => None,
            Some("headless") => Some(Profile::Headless),
            Some("desktop") => Some(Profile::Desktop),
            Some(other) => {
                return Err(RpcError::Failed(format!(
                    "`{other}` is not a machine profile (use `headless` or `desktop`)"
                )));
            }
        };
        match call.action.as_str() {
            "start" | "ensure" => {
                if let Some(worktree) = call.worktree.as_deref() {
                    if !std::path::Path::new(worktree).is_dir() {
                        return Err(RpcError::Failed(format!(
                            "`worktree` names no folder on this device: {worktree}"
                        )));
                    }
                    desktop
                        .share_worktree(&owner, worktree)
                        .await
                        .map_err(failed)?;
                }
                let options = MachineOptions {
                    recipe: call.recipe.clone(),
                    mounts: call.mounts.clone().unwrap_or_default(),
                    isolation,
                    profile: requested_profile.unwrap_or(Profile::Desktop),
                    bot_id: bot_id.clone(),
                };
                let machine = desktop
                    .ensure_machine(&owner, call.is_task.unwrap_or(is_task), options)
                    .await
                    .map_err(failed)?;
                let helper = if machine.profile == Profile::Desktop {
                    desktop.probe_helper(&owner).await.ok()
                } else {
                    None
                };
                if let Some(version) = helper.as_deref()
                    && version != desktop.helper_version()
                {
                    // The helper and the engine are deployed as one: a guest
                    // running another build is stopped, not used.
                    desktop
                        .stop(
                            &owner,
                            "its operation helper is another build than this engine's",
                        )
                        .await
                        .map_err(failed)?;
                    return Err(RpcError::Failed(format!(
                        "the machine runs operation helper {version}, and this engine is {}. It was stopped; start it again.",
                        desktop.helper_version()
                    )));
                }
                let mut summary = machine.summary();
                summary["helperVersion"] = json!(helper);
                RpcReply::value(&summary)
            }
            "status" => {
                let machine = desktop.row(&owner).await;
                RpcReply::value(&machine.map(|m| m.summary()))
            }
            "list" => {
                let machines: Vec<Value> =
                    desktop.list().await.iter().map(Desktop::summary).collect();
                RpcReply::value(&machines)
            }
            "stop" => {
                desktop
                    .stop(&owner, "stopped by its agent")
                    .await
                    .map_err(failed)?;
                RpcReply::value(&json!({ "ok": true, "owner": owner }))
            }
            "reset" => {
                desktop.reset(&owner).await.map_err(failed)?;
                RpcReply::value(&json!({ "ok": true, "owner": owner, "reset": true }))
            }
            "exec" => {
                let command = call
                    .command
                    .as_deref()
                    .map(str::trim)
                    .filter(|command| !command.is_empty())
                    .ok_or_else(|| RpcError::Failed("`exec` needs `command`".to_owned()))?;
                let timeout =
                    std::time::Duration::from_secs(call.timeout_secs.unwrap_or(60).clamp(1, 600));
                if let Some(worktree) = call.worktree.as_deref() {
                    if !std::path::Path::new(worktree).is_dir() {
                        return Err(RpcError::Failed(format!(
                            "`worktree` names no folder on this device: {worktree}"
                        )));
                    }
                    desktop
                        .share_worktree(&owner, worktree)
                        .await
                        .map_err(failed)?;
                }
                if desktop.get(&owner).await.is_none() {
                    desktop
                        .ensure_machine(
                            &owner,
                            call.is_task.unwrap_or(is_task),
                            MachineOptions {
                                recipe: call.recipe.clone(),
                                mounts: call.mounts.clone().unwrap_or_default(),
                                isolation,
                                profile: requested_profile.unwrap_or(Profile::Headless),
                                bot_id: bot_id.clone(),
                            },
                        )
                        .await
                        .map_err(failed)?;
                }
                let quote = |text: &str| format!("'{}'", text.replace('\'', "'\\''"));
                let mut shell = command.to_owned();
                if let Some(cwd) = call.cwd.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
                    shell = format!("cd {} && {}", quote(cwd), shell);
                }
                if let Some(stdin) = call.stdin.as_deref() {
                    shell = format!("printf '%s' {} | {{ {}; }}", quote(stdin), shell);
                }
                let output = desktop
                    .exec(&owner, &shell, timeout)
                    .await
                    .map_err(failed)?;
                RpcReply::value(&json!({
                    "owner": owner,
                    "stdout": output.stdout,
                    "stderr": output.stderr,
                    "exitCode": output.exit_code,
                }))
            }
            "screenshot" => {
                let mut crop = call.crop;
                if let Some(element) = call.element.as_deref() {
                    // An element's bounds, from the a11y tree: the crop is the
                    // thing asked about, not a hand-guessed box.
                    let found = desktop
                        .helper(&owner, &json!({ "action": "find", "id": element }))
                        .await
                        .ok()
                        .and_then(|node| node.get("match").cloned());
                    if let Some(bounds) = found
                        .as_ref()
                        .and_then(|node| node.get("bounds"))
                        .and_then(|bounds| bounds.as_array())
                    {
                        let number =
                            |at: usize| bounds.get(at).and_then(Value::as_i64).unwrap_or(0);
                        crop = Some((
                            number(0).max(0) as u16,
                            number(1).max(0) as u16,
                            number(2).max(0) as u16,
                            number(3).max(0) as u16,
                        ));
                    }
                }
                // A ticket like a viewer's: the RFB port underneath has no
                // authentication, so the display is only ever read through
                // this gate (and the returned ticket opens the same machine
                // in the app's live pane).
                let (ticket, _) = desktop.ticket(&owner).await.map_err(failed)?;
                let (_, frame) = desktop
                    .screenshot_with_ticket(&owner, &ticket, crop, call.max_side)
                    .await
                    .map_err(failed)?;
                let png = zeron_desktop::to_png(&frame).map_err(RpcError::Failed)?;
                RpcReply::value(&json!({
                    "owner": owner,
                    "ticket": ticket,
                    "width": frame.width,
                    "height": frame.height,
                    "png": base64::Engine::encode(
                        &base64::engine::general_purpose::STANDARD,
                        &png
                    ),
                }))
            }
            "ticket" => {
                // The same answer `DesktopTicket` gives, and for the same
                // reason: no `url`. The display's port speaks RFB, not HTTP,
                // so a WebSocket URL there would point at a door nobody
                // serves; the ticket is opened by `WatchDesktop` (or
                // `DesktopFrames`) instead, and spent by that first use.
                let (ticket, _port) = desktop.ticket(&owner).await.map_err(failed)?;
                let machine = desktop.get(&owner).await.ok_or_else(|| {
                    RpcError::Failed(format!("there is no GUI machine for {owner}"))
                })?;
                RpcReply::value(&json!({
                    "ticket": ticket,
                    "owner": owner,
                    "width": machine.width,
                    "height": machine.height,
                    "expiresInSeconds": zeron_desktop::TICKET_TTL.as_secs(),
                    "spentOnUse": true,
                }))
            }
            // Keys, typed text and coordinate clicks are the display's own
            // input devices: they reach what the a11y tree cannot, and they
            // are the third choice, never the first.
            "key" | "type" | "click" => {
                let request = call
                    .request
                    .unwrap_or_else(|| json!({ "action": call.action }));
                desktop.input(&owner, &request).await.map_err(failed)?;
                // Read the tree afterwards when the helper can, so a caller
                // sees what its keystroke did rather than assuming.
                let after = desktop
                    .helper(&owner, &json!({ "action": "tree", "depth": 2, "max": 40 }))
                    .await
                    .ok();
                RpcReply::value(&json!({
                    "owner": owner,
                    "done": { "action": request["action"] },
                    "tree": after.and_then(|tree| tree.get("nodes").cloned()),
                }))
            }
            // A shell inside the machine: the second step of the operating
            // order — start a browser, read a log, open a URL — for what no
            // element exposes.
            "run" => {
                let command = call
                    .command
                    .as_deref()
                    .map(str::trim)
                    .filter(|command| !command.is_empty())
                    .ok_or_else(|| RpcError::Failed("`run` needs `command`".to_owned()))?;
                let timeout =
                    std::time::Duration::from_secs(call.timeout_secs.unwrap_or(60).clamp(1, 600));
                let output = desktop
                    .run(&owner, command, timeout)
                    .await
                    .map_err(failed)?;
                RpcReply::value(&json!({ "owner": owner, "output": output }))
            }
            // Everything else is the helper's: the a11y tree and one element.
            _ => {
                let machine = desktop.get(&owner).await;
                if machine.is_none() {
                    return Err(RpcError::Failed(format!(
                        "there is no GUI machine for {owner}: start one first"
                    )));
                }
                let request = call
                    .request
                    .unwrap_or_else(|| json!({ "action": call.action }));
                let reply = desktop.helper(&owner, &request).await.map_err(failed)?;
                if let Some(message) = reply.get("error").and_then(Value::as_str) {
                    return Err(RpcError::Failed(message.to_owned()));
                }
                RpcReply::value(&json!({ "owner": owner, "result": reply }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeron_desktop::supervisor::State;

    #[test]
    fn a_desktop_is_summarized_with_its_loopback_viewer() {
        let machine = Desktop {
            owner: "task-a".into(),
            is_task: true,
            machine: "crosspond-task-a".into(),
            state: State::Ready,
            reason: None,
            vnc_port: 5901,
            width: 1280,
            height: 800,
            helper_version: Some("0.3.21".into()),
            started_at: chrono::Utc::now(),
            last_used: None,
            worktree: None,
            recipe: None,
            mounts: Vec::new(),
            snapshot: None,
            snapshot_hit: false,
            isolation: zeron_desktop::Isolation::Isolated,
            profile: zeron_desktop::Profile::Desktop,
            bot_id: None,
        };
        let summary = machine.summary();
        assert_eq!(summary["state"], "ready");
        assert_eq!(summary["viewer"], "127.0.0.1:5901");
        assert_eq!(summary["size"], json!([1280, 800]));
        assert_eq!(State::Provisioning.as_str(), "provisioning");
    }
}
