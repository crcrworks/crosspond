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
//! `bot_of_conversation`): the chat must *be* `bot.conversation_chat_id`, not
//! merely carry the bot's id. A child
//! thread carries it too (that is how it gets the bot's identity and memory),
//! and a child starting a grandchild would be a different model from the one
//! this feature is — so a child chat, a side chat and an archived bot's chat
//! are all refused by name, in both methods.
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
use zeron_proto::bot_thread::{BotThread, BotThreadStatus, FANOUT_PER_TURN, OPEN_PER_BOT, derived_title};
use zeron_proto::{Bot, Space};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;

/// How recently a device must have been seen to be placed on (issue #90): the
/// same 70 s window `list_devices` reports as `online`, so a spawn is refused
/// by the fact the bot was shown rather than by a second definition of "here".
const PLACEMENT_ONLINE: chrono::Duration = chrono::Duration::seconds(70);

impl EngineRpc {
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
            // The purpose-labelled model this thread runs instead of the bot's
            // binding (design 3.7.5, issue #33): one of the registry's entries,
            // named by id, a unique id prefix, or its label. Absent falls back
            // to the scope's default entry, and with none set it inherits the
            // bot's binding (issue #78).
            #[serde(default)]
            model: Option<String>,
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
            #[serde(default, alias = "chatId")]
            parent_chat_id: Option<String>,
        }
        let mut p: Params = super::parse_params(params)?;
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
                &bot, &parent, p.brief, p.title, p.project, p.model, p.device, p.subbot,
            )
            .await?;
        RpcReply::value(&thread)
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
    fn placement_device(
        &self,
        named: Option<&str>,
        parent: &zeron_proto::Chat,
    ) -> Result<String, RpcError> {
        let Some(named) = named.map(str::trim).filter(|named| !named.is_empty()) else {
            return Ok(parent.device_id.clone());
        };
        let devices = self.workspace.read_devices().map_err(failed)?;
        // Same three spellings a project takes: exact id, a unique id prefix,
        // then the device's name (what the person calls it, and what
        // `list_devices` shows a bot).
        let candidates = [
            devices.iter().filter(|device| device.id == named).collect::<Vec<_>>(),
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
            && !device.last_seen_at.is_some_and(|seen| {
                Utc::now().signed_duration_since(seen) <= PLACEMENT_ONLINE
            })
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
        // The bot's conversation, where the result goes and whose folder the
        // thread inherits.
        let parent_chat_id = match parent_chat_id.or_else(|| bot.conversation_chat_id.clone()) {
            Some(chat_id) => chat_id,
            None => return Err(RpcError::Failed(format!(
                "bot {} has no conversation to report to — open it first (OpenBotConversation)",
                bot.id
            ))),
        };
        let parent = self
            .workspace
            .chat(&parent_chat_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such chat: {parent_chat_id}")))?;
        if parent.bot_id.as_deref() != Some(bot.id.as_str()) {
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

    /// Start one thread of `bot`, parented by its conversation: the limits (the
    /// turn's cohort, the bot's open threads), where it works, the child chat,
    /// and the durable row the supervisor sends.
    ///
    /// `StartTask` starts its thread through this too, so a task's thread is an
    /// ordinary thread — the same limits, the same send, the same model choice,
    /// the same result turn — and the task adds only the container around it.
    ///
    /// `model` is the per-thread override #33 added (a registry entry's label or
    /// id), and #78's fallback: `None` takes the scope's `default` entry when
    /// one is registered (the bot's own first, then the shared one), and the
    /// bot's own binding when none is; a name nothing answers is answered by
    /// the default when there is one, and refused by name when there is not.
    pub(super) async fn start_thread(
        &self,
        bot: &Bot,
        parent: &zeron_proto::Chat,
        brief: String,
        title: Option<String>,
        project: Option<String>,
        model: Option<String>,
        // Where it runs (issue #90): the device the spawn named, else the
        // parent's own. `StartTask` names none — a task's thread is local
        // unless its spawn says otherwise.
        device: Option<String>,
        // The identity it runs as (ADR 0046): a subbot the bot may use, or the
        // implicit `worker` when nothing is named.
        subbot: Option<String>,
    ) -> Result<BotThread, RpcError> {
        if brief.trim().is_empty() {
            return Err(RpcError::BadParams("a thread needs a brief".into()));
        }
        let Some(threads) = self.doc_host.bot_threads() else {
            return Err(RpcError::Failed("the bot thread store is not wired here".into()));
        };
        let parent_chat_id = parent.id.clone();
        let bot = bot.clone();
        // The cohort: this turn of the bot's conversation.
        let parent_turn_id = crate::delegation::current_turn(&self.doc_host, &parent_chat_id);
        let in_turn = threads.of_turn(&parent_turn_id);
        if in_turn >= FANOUT_PER_TURN {
            return Err(RpcError::Failed(format!(
                "this turn already started {in_turn} threads (the limit is {FANOUT_PER_TURN}): do this one yourself, or start it in your next turn"
            )));
        }
        let open = threads.open_of_bot(&bot.id);
        if open >= OPEN_PER_BOT {
            return Err(RpcError::Failed(format!(
                "{} already has {open} threads running (the limit is {OPEN_PER_BOT}): wait for one to come back before starting another",
                bot.name.trim()
            )));
        }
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
        let placement = self.placement_device(device.as_deref(), parent)?;
        // Who runs it (ADR 0046): the subbot the spawn named, or the bot's
        // `worker`. Refused by name when the subbot is unknown, another bot's,
        // retired, or names a model configuration with no model in it. A
        // subbot's home is one folder on one device, so a thread may only run
        // as it where that folder is — the alternative would be a run reading
        // an empty home and reporting work it never had.
        let subbot = self.resolve_subbot(&bot, subbot.as_deref())?;
        let distinctive = !subbot.is_worker();
        // What a run uses (ADR 0046): the subbot's model configuration decides —
        // the parent's binding when it inherits, its own when it does not — so a
        // purpose label and a subbot that pins a model are refused together
        // rather than one silently winning. A `worker` that inherits is the bot
        // itself, so it keeps answering to a label as every thread did.
        let decides_model = distinctive || !subbot.model.inherit_parent;
        if decides_model && model.as_deref().is_some_and(|model| !model.trim().is_empty()) {
            return Err(RpcError::Failed(format!(
                "subbot {} decides what it runs: set its model on the subbot, and leave `model` \
                 off the spawn",
                subbot.name.trim()
            )));
        }
        if distinctive && subbot.device_id != placement {
            return Err(RpcError::Failed(format!(
                "subbot {} has its home on {}: a thread running as it runs there — place the \
                 thread on that device, or spawn it as a subbot of this one",
                subbot.name.trim(),
                subbot.device_id
            )));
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
        let child_cwd = match &project {
            // The project's own folder, exactly as a chat of that project is
            // made (the host's checkout for it).
            Some(space) => Some(space.path.clone()),
            // A thread that runs as a subbot more specific than the bot's
            // `worker` works in the subbot's home (ADR 0046): its own folder,
            // its own identity files, its own memory. It inherits a checkout
            // like any other child when there is one — a checkout is the
            // work's place, and the row says so.
            None if distinctive && child_space_id.is_none() => {
                Some(crate::subbots::home_cwd(&subbot, &bot))
            }
            None => parent.cwd.clone(),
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
        // What it runs (issue #33, issue #78): the bot's own binding, or the
        // entry the caller named — and, when nothing was named or nothing
        // answers the name, the scope's default (the bot's own default first,
        // then the shared one). The choice set is closed — an entry that is not
        // registered is refused by name (never treated as a model id) unless a
        // default answers it — and what the entry names is checked against
        // this device's catalog again, because a model can leave a harness's
        // catalog after it was registered. Refusing is the whole point: a
        // thread silently running on something else would be a lie about where
        // the work went. A default whose model has left the catalog is refused
        // too, rather than falling back to the bot's binding.
        let (binding, label, model_entry_id, model_requested) = match self.doc_host.model_registry() {
            Some(registry) => {
                let resolved = registry
                    .resolve_spawn(&bot.id, model.as_deref())
                    .map_err(failed)?;
                match resolved.entry {
                    Some(entry) => {
                        self.check_binding(&entry.binding()).await?;
                        (
                            entry.binding(),
                            Some(entry.label.clone()),
                            Some(entry.id.clone()),
                            resolved.requested,
                        )
                    }
                    None => (bot.backend.clone(), None, None, None),
                }
            }
            // No registry wired: a name has nothing to resolve against, and a
            // spawn naming nothing is the bot's binding as before.
            None => match model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                Some(_) => {
                    return Err(RpcError::Failed(
                        "this engine has no model registry wired: start the thread on the bot's binding (omit `model`)"
                            .into(),
                    ))
                }
                None => (bot.backend.clone(), None, None, None),
            },
        };
        let (binding, label, model_entry_id, model_requested) = if decides_model {
            (
                crate::subbots::binding(&subbot, &bot).map_err(failed)?,
                None,
                None,
                None,
            )
        } else {
            (binding, label, model_entry_id, model_requested)
        };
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
        if subbot.read_only {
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
        if distinctive {
            self.workspace
                .set_chat_subbot(&child_chat_id, Some(&subbot.id))
                .map_err(failed)?;
        }
        self.workspace
            .rename_chat(&child_chat_id, &title)
            .map_err(failed)?;
        let now = Utc::now();
        let thread = threads.insert(BotThread {
            thread_id: crate::new_id(),
            bot_id: bot.id.clone(),
            parent_chat_id: parent_chat_id.clone(),
            parent_turn_id,
            child_chat_id: child_chat_id.clone(),
            device_id: placement,
            title,
            brief,
            harness: binding.harness,
            model: binding.model.clone(),
            label,
            model_entry_id,
            model_requested,
            reasoning: binding.reasoning,
            workspace,
            subbot_id: distinctive.then(|| subbot.id.clone()),
            status: BotThreadStatus::Queued,
            // The message the supervisor sends under: its id is the transcript's
            // record that the brief went out, so a restart sends it once.
            message_id: crate::new_id(),
            sent_at: None,
            created_at: now,
            updated_at: now,
            settled_at: None,
            result_turn_id: None,
        });
        Ok(thread)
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
    pub(super) fn list_bot_threads(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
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
            (Some(chat_id), _) => threads.of_parent(chat_id),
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
                "chat {chat_id} is not {}'s conversation: a thread starts work from a chat the \
                 person talks to the bot in, and a child thread cannot start one",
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
        zeron_rpc::Caller::Local | zeron_rpc::Caller::Peer { .. } => None,
    }
}

fn failed(error: crate::EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}
