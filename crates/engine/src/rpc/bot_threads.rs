//! A bot's child threads on the IPC: `SpawnBotThread` and `ListBotThreads`.
//!
//! A bot starts a thread **as itself**, from its own conversation. The agent
//! token reaches both methods (they are in [`zeron_rpc::agent_allowed`],
//! because `create_thread` has to be callable from the run that is the bot),
//! and what makes that safe is the engine's gate here: for an agent caller the
//! `botId` is overwritten with the bot whose conversation is calling, so an
//! agent can never start a thread as another bot, and the child's binding is
//! that bot's — never one a caller picked.
//!
//! "The bot whose conversation is calling" is the engine's own reading, the
//! same one a run's identity uses ([`crate::sessions`]'s
//! `bot_of_conversation`): the chat must be one the bot runs as itself in — a
//! user-facing chat of it — not merely carry the bot's id, and nothing here
//! needs
//! `Bot::conversation_chat_id`. A child thread carries the bot's id too (that
//! is how it gets the bot's identity and memory), and a child starting a
//! grandchild would be a different model from the one this feature is — so a
//! child chat, a side chat and an archived bot's chat are all refused by name,
//! in both methods.
//!
//! That division is ADR 0006 §4's: the *engine* writes the row, sends the brief
//! and closes the loop with a `[result for …]` turn (the model only asks), and
//! what it accepts is the engine's shape (a bot, a brief, a title), not a chat
//! config: nothing here lets a caller pick a wider access than the bot's.
//!
//! Two limits are enforced by name rather than silently trimmed: how many
//! threads one bot turn started, and how many of one bot's threads run at once.
//! Both are small on purpose (writing is single-threaded where it matters); a
//! bot that wants more is told why not, and the person can raise nothing here
//! because more of the same does not help.

use chrono::Utc;
use zeron_proto::bot_thread::{BotThread, BotThreadStatus, derived_title};
use zeron_proto::spawn::{
    SPAWN_ACCEPT_DEADLINE, SPAWN_ACCEPT_TIMEOUT, SPAWN_PROBE_TIMEOUT, SpawnBundle, SpawnIntent,
    SpawnReceipt, SpawnSpace,
};
use zeron_proto::{Bot, Space};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;

/// How recently a device must have been seen to be placed on (issue #90): the
/// same 70 s window `list_devices` reports as `online`, so a spawn is refused
/// by the fact the bot was shown rather than by a second definition of "here".
const PLACEMENT_ONLINE: chrono::Duration = chrono::Duration::seconds(70);

impl EngineRpc {
    /// The thread limits `bot` is held to (issue #406): its own overrides, then
    /// this device's settings, then the built-in defaults — resolved once, so
    /// every admission check and every refusal reads the same numbers.
    pub(super) fn resolved_thread_limits(&self, bot: &Bot) -> zeron_proto::ResolvedThreadLimits {
        zeron_proto::ResolvedThreadLimits::resolve(
            &bot.thread_limits,
            &self.repos.thread_limit_settings(),
        )
    }

    /// `SpawnBotThread {botId, brief, title?, project?, model?, device?}` → the
    /// thread row.
    ///
    /// Writes the row (durable), makes the child chat on the bot's device (or
    /// on `device`) with the bot's conversation as its parent and the bot's
    /// binding as its config, and answers. The first message is the supervisor's
    /// ([`crate::bot_threads::Supervisor`]): a crash between the two leaves a
    /// row whose brief is sent by the next boot, exactly once.
    ///
    /// `device` places the thread on another of the account's computers
    /// (issue #90, ADR 0030): the child chat's host is that device, so its
    /// engine runs the brief and its worktree is made there, while the row,
    /// the supervision and the result turn stay here in the bot's engine. It
    /// is a birth-time choice only (a running thread is never moved), and a
    /// device that is unknown, Cloud, a phone or offline is refused by name
    /// before anything is written. Omitted, the thread runs where the bot's
    /// conversation does — today's behavior.
    ///
    /// `project` names one of the bot's linked projects: the child then *is* a
    /// chat of that project (its `spaceId`, its checkout), so the worktree,
    /// branch and diff machinery apply unchanged, and the row records the
    /// workspace. With no project the child inherits the parent's folder — the
    /// bot's home — and the row records none. A project the bot is not linked
    /// to is refused by name (widening where a bot may work is the person's
    /// call, `LinkBotProject`). The project has to be reachable from the
    /// placement: a named project on another device is refused, and so is an
    /// inherited one, since a thread's checkout is on the machine it runs on.
    pub(super) async fn spawn_bot_thread(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
            brief: String,
            #[serde(default)]
            title: Option<String>,
            #[serde(default)]
            project: Option<String>,
            /// An existing worktree of that project this thread should work in
            /// instead of cutting a fresh `zeron/<name>` one (issue #357): the
            /// absolute path a previous thread's run ended up in. Validated
            /// against the repository's own worktree list, never taken on the
            /// caller's word.
            #[serde(default)]
            worktree: Option<String>,
            // Where it runs (issue #90, ADR 0030): the account's device to place
            // the thread on, by id, a unique id prefix, or its name. Absent is
            // the default and today's behavior — the parent conversation's
            // device, so nothing changes for a spawn that names no device.
            #[serde(default)]
            device: Option<String>,
            // The identity this thread runs as (ADR 0046, issue #239): one of
            // the bot's subbots — its own, a shared one, or the implicit
            // `worker` — by id, a unique id prefix, or its name. Absent is the
            // worker, which is exactly what every thread ran as before subbots
            // existed, so an unconfigured bot spawns as it always did.
            #[serde(default)]
            subbot: Option<String>,
            // The per-thread model choice #33 added is gone (issue #243): a
            // thread runs the subbot it was started as, and the subbot's model
            // configuration decides. A caller that still names one is refused
            // by name rather than quietly given a model it did not ask for.
            #[serde(default)]
            model: Option<String>,
            #[serde(default, alias = "chatId")]
            parent_chat_id: Option<String>,
        }
        let mut p: Params = super::parse_params(params)?;
        if p.model
            .as_deref()
            .is_some_and(|model| !model.trim().is_empty())
        {
            return Err(RpcError::BadParams(
                "a spawn no longer names a model: a thread runs the subbot it is started as, \
                 so set that subbot's model (ConfigureSubbot) and name the subbot"
                    .into(),
            ));
        }
        // An agent starts a thread as the bot whose conversation it is running
        // in, never as another bot (the token names the chat; this is the
        // engine's own reading of it, not something the caller asserts). The
        // app names the bot itself, as it does for every other bot call.
        if let Some(calling) = calling_chat() {
            let bot = self.bot_conversation(&calling)?;
            p.bot_id = Some(bot);
            p.parent_chat_id = Some(calling);
        }
        let (bot, parent) = self.thread_owner(p.bot_id, p.parent_chat_id)?;
        let thread = self
            .start_thread(
                &bot, &parent, p.brief, p.title, p.project, p.device, p.subbot, p.worktree,
                None, false,
            )
            .await?;
        RpcReply::value(&thread)
    }

    /// One call to a paired engine over the pinned direct link (ADR 0084
    /// §1). A spawn never uses the account relay: the target is a peer this
    /// device holds a bearer for, or it is not a placement.
    async fn call_peer(
        &self,
        device: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, RpcError> {
        let Some(links) = self.peer_links() else {
            return Err(not_paired(device));
        };
        let client = links.client(device).await?;
        client.call(method, params).await
    }

    /// The device a thread runs on (issue #90, ADR 0030): the one the spawn
    /// named, checked, or the parent conversation's own when it named none.
    ///
    /// Placement is a birth-time decision — a running thread is never moved,
    /// so this is the only place "which machine" is decided. A named device
    /// must be one this workspace knows, a computer that runs an engine, and
    /// online:
    ///
    /// - **Cloud is not a placement** (deferred by design): its sandbox and
    ///   credentials are a separate investigation, so naming one is refused
    ///   rather than half-supported.
    /// - **A phone never hosts.** Phones are devices of the account and sync
    ///   and steer from anywhere; they run no engine, so no thread can run
    ///   there.
    /// - **An offline device refuses the spawn now**, rather than queueing a
    ///   thread that may start someday: the bot learns the failure while it can
    ///   still choose another device or another plan. `last_seen_at` is the
    ///   same reading `list_devices` shows as `online` (a heartbeat within 70 s),
    ///   so the bot is refused by the fact it was shown.
    async fn placement_device(
        &self,
        named: Option<&str>,
        parent: &zeron_proto::Chat,
    ) -> Result<String, RpcError> {
        let Some(named) = named.map(str::trim).filter(|named| !named.is_empty()) else {
            return Ok(parent.device_id.clone());
        };
        let devices = self.workspace.devices_with_presence().map_err(failed)?;
        // Same three spellings a project takes: exact id, a unique id prefix,
        // then the device's name (what the person calls it, and what
        // `list_devices` shows a bot).
        let candidates = [
            devices
                .iter()
                .filter(|device| device.id == named)
                .collect::<Vec<_>>(),
            devices
                .iter()
                .filter(|device| device.id.starts_with(named))
                .collect::<Vec<_>>(),
            devices
                .iter()
                .filter(|device| device.name == named)
                .collect::<Vec<_>>(),
        ];
        let device = candidates
            .iter()
            .find_map(|matches| match matches.as_slice() {
                [] => None,
                [one] => Some(Ok((*one).clone())),
                several => Some(Err(RpcError::BadParams(format!(
                    "{named} fits {} devices: {} — name one by its full id",
                    several.len(),
                    several
                        .iter()
                        .map(|device| device.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )))),
            })
            .transpose()?;
        let Some(device) = device else {
            return Err(RpcError::Failed(format!(
                "no device {named} in this workspace: name one of the account's computers (list_devices), or omit `device` to run the thread here"
            )));
        };
        if zeron_proto::is_cloud_device(&device.id, &device.platform) {
            return Err(RpcError::Failed(format!(
                "{} is a Cloud machine: a thread is placed on one of your own computers, not on Cloud",
                device.name
            )));
        }
        if matches!(device.platform.as_str(), "ios" | "android" | "ipados") {
            return Err(RpcError::Failed(format!(
                "{} is a phone: phones steer threads but run no engine, so no thread can run there",
                device.name
            )));
        }
        // This engine is always here; another device is online when it has
        // been seen inside the window `list_devices` calls online.
        if device.id != self.doc_host.device_id()
            && !device
                .last_seen_at
                .is_some_and(|seen| Utc::now().signed_duration_since(seen) <= PLACEMENT_ONLINE)
        {
            return Err(RpcError::Failed(format!(
                "{} is offline (last seen {}): a thread placed there would not start — pick a device that is online, or omit `device` to run it here",
                device.name,
                device
                    .last_seen_at
                    .map(|seen| seen.to_rfc3339())
                    .unwrap_or_else(|| "never".to_string())
            )));
        }
        if device.id == self.doc_host.device_id() {
            return Ok(device.id);
        }
        // A remote placement is a mesh spawn (ADR 0084 §3.2): the target must
        // run an engine that accepts one, be paired in this direction, and
        // answer `/healthz` now. Every failure is a refusal by name, before an
        // intent or a row exists, so the bot can choose another device.
        if !device.supports(zeron_proto::capabilities::ENGINE_HOST) {
            return Err(RpcError::Failed(format!(
                "{} is not an engine host: a thread can only be placed on one of your computers that runs Crosspond",
                device.name
            )));
        }
        if !device.supports(zeron_proto::capabilities::MESH_SPAWN_V1) {
            return Err(RpcError::Failed(format!(
                "{} runs an older Crosspond that does not accept a remote spawn: update it there, or run the thread here",
                device.name
            )));
        }
        let Some(links) = self.peer_links() else {
            return Err(not_paired(&device.name));
        };
        let Some(pairing) = links.pairing(&device.id) else {
            return Err(not_paired(&device.name));
        };
        let Ok(paired) = zeron_sync::direct::Pairing::parse(&pairing) else {
            return Err(RpcError::Failed(format!(
                "{}'s pairing is unreadable: pair with it again",
                device.name
            )));
        };
        if !crate::direct_hosts::probe_pinned_within(&paired, SPAWN_PROBE_TIMEOUT).await {
            return Err(RpcError::Failed(format!(
                "{} is offline (it did not answer within {} ms): a thread placed there would not start — pick a device that is online, or omit `device` to run it here",
                device.name,
                SPAWN_PROBE_TIMEOUT.as_millis()
            )));
        }
        Ok(device.id)
    }

    /// The bot a thread belongs to and the conversation it reports to, resolved
    /// and checked: the bot exists and is not archived, and the parent chat is
    /// *its own conversation* (not a thread of it) on this device.
    ///
    /// Both doors into a thread — `SpawnBotThread` and `StartTask` — start with
    /// this, so the two have one gate rather than two spellings of it.
    pub(super) fn thread_owner(
        &self,
        bot_id: Option<String>,
        parent_chat_id: Option<String>,
    ) -> Result<(Bot, zeron_proto::Chat), RpcError> {
        let bot_id = bot_id.ok_or_else(|| RpcError::BadParams("a thread needs a botId".into()))?;
        let bot = self
            .workspace
            .bot(&bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
        if bot.is_archived() {
            return Err(RpcError::Failed(format!(
                "bot {} is archived: it starts no threads",
                bot.id
            )));
        }
        // The chat the result goes to and whose folder the thread inherits: the
        // one the caller named, else an existing user-facing chat of the bot.
        // Starting a thread never opens a chat (issue #699).
        let parent_chat_id = match parent_chat_id {
            Some(chat_id) => chat_id,
            None => match crate::bots::addressed_chat(&self.workspace, &bot) {
                Ok(Some(chat_id)) => chat_id,
                Ok(None) => {
                    return Err(RpcError::Failed(format!(
                        "bot {} has no chat to report to: open one with NewBotChat first",
                        bot.id
                    )));
                }
                Err(error) => {
                    return Err(RpcError::Failed(format!(
                        "bot {} has no chat to report to: {error}",
                        bot.id
                    )));
                }
            },
        };
        let parent = self
            .workspace
            .chat(&parent_chat_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such chat: {parent_chat_id}")))?;
        // A room carries its bots in `participants` (issue #917): a participant
        // bot starts work from the room itself, and the result wakes it there.
        let room_participant =
            parent.is_explicit_room() && parent.is_active_participant(&bot.id);
        if parent.bot_id.as_deref() != Some(bot.id.as_str()) && !room_participant {
            return Err(RpcError::Failed(format!(
                "chat {parent_chat_id} is not {}'s conversation",
                bot.id
            )));
        }
        if parent.device_id != self.doc_host.device_id() {
            return Err(RpcError::Failed(format!(
                "bot {} runs on {} — start its threads there",
                bot.id, parent.device_id
            )));
        }
        Ok((bot, parent))
    }

    /// Start one thread of `bot`, parented by its conversation: the limit (the
    /// bot's open threads, issue #453), where it works, the child chat, and the
    /// durable row the supervisor sends.
    ///
    /// `StartTask` starts its thread through this too, so a task's thread is an
    /// ordinary thread — the same limits, the same send, the same model — and
    /// the task adds only the container around it.
    ///
    /// What it runs is the subbot's model configuration (ADR 0046): the subbot
    /// named here, or the bot's `worker`, which inherits the bot's binding. A
    /// spawn no longer names a registry entry (issue #243).
    pub(super) async fn start_thread(
        &self,
        bot: &Bot,
        parent: &zeron_proto::Chat,
        brief: String,
        title: Option<String>,
        project: Option<String>,
        // Where it runs (issue #90): the device the spawn named, else the
        // parent's own. `StartTask` names none — a task's thread is local
        // unless its spawn says otherwise.
        device: Option<String>,
        // The identity it runs as (ADR 0046): a subbot the bot may use, or the
        // implicit `worker` when nothing is named.
        subbot: Option<String>,
        // The worktree to work in, when one already exists (issue #357): the
        // absolute path of a checkout of the project the thread names, verified
        // against that repository's own worktree list below. `None` cuts a fresh
        // `zeron/<name>` worktree, which is what every thread did before.
        worktree: Option<String>,
        // The mention row this thread answers (ADR 0085), when a person named
        // a subbot with `@bot:subbot`. Such a thread owes its words back to
        // the conversation that named it through the mention supervisor, not
        // as a `[result for …]` turn; every other spawn passes `None`.
        mention_id: Option<String>,
        // Hold the row from the supervisor until the caller releases it:
        // `start_task` appends the run's entry stage brief after creating the
        // run, and the first message must carry it (issue #823).
        defer_send: bool,
    ) -> Result<BotThread, RpcError> {
        if brief.trim().is_empty() {
            return Err(RpcError::BadParams("a thread needs a brief".into()));
        }
        let Some(threads) = self.doc_host.bot_threads() else {
            return Err(RpcError::Failed(
                "the bot thread store is not wired here".into(),
            ));
        };
        let parent_chat_id = parent.id.clone();
        let bot = bot.clone();
        // The cohort: this turn of the bot's conversation.
        let parent_turn_id =
            crate::delegation::current_turn(&self.doc_host, Some(&self.sessions), &parent_chat_id);
        // The same admission an automation's spawn passes (issue #406): the
        // limits resolved for this bot — its own, then this device's, then the
        // built-in defaults — and a refusal that interpolates the number
        // actually enforced, not the constant.
        let limits = self.resolved_thread_limits(&bot);
        let pending_intents = self
            .doc_host
            .spawn_intents()
            .map(|intents| intents.pending_of_bot(&bot.id))
            .unwrap_or(0);
        crate::bot_thread_spawn::admit_thread(&threads, &bot, &limits, pending_intents)
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        let title = title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(|title| title.chars().take(120).collect::<String>())
            .unwrap_or_else(|| derived_title(&brief));
        // Which machine it runs on, decided once, at birth (ADR 0030): the
        // device the spawn named, or the parent's. Everything below — the
        // project it may use, the child chat's host, the row — reads this, so
        // there is one answer rather than two spellings of it.
        let placement = self.placement_device(device.as_deref(), parent).await?;
        // Who runs it (ADR 0046, issue #639): the named subbot the spawn
        // asked for, or the bot itself when none is named (including the
        // legacy `worker` alias). Refused by name when the subbot is unknown,
        // another bot's, retired, or names a model configuration with no model
        // in it. A subbot's home is one folder on one device: a thread may run
        // as it on that device, and on a mesh target when the home is on this
        // engine — the home is then bundled like the bot's (ADR 0084 §5). A
        // home on a third device still refuses by name.
        let subbot = self.resolve_subbot(&bot, subbot.as_deref())?;
        let distinctive = subbot.is_some();
        if let Some(subbot) = subbot.as_ref()
            && let Some(reason) = subbot_placement_refusal(
                subbot,
                &placement,
                self.doc_host.device_id(),
            )
        {
            return Err(RpcError::Failed(reason));
        }
        // Where it works: the project the bot named (one of its links), else the
        // conversation's own. A thread with no project inherits its parent's
        // folder **and** its parent's project (ADR 0012), so a bot conversation
        // that lives in a project does not hand its children a projectless chat
        // pointed at a checkout — that would cost them their own worktree and
        // record the wrong workspace. Naming a project the bot is not linked to
        // is refused by name: its reach is the person's call, and its row is
        // where the decision lives.
        let project = match project.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(named) => Some(self.project_for_spawn(&bot, named, &placement)?),
            None => None,
        };
        // What the parent works in, when the bot named nothing: inherited, not
        // granted — the parent already works there, so no link is needed.
        let inherited = match project.is_none() {
            true => match parent.space_id.as_deref() {
                Some(space_id) => self.workspace.space(space_id).map_err(failed)?,
                None => None,
            },
            false => None,
        };
        // An inherited project is a placement decision too (ADR 0030): a
        // thread's checkout is on the machine it runs on, so a parent working in
        // a project on another device cannot hand it on. Refused by name, like a
        // named one — quietly dropping it would start the work in a home the bot
        // never chose, and the caller would not know which.
        if let Some(space) = &inherited
            && space.device_id != placement
        {
            return Err(RpcError::Failed(format!(
                "{} is a project on {} — a thread placed on {placement} cannot inherit it: \
                 name a project on {placement}, or leave `device` out so the thread runs where \
                 its parent does",
                space.display_name(),
                space.device_id
            )));
        }
        let child_space_id = match &project {
            Some(space) => Some(space.id.clone()),
            None => parent.space_id.clone(),
        };
        // The checkout it works in, when it was handed an existing worktree
        // (issue #357): a follow-up on a thread's own branch belongs in that
        // thread's checkout, and cutting a second worktree of the same branch
        // is what a bot ends up doing when it cannot say so — then `cd`-ing
        // into the old one before every command. Verified against the
        // repository's own `git worktree list`, so the argument is a checkout
        // of the project, never an arbitrary folder; and only a project (or an
        // inherited one) can have worktrees at all.
        let attached = match worktree.as_deref().map(str::trim).filter(|w| !w.is_empty()) {
            Some(path) => Some(
                self.worktree_for_project(&project, &inherited, path, &placement)
                    .await?,
            ),
            None => None,
        };
        // If the parent conversation itself stands in a linked worktree of the
        // project it hands on, a new thread must not inherit that tree: it is
        // the parent's desk, not this thread's. Start from the project's source
        // path so the supervisor cuts this thread its own worktree. An explicit
        // `worktree` above is the one case that intentionally attaches to an
        // existing checkout to continue its branch.
        let parent_in_project_worktree = parent.cwd.as_deref().is_some_and(|cwd| {
            inherited.as_ref().is_some_and(|space| {
                crate::workspace_host::linked_worktree_root(std::path::Path::new(cwd))
                    .is_some_and(|root| {
                        same_file::is_same_file(&root, &space.path).unwrap_or(false)
                    })
            })
        });
        let child_cwd = match &attached {
            // The existing checkout, exactly as the caller named it.
            Some(path) => Some(path.clone()),
            None => match &project {
                // The project's own folder, exactly as a chat of that project is
                // made (the host's checkout for it).
                Some(space) => Some(space.path.clone()),
                None if parent_in_project_worktree => inherited
                    .as_ref()
                    .map(|space| space.path.clone()),
                // A thread that runs as a subbot more specific than the bot's
                // `worker` works in the subbot's home (ADR 0046): its own folder,
                // its own identity files, its own memory. It inherits a checkout
                // like any other child when there is one — a checkout is the
                // work's place, and the row says so.
                None if distinctive && child_space_id.is_none() => Some(crate::subbots::home_cwd(
                    subbot.as_ref().expect("distinctive means a named subbot"),
                    &bot,
                )),
                None => parent.cwd.clone(),
            },
        };
        // Where it ran, recorded on the row: the project the bot chose, the one
        // it inherited, or none (the home). The folder is the one the child
        // actually got, so a thread in a worktree says so.
        let workspace = match (&project, &inherited) {
            (Some(space), _) | (None, Some(space)) => {
                Some(zeron_proto::bot_thread::BotThreadWorkspace {
                    space_id: space.id.clone(),
                    name: space.display_name().to_string(),
                    path: child_cwd.clone(),
                })
            }
            (None, None) => None,
        };
        // What it runs (ADR 0046, issues #639 and #641): the named subbot's
        // model configuration, or the bot's threads setting when the bot itself
        // acts. The device's shared default is a creation-time value, not a
        // live resolution layer.
        let binding = crate::subbots::actor_binding(subbot.as_ref(), &bot, None)
            .map_err(failed)?;
        // Another device changes the shape (ADR 0084 §3): the parent writes a
        // durable intent and one RPC, and the target authors the chat, the run
        // and the receipt. Nothing below this branch writes a row in the
        // target's name.
        if placement != self.doc_host.device_id() {
            let spawn_id = crate::new_id();
            let message_id = crate::new_id();
            let now = Utc::now();
            let provisional = BotThread {
                thread_id: crate::new_id(),
                bot_id: bot.id.clone(),
                parent_chat_id: parent_chat_id.clone(),
                parent_turn_id: parent_turn_id.clone(),
                chip_chat_id: None,
                chip_turn_id: None,
                child_chat_id: format!("thread-{spawn_id}"),
                device_id: placement.clone(),
                title: title.clone(),
                brief: brief.clone(),
                harness: binding.harness,
                model: binding.model.clone(),
                reasoning: binding.reasoning,
                workspace: workspace.clone(),
                subbot_id: subbot.as_ref().map(|subbot| subbot.id.clone()),
                status: BotThreadStatus::Queued,
                message_id: message_id.clone(),
                continued: false,
                spawn_id: Some(spawn_id.clone()),
                sent_at: None,
                created_at: now,
                updated_at: now,
                settled_at: None,
                result_turn_id: None,
                mention_id: mention_id.clone(),
            };
            let first_message = crate::bot_threads::child_message(&provisional);
            let home_owner = subbot
                .as_ref()
                .map_or(bot.id.as_str(), |subbot| subbot.id.as_str());
            let home = crate::bots::BotStore::new(self.repos.data_dir()).home(home_owner);
            // The effective identity carries the capability set that travels:
            // a subbot's skills and servers are clamped to its bot's, so the
            // bundle is composed from what the thread may actually use.
            let identity = crate::subbots::effective_bot(subbot.as_ref(), &bot).map_err(failed)?;
            let library = crate::bot_skills::SkillLibrary::new(self.repos.data_dir());
            let bundle: SpawnBundle = crate::spawn_bundle::compose(&identity, &home, &library)
                .map_err(|error| {
                    RpcError::Failed(format!("cannot bundle {}'s home: {error}", bot.id))
                })?;
            let space = match (&project, &inherited) {
                (Some(space), _) | (None, Some(space)) => Some(SpawnSpace {
                    id: space.id.clone(),
                    name: space.display_name().to_string(),
                    path: space.path.clone(),
                }),
                (None, None) => None,
            };
            let intent = SpawnIntent {
                spawn_id: spawn_id.clone(),
                parent_device: self.doc_host.device_id().to_string(),
                target_device: placement.clone(),
                bot_id: bot.id.clone(),
                subbot_id: subbot.as_ref().map(|subbot| subbot.id.clone()),
                parent_chat_id: parent_chat_id.clone(),
                parent_turn_id,
                brief,
                first_message,
                message_id,
                title,
                space,
                cwd: child_cwd.clone(),
                binding,
                identity: bot.clone(),
                subbot: subbot.clone(),
                bundle: bundle.manifest.clone(),
                created_at: now,
                deadline: now + SPAWN_ACCEPT_DEADLINE,
            };
            let Some(intents) = self.doc_host.spawn_intents() else {
                return Err(RpcError::Failed(
                    "the spawn intent store is not wired here".into(),
                ));
            };
            // Durable before the network is touched: a lost reply is adopted
            // from the target's receipt, never re-sent.
            intents.insert(intent.clone());
            let answered = match tokio::time::timeout(
                SPAWN_ACCEPT_TIMEOUT,
                self.call_peer(
                    &placement,
                    zeron_rpc::methods::ACCEPT_SPAWN_INTENT,
                    serde_json::json!({ "intent": intent, "bundle": bundle }),
                ),
            )
            .await
            {
                Ok(answered) => answered,
                Err(_) => Err(RpcError::Failed(format!(
                    "{} did not answer the spawn within {} s",
                    placement,
                    SPAWN_ACCEPT_TIMEOUT.as_secs()
                ))),
            };
            let receipt: SpawnReceipt = match answered {
                Ok(value) => serde_json::from_value(value).map_err(|error| {
                    RpcError::Failed(format!(
                        "{placement} answered a spawn the parent could not read: {error}"
                    ))
                })?,
                Err(error) => {
                    return Err(RpcError::Failed(format!(
                        "the spawn intent {} for {placement} is durable, but its reply was lost ({error}): this engine will adopt the target's receipt when it arrives; do not start a second thread",
                        spawn_id
                    )));
                }
            };
            if !receipt.accepted {
                intents.mark_refused(&spawn_id, receipt.clone());
                return Err(RpcError::Failed(receipt.refusal_message()));
            }
            intents.mark_accepted(&spawn_id, receipt.clone());
            return Ok(match threads.of_spawn(&spawn_id) {
                Some(row) => row,
                None => threads.insert(crate::bot_thread_intents::thread_from_receipt(
                    &intent, &receipt,
                )),
            });
        }
        let child_chat_id = crate::new_id();
        // The child is the bot's: that binding is the child's config, its folder
        // is the project's checkout (the named one, else the parent's — the
        // home, unless the parent works in a project), and its parent is the
        // conversation so the tree reads where it came from. Its **host** is the
        // placement: that row is what makes another device's engine execute it
        // (the command plane gates execution on the row's device), while the
        // result still comes back here, to the conversation it reports to.
        // A read-only subbot's run is narrowed here as well as at dispatch
        // (ADR 0046): the chat row is born with the least capability, so a
        // steer that rebuilds its request from the row — or a device that reads
        // the row and runs it there — starts from `ReadOnly` rather than from
        // the bot's.
        let mut config = crate::bots::conversation_config(&binding);
        if crate::subbots::actor_read_only(subbot.as_ref(), &bot) {
            config.sandbox = zeron_proto::SandboxLevel::ReadOnly;
        }
        self.workspace
            .create_chat_hosted(
                &child_chat_id,
                child_space_id.as_deref(),
                Some(&placement),
                Some(&placement),
                Some(config),
                child_cwd.clone(),
                Some(parent_chat_id.clone()),
                Some(zeron_proto::ChildKind::Subagent),
            )
            .map_err(failed)?;
        self.workspace
            .set_chat_bot(&child_chat_id, &bot.id)
            .map_err(failed)?;
        // The identity the chat runs as (ADR 0046): written on the row only
        // when it is more specific than the bot's `worker`, so a thread that
        // names none reads exactly as every thread did before subbots existed.
        if let Some(subbot) = subbot.as_ref() {
            self.workspace
                .set_chat_subbot(&child_chat_id, Some(&subbot.id))
                .map_err(failed)?;
        }
        self.workspace
            .rename_chat(&child_chat_id, &title)
            .map_err(failed)?;
        let now = Utc::now();
        let row = BotThread {
            thread_id: crate::new_id(),
            bot_id: bot.id.clone(),
            parent_chat_id: parent_chat_id.clone(),
            parent_turn_id,
            chip_chat_id: None,
            chip_turn_id: None,
            child_chat_id: child_chat_id.clone(),
            device_id: placement,
            title,
            brief,
            harness: binding.harness,
            model: binding.model.clone(),
            reasoning: binding.reasoning,
            workspace,
            subbot_id: subbot.as_ref().map(|subbot| subbot.id.clone()),
            status: BotThreadStatus::Queued,
            // The message the supervisor sends under: its id is the transcript's
            // record that the brief went out, so a restart sends it once.
            message_id: crate::new_id(),
            continued: false,
            spawn_id: None,
            sent_at: None,
            created_at: now,
            updated_at: now,
            settled_at: None,
            result_turn_id: None,
            mention_id,
        };
        let thread = if defer_send {
            threads.insert_held(row)
        } else {
            threads.insert(row)
        };
        Ok(thread)
    }

    /// The existing worktree a thread may be attached to (issue #357),
    /// verified rather than believed.
    ///
    /// A bot continuing work on a branch does not need a second `zeron/<name>`
    /// checkout of the same repository: it needs the one its earlier thread
    /// worked in. `create_thread` can therefore name `worktree`, and the
    /// thread's run starts there instead of in a fresh one. Everything here is
    /// the engine's own reading of the filesystem:
    ///
    /// - the thread must stand in a project (named or inherited), because a
    ///   home has no worktrees to attach to;
    /// - the path must exist and be a git checkout whose root is a **linked
    ///   worktree** of that project's repository — resolved from the project's
    ///   own `git worktree list`, never from the path's own claim about which
    ///   repository it belongs to;
    /// - the project's folder itself is not an attachable worktree: that is the
    ///   source the checkouts are cut from, and working there is the very
    ///   mistake this parameter exists to prevent.
    ///
    /// Refused by name, all of it: a path that is not a worktree of the named
    /// project would silently put the thread in an unrelated checkout.
    async fn worktree_for_project(
        &self,
        project: &Option<Space>,
        inherited: &Option<Space>,
        path: &str,
        device_id: &str,
    ) -> Result<String, RpcError> {
        let Some(space) = project.as_ref().or(inherited.as_ref()) else {
            return Err(RpcError::BadParams(format!(
                "{path} is a worktree, and a thread with no project has none: name the project \
                 the checkout belongs to, or leave `worktree` out to work in the home"
            )));
        };
        if space.device_id != device_id {
            return Err(RpcError::Failed(format!(
                "{} is a project on {}: a thread placed on {device_id} cannot work in its \
                 checkouts",
                space.display_name(),
                space.device_id
            )));
        }
        let requested = std::path::Path::new(path);
        // The project's folder is the source, never a desk.
        if same_file::is_same_file(requested, &space.path).unwrap_or(false) {
            return Err(RpcError::BadParams(format!(
                "{path} is {}'s own folder, which is the source its worktrees are cut from: name \
                 the thread's worktree instead (`list_chats` on the earlier thread reports its \
                 `cwd`), or leave `worktree` out to cut a fresh one",
                space.display_name()
            )));
        }
        // A path that is not there is refused here rather than at the first
        // run: the bot learns while it can still choose, not by finding out the
        // work went nowhere.
        if !crate::repos::Repos::path_exists(requested).await {
            return Err(RpcError::BadParams(format!(
                "no checkout at {path}: a worktree this thread should work in has to exist — read \
                 the earlier thread's chat (`list_chats`) for the `cwd` it worked in"
            )));
        }
        if !crate::workspace_host::linked_worktree_root(requested).is_some() {
            return Err(RpcError::BadParams(format!(
                "{path} is not a linked git worktree (its `.git` is not a worktree link): a \
                 thread attaches to one of {}'s worktrees, or to none and cuts its own",
                space.display_name()
            )));
        }
        let verified = self
            .repos
            .workspace_checkout(std::path::Path::new(&space.path), requested)
            .await;
        match verified {
            Some(found) => Ok(found.to_string_lossy().into_owned()),
            None => Err(RpcError::Failed(format!(
                "{path} is not a worktree of {} (`{}`): name one of that repository's checkouts \
                 (`git worktree list` there), or leave `worktree` out to cut a fresh one",
                space.display_name(),
                space.path
            ))),
        }
    }

    /// The project a thread may be started in: one of the bot's linked
    /// projects, named by id, a unique id prefix, or its exact name (the
    /// role the person gave it reads as a name too).
    ///
    /// Refused by name, never ignored: a project the bot is not linked to, one
    /// whose row is gone, one that fits several, and one whose folder is on
    /// another device (a thread runs where the bot runs). Falling back to the
    /// home would start the work in the wrong folder silently — the one failure
    /// the caller could not see.
    fn project_for_spawn(
        &self,
        bot: &Bot,
        named: &str,
        device_id: &str,
    ) -> Result<Space, RpcError> {
        let spaces = self.workspace.read_spaces().map_err(failed)?;
        // The bot's links whose project is still here; a link whose row is gone
        // is remembered for the refusal so it can say which one it was.
        let mut linked: Vec<(zeron_proto::BotProject, Space)> = Vec::new();
        let mut dangling: Vec<zeron_proto::BotProject> = Vec::new();
        for link in &bot.projects {
            match spaces.iter().find(|space| space.id == link.space_id) {
                Some(space) => linked.push((link.clone(), space.clone())),
                None => dangling.push(link.clone()),
            }
        }
        // Same three spellings in order: exact id, then a unique id prefix,
        // then the project's name or the link's role.
        let candidates = [
            linked
                .iter()
                .filter(|(_, space)| space.id == named)
                .collect::<Vec<_>>(),
            linked
                .iter()
                .filter(|(_, space)| space.id.starts_with(named))
                .collect::<Vec<_>>(),
            linked
                .iter()
                .filter(|(link, space)| {
                    space.display_name() == named || link.role.as_deref() == Some(named)
                })
                .collect::<Vec<_>>(),
        ];
        for matches in candidates {
            match matches.as_slice() {
                [] => continue,
                [one] => {
                    let space = &one.1;
                    if space.device_id != device_id {
                        return Err(RpcError::Failed(format!(
                            "{} is a project on {} — a thread of {} runs on {device_id}",
                            space.display_name(),
                            space.device_id,
                            bot.id
                        )));
                    }
                    return Ok(space.clone());
                }
                several => {
                    return Err(RpcError::BadParams(format!(
                        "{named} fits {} of {}'s projects: {} — name one by its full id",
                        several.len(),
                        bot.id,
                        several
                            .iter()
                            .map(|(_, space)| space.id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
            }
        }
        // A link whose project row is gone: named here so the caller hears the
        // link, not "not linked". Matched the same three ways a live link is —
        // id, id prefix, and the role the person gave it (a gone project has no
        // name left, but its link still carries the role).
        let gone: Vec<&zeron_proto::BotProject> = dangling
            .iter()
            .filter(|link| {
                link.space_id == named
                    || link.space_id.starts_with(named)
                    || link.role.as_deref() == Some(named)
            })
            .collect();
        if !gone.is_empty() {
            return Err(RpcError::Failed(format!(
                "{named} is linked to {} but its project is gone: start the thread with no \
                 project, or unlink it (UnlinkBotProject)",
                bot.id
            )));
        }
        Err(RpcError::Failed(format!(
            "{} is not linked to the project {named}: link it first (LinkBotProject), or start \
             the thread with no project to work in the home",
            bot.id
        )))
    }

    /// `ListBotThreads {botId?, chatId?}` → `{threads}`: what a bot started —
    /// the composer's tray rows for a conversation's running children (ADR
    /// 0013), and the archive of what came back. An agent reads its own
    /// conversation's threads, whether it asked by `botId` or by `chatId`.
    pub(super) fn list_bot_threads(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
            #[serde(default)]
            chat_id: Option<String>,
        }
        let Some(threads) = self.doc_host.bot_threads() else {
            return RpcReply::value(&serde_json::json!({ "threads": [] }));
        };
        let mut p: Params = super::parse_params(params)?;
        // An agent reads the threads of the conversation it is running in:
        // what it asked by `botId` or `chatId` is replaced by its own chat, so
        // it can see no other bot's work and gets no empty answer for asking
        // about itself in a form this engine does not take. A chat that is not
        // the bot's own conversation reads nothing, and is told why.
        if let Some(calling) = calling_chat() {
            self.bot_conversation(&calling)?;
            p.chat_id = Some(calling);
            p.bot_id = None;
        }
        let listed: Vec<BotThread> = match (p.chat_id.as_deref(), p.bot_id.as_deref()) {
            (Some(chat_id), _) => {
                // A thread a chat of this one started — a workflow's
                // reviewer is parented to the run's own working chat, not
                // the conversation (issue #340) — is still the bot's work:
                // the conversation's list carries it so a task's threads
                // all show.
                let mut listed = threads.of_parent(chat_id);
                let chats = self.workspace.read_chats().unwrap_or_default();
                let mut frontier = vec![chat_id.to_string()];
                let mut seen: std::collections::HashSet<String> =
                    frontier.iter().cloned().collect();
                while let Some(parent) = frontier.pop() {
                    for chat in chats
                        .iter()
                        .filter(|chat| chat.parent_chat_id.as_deref() == Some(parent.as_str()))
                    {
                        if seen.insert(chat.id.clone()) {
                            listed.extend(threads.of_parent(&chat.id));
                            frontier.push(chat.id.clone());
                        }
                    }
                }
                listed.sort_by_key(|thread| thread.created_at);
                listed
            }
            (None, Some(bot_id)) => threads.of_bot(bot_id),
            (None, None) => Vec::new(),
        };
        RpcReply::value(&serde_json::json!({ "threads": listed }))
    }
}

impl EngineRpc {
    /// The bot whose **own conversation** `chat_id` is, for an agent caller.
    ///
    /// The same reading a run's identity applies
    /// (`crate::sessions::Sessions::bot_of_conversation`): the chat must name
    /// the bot *and*
    /// be one the person talks to that bot in (its main conversation, or
    /// another chat made under it). A child thread carries the bot's id so it
    /// can run as the bot, but it is not a conversation this feature hands
    /// work out of — and it is not the place a result comes back to. So a
    /// child (or a side chat, or a chat of an archived bot) is refused by name
    /// rather than quietly treated as the bot talking.
    pub(super) fn bot_conversation(&self, chat_id: &str) -> Result<String, RpcError> {
        let chat = self.workspace.chat(chat_id).map_err(failed)?;
        let Some(chat) = chat else {
            return Err(RpcError::Failed(format!("no such chat: {chat_id}")));
        };
        // A room's calling actor is the bot whose run token named this chat
        // (issue #917): it stays the owner even while another actor in the room
        // is live. The engine's single-speaker fallback serves callers that
        // carry no actor identity (older in-process clients/tests).
        if chat.is_explicit_room() {
            let actor_bot = zeron_rpc::actor_bot()
                .and_then(|id| self.workspace.bot(&id).map_err(failed).ok().flatten())
                .filter(|bot| chat.is_active_participant(&bot.id));
            if let Some(bot) = actor_bot.or_else(|| self.doc_host.run_speaker(chat_id)) {
                if bot.is_archived() {
                    return Err(RpcError::Failed(format!(
                        "bot {} is archived: it starts no threads",
                        bot.id
                    )));
                }
                if chat.is_active_participant(&bot.id) {
                    return Ok(bot.id);
                }
            }
        }
        let bot = match chat.bot_id.as_deref() {
            Some(bot_id) => self.workspace.bot(bot_id).map_err(failed)?,
            None => None,
        };
        match bot {
            Some(bot) if bot.is_archived() => Err(RpcError::Failed(format!(
                "bot {} is archived: it starts no threads",
                bot.id
            ))),
            Some(bot) if chat.is_bot_user_chat(bot.conversation_chat_id.as_deref()) => Ok(bot.id),
            Some(bot) => Err(RpcError::Failed(format!(
                "chat {chat_id} is not {}'s own chat: a thread starts work from a chat the bot \
                 runs as itself (one the person talks to it in), and a child thread cannot start \
                 one",
                bot.id
            ))),
            None => Err(RpcError::Failed(format!(
                "Threads belong to a bot: chat {chat_id} isn't a bot's conversation"
            ))),
        }
    }
}

/// The chat an agent caller is running in, if the caller is one.
pub(super) fn calling_chat() -> Option<String> {
    match zeron_rpc::caller() {
        zeron_rpc::Caller::Agent { chat } => chat,
        // The app and a peer device name the bot themselves, as they do for
        // every other bot call: the gate here is about an agent's own run.
        // A task that lost its caller (`Unknown`) is not the app either: it
        // names no chat, so every gate above refuses it rather than guessing.
        zeron_rpc::Caller::Local | zeron_rpc::Caller::Peer { .. } | zeron_rpc::Caller::Unknown => {
            None
        }
    }
}

/// The room actor bot an agent caller's run token names, when it names one
/// (issue #917). Calls without an actor identity fall back to the room's
/// single-speaker resolution where one exists.
pub(super) fn calling_bot() -> Option<String> {
    zeron_rpc::actor_bot()
}

fn failed(error: crate::EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}

/// The one refusal a person and a bot both read when a spawn names a machine
/// this engine holds no peer link to (ADR 0084 §1, S7): the device by name,
/// and where the second arrow is added. A one-way link is a supported
/// configuration; this is about there being no arrow at all.
fn not_paired(device: &str) -> RpcError {
    RpcError::Failed(format!(
        "{device} is not paired with this engine — add it in Settings → Devices"
    ))
}

/// ADR 0046's placement rule, as a value (ADR 0084 §5 narrowed it): a subbot
/// may run where its home is, and a mesh target may run it from a bundle when
/// its home is on the engine doing the spawning. A home on any other device is
/// refused by name. `None` allows it.
fn subbot_placement_refusal(
    subbot: &zeron_proto::Subbot,
    placement: &str,
    home_device: &str,
) -> Option<String> {
    if subbot.device_id == placement || subbot.device_id == home_device {
        return None;
    }
    Some(format!(
        "subbot {} has its home on {}: a thread running as it runs there, or is bundled \
         from the engine that holds its home — place the thread on that device, or spawn \
         it as a subbot of this one",
        subbot.name.trim(),
        subbot.device_id
    ))
}

#[cfg(test)]
mod placement_tests {
    use super::subbot_placement_refusal;

    fn subbot(device: &str) -> zeron_proto::Subbot {
        zeron_proto::Subbot {
            id: "scout".into(),
            name: "Scout".into(),
            description: None,
            scope: zeron_proto::SubbotScope::Own,
            owner_bot_id: Some("ada".into()),
            device_id: device.into(),
            home: None,
            model: Default::default(),
            memory: Default::default(),
            skills: Vec::new(),
            mcp_servers: Vec::new(),
            read_only: false,
            done_at: None,
            created_at: chrono::Utc::now(),
            updated_at: None,
        }
    }

    #[test]
    fn a_subbot_runs_where_its_home_is_or_from_this_engines_bundle() {
        // On the same device, and bundled to a mesh target from this engine.
        assert!(subbot_placement_refusal(&subbot("device-a"), "device-a", "device-a").is_none());
        assert!(subbot_placement_refusal(&subbot("device-a"), "device-b", "device-a").is_none());
        // A third device's home still refuses by name, with the device in it.
        let refused = subbot_placement_refusal(&subbot("device-c"), "device-b", "device-a")
            .expect("a third device's home is refused");
        assert!(refused.contains("Scout") && refused.contains("device-c"), "{refused}");
    }
}
