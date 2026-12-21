//! The bot surface: `WatchBots` and the `Bot*` calls.
//!
//! A bot is a registry row plus a home directory of plain markdown on the
//! device that runs it ([`crate::bots`]). This module is the IPC edge of that:
//! creating a bot (row + home), editing its two files, opening a chat it
//! already has, and pinning its backend.
//!
//! Two rules the code enforces rather than mentions:
//!
//! - **Native parity.** A backend's models and effort levels are whatever that
//!   backend declares. A model or effort level it does not offer is refused
//!   here, named in the error; it is never swapped for another, and nothing is
//!   filled in on the bot's behalf.
//! - **No conversation is made for a bot.** There is no "main conversation"
//!   any more (issue #425, Phase 3): `CreateBot` may be given one, and
//!   `OpenBotConversation` answers the one a row names, but nothing here mints
//!   a chat the person reads. `NewBotChat` is the person's own way to one, and
//!   `message_bot` with no `chat` opens a new user-facing chat of the target
//!   bot (issue #699).

use zeron_proto::{
    Bot, BotBinding, Chat, ChatConfig, ReasoningLevel, Space, SubbotScope, TurnLabel,
    WORKER_ID_SEPARATOR,
};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;
use crate::EngineError;

impl EngineRpc {
    /// The home directory for this device's bots.
    pub(super) fn bot_store(&self) -> crate::bots::BotStore {
        crate::bots::BotStore::new(self.repos.data_dir())
    }

    /// Build the row for a new bot: its home on this device, its binding, and
    /// the conversation id the caller minted.
    pub(super) fn new_bot_row(
        &self,
        id: String,
        name: String,
        binding: BotBinding,
        conversation_chat_id: Option<String>,
    ) -> Bot {
        Bot {
            id,
            name,
            device_id: self.doc_host.device_id().to_string(),
            home: None,
            backend: binding,
            conversation_chat_id,
            projects: Vec::new(),
            skills: Vec::new(),
            mcp_servers: Vec::new(),
            // A new bot takes this device's limits (issue #406): an override is
            // something the person chooses, not something birth guesses.
            thread_limits: zeron_proto::BotThreadLimits::default(),
            // Its threads run as the bot itself with its own binding until
            // somebody gives them their own model or read-only flag (#639).
            threads: zeron_proto::BotThreads::default(),
            // And how a mid-turn message reaches it (issue #428): this device's
            // default, like the limits.
            decision_model: None,
            title_model: None,
            send_mode: None,
            tool_profile: Default::default(),
            created_at: chrono::Utc::now(),
            updated_at: None,
            archived_at: None,
        }
    }

    /// Refuse a binding this device's backend does not offer (native parity:
    /// what the backend does not declare stays unknown, and is never swapped
    /// for something else).
    pub(super) async fn check_binding(&self, binding: &BotBinding) -> Result<(), RpcError> {
        let harness = self
            .registry
            .resolve(binding.harness)
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        if harness.as_ref().id() != binding.harness {
            return Err(RpcError::Failed(format!(
                "{} is not available on this device",
                binding.harness.as_str()
            )));
        }
        let levels: Vec<ReasoningLevel> = harness.reasoning_levels().to_vec();
        let Some(model_id) = binding.model.as_deref().filter(|m| !m.trim().is_empty()) else {
            // No model pinned: the backend's own default decides, and an
            // effort level is only meaningful next to a pinned model's ladder.
            if let Some(reasoning) = binding.reasoning
                && !levels.is_empty()
                && !levels.contains(&reasoning)
            {
                return Err(RpcError::Failed(format!(
                    "{} does not offer the reasoning level {:?}",
                    binding.harness.as_str(),
                    reasoning
                )));
            }
            return Ok(());
        };
        let models = self
            .registry
            .discover_models(binding.harness)
            .await
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        let Some(model) = models.iter().find(|model| model.id == model_id) else {
            return Err(RpcError::Failed(format!(
                "{} does not offer the model {model_id}",
                binding.harness.as_str()
            )));
        };
        if let Some(reasoning) = binding.reasoning
            && !model.reasoning_levels.is_empty()
            && !model.reasoning_levels.contains(&reasoning)
        {
            return Err(RpcError::Failed(format!(
                "{} · {model_id} does not offer the reasoning level {:?}",
                binding.harness.as_str(),
                reasoning
            )));
        }
        Ok(())
    }

    /// The chat config a bot's conversation runs with ([`conversation_config`]),
    /// spelled here for the call sites in this module.
    fn conversation_config(binding: &BotBinding) -> ChatConfig {
        crate::bots::conversation_config(binding)
    }

    /// What a bot's **user-facing chat** runs: the bot's own binding (issues
    /// #85 and #641). The device's shared bot default is copied into a new
    /// bot's binding at creation, never re-resolved into its chats later.
    pub(super) fn conversation_binding_for(&self, bot: &Bot) -> BotBinding {
        crate::bots::effective_binding(&bot.backend, None)
    }

    /// The device's shared bot default, when the person set one (issue #85):
    /// since issue #641 it is the initial value a **new** bot receives, never a
    /// live fallback for existing bots.
    pub(super) fn bot_default_binding(&self) -> Option<BotBinding> {
        self.doc_host
            .bot_model_default()
            .and_then(|store| store.get())
    }

    /// The binding a new bot starts with (issue #641): what the caller or preset
    /// declared, with the device's shared default filling an unpinned binding,
    /// or the default itself when nothing was declared. The result is written
    /// into the bot's row — the default never stays a live layer.
    pub(super) fn initial_bot_binding(&self, declared: Option<BotBinding>) -> Option<BotBinding> {
        let default = self.bot_default_binding();
        match declared {
            Some(binding) => Some(crate::bots::effective_binding(&binding, default.as_ref())),
            None => default,
        }
    }

    /// The threads setting a new bot starts with when a preset declares one:
    /// an unpinned declared model takes the device's shared default at birth,
    /// matching what resolution would have done before issue #641 removed the
    /// live layer.
    pub(super) fn initial_bot_threads(
        &self,
        declared: Option<zeron_proto::BotThreads>,
    ) -> Option<zeron_proto::BotThreads> {
        let default = self.bot_default_binding();
        declared.map(|mut threads| {
            if let Some(model) = threads.model.as_mut()
                && !crate::bots::pins_model(model)
                && let Some(default) = default.as_ref()
            {
                *model = default.clone();
            }
            threads
        })
    }

    /// `WatchBots`: every bot row, current value first.
    pub(super) fn watch_bots(&self) -> RpcReply {
        RpcReply::Stream(super::watch_stream(self.workspace.watch_bots()))
    }

    /// `CreateBot {botId, name, backend, conversationChatId?}` → the row.
    ///
    /// Creates the home directory (`BOTS.md` + `MEMORY.md`), the row, and —
    /// when the caller named one — marks that chat as the bot's conversation
    /// (and points it at the bot's binding). The chat may not exist yet: a
    /// client is free to `createChat` afterwards, and `createChat` then finds
    /// the bot that names it. Idempotent by `botId`: a retried create returns
    /// the existing row, still repairing a conversation named by the retry.
    pub(super) async fn create_bot(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            backend: Option<BotBinding>,
            #[serde(default, alias = "presetId")]
            preset: Option<String>,
            #[serde(default)]
            conversation_chat_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        if let Some(existing) = self.workspace.bot(&p.bot_id).map_err(failed)? {
            // A retried create still finishes the job: the conversation the
            // retry names is recorded on the bot row (not only on the chat),
            // whether or not that chat exists yet. The bot has one
            // conversation, so a retry naming a different chat is refused
            // rather than silently leaving two.
            if let Some(chat_id) = p.conversation_chat_id.as_deref()
                && existing.conversation_chat_id.as_deref() != Some(chat_id)
            {
                if let Some(named) = existing.conversation_chat_id.as_deref() {
                    return Err(RpcError::Failed(format!(
                        "bot {} already has the conversation {named}; a bot has one                          conversation — reopen it with OpenBotConversation",
                        existing.id
                    )));
                }
                self.workspace
                    .set_bot_conversation(&existing.id, chat_id)
                    .map_err(failed)?;
                self.attach_conversation(chat_id, &existing)?;
                return RpcReply::value(&self.workspace.bot(&p.bot_id).map_err(failed)?);
            }
            return RpcReply::value(&existing);
        }
        // A subbot's home is a bot-shaped folder under the same root, and its id
        // is the key that folder (and its memory index) is made from — so a bot
        // may not take one, in either direction (issue #239). `CreateSubbot`
        // refuses a bot's id the same way.
        if let Some(existing) = self.workspace.subbot(&p.bot_id).map_err(failed)? {
            return Err(RpcError::Failed(format!(
                "subbot {} already has the id {}: a subbot's home is a bot-shaped folder, so the two may not share one",
                existing.name.trim(),
                p.bot_id
            )));
        }
        // A preset selected at birth applies every item it declares: there is
        // no existing bot to collide with (issue #640). Its backend wins over
        // the base binding when it declares one; the device's shared default is
        // the initial value an unpinned new binding receives (issue #641), and
        // is copied into the row rather than left as a live layer.
        let selected = self.preset_for_create(p.preset.as_deref())?;
        let clean = |mut binding: BotBinding| {
            binding.model = binding
                .model
                .map(|model| model.trim().to_string())
                .filter(|model| !model.is_empty());
            binding
        };
        let declared = selected
            .as_ref()
            .and_then(|preset| preset.backend.as_ref())
            .cloned()
            .or_else(|| p.backend.clone())
            .map(clean);
        let binding = self.initial_bot_binding(declared).ok_or_else(|| {
            RpcError::BadParams(
                "CreateBot needs a backend, or a preset that declares one (or a shared bot default on this device)"
                    .into(),
            )
        })?;
        self.check_binding(&binding).await?;
        let name = p
            .name
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| p.bot_id.clone());
        let mut bot = self.new_bot_row(
            p.bot_id.clone(),
            name,
            binding,
            p.conversation_chat_id.clone(),
        );
        if let Some(preset) = selected.as_ref() {
            if let Some(threads) = self.initial_bot_threads(preset.threads.clone()) {
                bot.threads = threads;
            }
            if let Some(tool_profile) = preset.tool_profile.as_ref() {
                bot.tool_profile = tool_profile.clone();
            }
        }
        // Check every binding and resolve every role before making the home or
        // writing the row, so a refused preset leaves nothing half-made.
        let prepared = match selected.as_ref() {
            Some(preset) => Some(self.prepare_preset_for_new_bot(preset, &bot).await?),
            None => None,
        };
        let store = self.bot_store();
        let home = store.ensure_home(&p.bot_id).map_err(failed)?;
        bot.home = Some(home.to_string_lossy().into_owned());
        self.workspace.upsert_bot(&bot).map_err(failed)?;
        // Issue #641: a new bot copies the account's shared role bindings onto
        // itself at birth; the preset's declared roles then overwrite only the
        // roles it names, leaving everything else the bot already carries.
        self.workspace
            .copy_account_role_bindings_to_bot(&bot.id)
            .map_err(failed)?;
        if let Some(prepared) = prepared.as_ref() {
            self.apply_preset_roles(&bot.id, &prepared.roles)?;
        }
        if let Some(chat_id) = p.conversation_chat_id.as_deref() {
            self.attach_conversation(chat_id, &bot)?;
        }
        // The home is the row's, and the row is the first publish: read it
        // back so a client sees exactly what every other device will.
        let created = self.workspace.bot(&p.bot_id).map_err(failed)?;
        RpcReply::value(&created.unwrap_or(bot))
    }

    /// Make `chat_id` the bot's main conversation: a chat row carrying `botId`,
    /// configured with the bot's binding.
    ///
    /// A chat that does not exist yet is not an error and not a promise: the
    /// bot row already names it, and `create_chat_hosted` applies the marker
    /// (and the binding) when the client makes that chat.
    fn attach_conversation(&self, chat_id: &str, bot: &Bot) -> Result<(), RpcError> {
        if self.workspace.chat(chat_id).map_err(failed)?.is_none() {
            return Ok(());
        }
        // (The kind is said outright, not read back from the bot row: this is
        // the chat the row names as its conversation, and a caller that has
        // just written that name must not depend on the order of the two
        // writes — issue #180's review caught a main conversation being
        // stamped `thread` that way.)
        self.workspace
            .set_chat_bot_as(chat_id, &bot.id, zeron_proto::BotChatKind::Chat)
            .map_err(failed)?;
        // The bot row is the source of truth for its conversation's backend: a
        // chat that exists already (made by a client before the bot's row
        // landed, or on another device) is pointed at the same binding, so the
        // next turn there runs what the bot says it runs.
        if !self.sessions.turn_in_flight(chat_id) {
            let config = Self::conversation_config(&self.conversation_binding_for(bot));
            self.workspace
                .set_chat_config(chat_id, &config)
                .map_err(failed)?;
        }
        self.adopt_home_cwd(chat_id, bot)?;
        Ok(())
    }

    /// Point a bot's conversation at its home when it still runs in a
    /// throwaway folder (a scratch folder, or the host's home).
    ///
    /// New conversations are made in the home already; this is the half-created
    /// pair — a chat a client made before the bot's row landed, or one opened on
    /// another device — and it is a repair, not a migration: a conversation
    /// that already has a folder of its own (an old chat's scratch, a project)
    /// keeps it.
    fn adopt_home_cwd(&self, chat_id: &str, bot: &Bot) -> Result<(), RpcError> {
        let Some(chat) = self.workspace.chat(chat_id).map_err(failed)? else {
            return Ok(());
        };
        if chat.space_id.is_some() || self.sessions.turn_in_flight(chat_id) {
            return Ok(());
        }
        let settled = chat
            .cwd
            .as_deref()
            .is_some_and(|cwd| !zeron_proto::projectless::is_projectless_cwd(Some(cwd)));
        if settled {
            return Ok(());
        }
        self.workspace
            .set_chat_cwd(chat_id, &crate::bots::BotStore::home_cwd(&bot.id))
            .map_err(failed)?;
        Ok(())
    }

    /// The bot whose own conversation registered a project, given that project
    /// (ADR 0057, issue #304): the link is part of registration, so a bot can
    /// complete a setup the person asked for without a click in Settings.
    ///
    /// Only that one project, and only onto the registering bot: the link is
    /// still written whole by [`Self::link_bot_project`]'s owner (the person's
    /// app), `LinkBotProject` is still not an agent verb, and a chat that is
    /// not a bot's own conversation (a plain chat, a thread) registers without
    /// a link. An archived bot is not working anywhere, so it links nothing.
    pub(super) fn link_registered_project(
        &self,
        chat_id: &str,
        space_id: &str,
    ) -> Result<(), RpcError> {
        let chat = self.workspace.chat(chat_id).map_err(failed)?;
        let Some(bot_id) = chat.as_ref().and_then(|c| c.bot_id.clone()) else {
            return Ok(());
        };
        let Some(bot) = self.workspace.bot(&bot_id).map_err(failed)? else {
            return Ok(());
        };
        let own_conversation = chat
            .as_ref()
            .is_some_and(|c| c.is_bot_user_chat(bot.conversation_chat_id.as_deref()));
        if bot.is_archived() || !own_conversation || bot.project_link(space_id).is_some() {
            return Ok(());
        }
        let mut projects = bot.projects.clone();
        projects.push(zeron_proto::BotProject {
            space_id: space_id.to_string(),
            role: None,
            linked_at: chrono::Utc::now(),
        });
        self.workspace
            .set_bot_projects(&bot.id, &projects)
            .map_err(failed)?;
        Ok(())
    }

    /// `LinkBotProject {botId, project | projectId | name, role?}` → the bot
    /// row: this bot may start threads in that project's checkout.
    ///
    /// The link is part of the bot's row (written whole, so LWW is the whole
    /// list) and points at an existing project — the checkout, its branch and
    /// its worktrees stay the project's. A project on another device is linked
    /// like any other (the link is a row fact, and the project may move here
    /// later); whether a *thread* can run there is decided at spawn, where the
    /// answer matters. Everything else that cannot work is refused by name: an
    /// unknown or archived bot, a project that does not exist, and one that fits
    /// several.
    pub(super) fn link_bot_project(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            project: Option<String>,
            #[serde(default)]
            project_id: Option<String>,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            role: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self.bot_for_links(&p.bot_id)?;
        let project = self.resolve_project(
            p.project.as_deref().or(p.project_id.as_deref()),
            p.name.as_deref(),
        )?;
        // Idempotent like the rest of the bot surface: a retried link updates
        // the role in place rather than refusing or duplicating, so a dropped
        // reply costs nothing and changing a role needs no unlink first.
        let mut projects = bot.projects.clone();
        let role = Bot::normalized_role(p.role.as_deref());
        match projects.iter_mut().find(|link| link.space_id == project.id) {
            Some(existing) => existing.role = role,
            None => projects.push(zeron_proto::BotProject {
                space_id: project.id.clone(),
                role,
                linked_at: chrono::Utc::now(),
            }),
        }
        self.workspace
            .set_bot_projects(&bot.id, &projects)
            .map_err(failed)?;
        RpcReply::value(&self.workspace.bot(&bot.id).map_err(failed)?)
    }

    /// `UnlinkBotProject {botId, project | projectId | name}` → the bot row.
    /// Threads already running keep the folder they were started in (their row
    /// records it); only the next spawn loses the choice.
    pub(super) fn unlink_bot_project(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            project: Option<String>,
            #[serde(default)]
            project_id: Option<String>,
            #[serde(default)]
            name: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self.bot_for_links(&p.bot_id)?;
        // Unlinking a project the bot no longer has linked (its row was
        // tombstoned while the link stayed, say) is still a legitimate request:
        // resolve the name against the bot's links first, then against the
        // projects, so a caller can always take the link away.
        let key = p
            .project
            .as_deref()
            .or(p.project_id.as_deref())
            .or(p.name.as_deref());
        let linked = self.linked_project(&bot, key, p.name.as_deref())?;
        let remaining: Vec<zeron_proto::BotProject> = bot
            .projects
            .iter()
            .filter(|link| link.space_id != linked.space_id)
            .cloned()
            .collect();
        self.workspace
            .set_bot_projects(&bot.id, &remaining)
            .map_err(failed)?;
        RpcReply::value(&self.workspace.bot(&bot.id).map_err(failed)?)
    }

    /// `ListSharedSkills {}` → `{skills}`: this device's shared skill library
    /// (ADR 0023). Read-only: the library is a plain folder, and adding a skill
    /// to it is an ordinary file write — the engine reads it and never owns it.
    pub(super) fn list_shared_skills(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        let _ = super::parse_params::<serde_json::Map<String, serde_json::Value>>(params)?;
        let library = crate::bot_skills::SkillLibrary::new(self.repos.data_dir());
        let skills = library.list();
        RpcReply::value(&serde_json::json!({
            "root": library.root().to_string_lossy(),
            "skills": skills,
        }))
    }

    /// `SetBotSkills {botId, skills}` → the bot row: the shared skills this bot
    /// may use, written whole (ADR 0023).
    ///
    /// The list is the bot's attachment set, so it is written in one go —
    /// attaching and detaching are the same write, and last writer wins, as the
    /// linked projects do. Every id must be one this device's library holds:
    /// an id that names nothing is refused by name rather than kept as a
    /// promise the run cannot keep. An empty list is a bot with no shared
    /// skill; it never means every skill. The person's (and the bot's) private
    /// skills in the home are files, not attachments, and are not touched.
    pub(super) fn set_bot_skills(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            skills: Vec<String>,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self.bot_for_capabilities(&p.bot_id)?;
        let library = crate::bot_skills::SkillLibrary::new(self.repos.data_dir());
        let mut skills: Vec<String> = Vec::new();
        for id in &p.skills {
            let id = id.trim();
            if !zeron_proto::valid_shared_skill_id(id) {
                return Err(RpcError::BadParams(format!(
                    "{id:?} cannot name a shared skill: one path segment of letters, digits, '-' or '_'"
                )));
            }
            if library.get(id).is_none() {
                return Err(RpcError::Failed(format!(
                    "no shared skill {id:?} on this device: put its SKILL.md in {}",
                    library.dir(id).display()
                )));
            }
            if !skills.iter().any(|kept| kept == id) {
                skills.push(id.to_string());
            }
        }
        self.workspace
            .set_bot_skills(&bot.id, &skills)
            .map_err(failed)?;
        // In place before this answers, so the home and the settings surface
        // agree the moment the person (or Settings) reads back.
        self.sync_bot_skills(&bot.id);
        RpcReply::value(&self.workspace.bot(&bot.id).map_err(failed)?)
    }

    /// `SetBotMcpServers {botId, mcpServers}` → the bot row: the MCP servers
    /// this bot may use, written whole (ADR 0023).
    ///
    /// Ids are what `ListMcpServers` reports plus `plugin-<pluginId>` for a
    /// plugin's native server. A server this device does not have is refused by
    /// name (never kept as a dangling id, never silently dropped). Detaching a
    /// server takes it out of the *next* run of the bot's chats; a turn already
    /// running keeps the tool it started with.
    pub(super) fn set_bot_mcp_servers(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            mcp_servers: Vec<String>,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self.bot_for_capabilities(&p.bot_id)?;
        let known = self.known_mcp_servers();
        let mut servers: Vec<String> = Vec::new();
        for id in &p.mcp_servers {
            let id = id.trim();
            if id.is_empty() {
                return Err(RpcError::BadParams("an MCP server id is not empty".into()));
            }
            if !known.iter().any(|known| known == id) {
                return Err(RpcError::Failed(format!(
                    "no MCP server {id:?} on this device: register it in Settings → MCP first"
                )));
            }
            if !servers.iter().any(|kept| kept == id) {
                servers.push(id.to_string());
            }
        }
        self.workspace
            .set_bot_mcp_servers(&bot.id, &servers)
            .map_err(failed)?;
        RpcReply::value(&self.workspace.bot(&bot.id).map_err(failed)?)
    }

    /// `SetBotToolProfile {botId, profile?, categories?}` (or a whole
    /// `toolProfile` object) → the bot row: which optional zeron MCP tool
    /// categories this bot is offered (issue #659). `profile: "default"`
    /// returns to the core-only surface and clears existing categories;
    /// `profile: "full"` enables every optional category. `categories` alone
    /// sets the whole category list on the default profile (so it narrows a
    /// `full` bot too), and an empty list clears them. Unknown profile or
    /// category words are refused by name so a typo never silently enables
    /// nothing.
    pub(super) fn set_bot_tool_profile(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            profile: Option<String>,
            #[serde(default)]
            categories: Option<Vec<String>>,
            #[serde(default)]
            tool_profile: Option<zeron_proto::BotToolProfile>,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self.bot_for_capabilities(&p.bot_id)?;
        if p.tool_profile.is_some() && (p.profile.is_some() || p.categories.is_some()) {
            return Err(RpcError::BadParams(
                "toolProfile and profile/categories say two forms of the same setting: pass one"
                    .into(),
            ));
        }
        let explicit_profile = match p.profile.as_deref() {
            Some(word) => Some(zeron_proto::ZeronToolProfile::parse(word).ok_or_else(|| {
                RpcError::BadParams(format!(
                    "bot {}: {word:?} is not a zeron tool profile (default or full)",
                    bot.id
                ))
            })?),
            None => None,
        };
        let explicit_categories = match p.categories.as_ref() {
            Some(categories) => {
                let mut parsed = Vec::new();
                for word in categories {
                    let category =
                        zeron_proto::ZeronToolCategory::parse(word).ok_or_else(|| {
                            RpcError::BadParams(format!(
                                "bot {}: {word:?} is not a zeron tool category (plugins, templates or themes)",
                                bot.id
                            ))
                        })?;
                    parsed.push(category);
                }
                Some(parsed)
            }
            None => None,
        };
        let mut profile = match p.tool_profile {
            Some(profile) => profile,
            None => match (explicit_profile, explicit_categories) {
                (None, None) => bot.tool_profile.clone(),
                // An explicit profile replaces the whole profile: `default`
                // must not keep categories left from an earlier opt-in, and
                // `full` already means every category.
                (Some(profile), None) => zeron_proto::BotToolProfile {
                    profile,
                    categories: Vec::new(),
                },
                // Setting the category list by itself selects those categories
                // on the default profile, so it narrows a `full` bot too.
                (None, Some(categories)) => zeron_proto::BotToolProfile {
                    profile: zeron_proto::ZeronToolProfile::Default,
                    categories,
                },
                (Some(profile), Some(categories)) => zeron_proto::BotToolProfile {
                    profile,
                    categories,
                },
            },
        };
        profile.validate().map_err(|error| {
            RpcError::BadParams(format!("bot {}: {error}", bot.id))
        })?;
        profile.normalize();
        self.workspace
            .set_bot_tool_profile(&bot.id, &profile)
            .map_err(failed)?;
        RpcReply::value(&self.workspace.bot(&bot.id).map_err(failed)?)
    }

    /// `SetBotThreadLimits {botId, openPerBot?, maxPerTask?}` → the
    /// bot row: this bot's own thread limits, over this device's (issue #406).
    ///
    /// Written whole, like the capability sets, so two devices editing at once
    /// end on one of their choices. An absent field is *not overridden here*,
    /// which resolves to this device's setting and then to the built-in
    /// default. A value outside its range is refused by name and never
    /// clamped, and there is no zero and no "unlimited".
    pub(super) fn set_bot_thread_limits(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            open_per_bot: Option<u32>,
            #[serde(default)]
            max_per_task: Option<u32>,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self.bot_for_capabilities(&p.bot_id)?;
        let limits = zeron_proto::BotThreadLimits {
            open_per_bot: p.open_per_bot,
            max_per_task: p.max_per_task,
        };
        for (value, range, name) in [
            (
                limits.open_per_bot,
                zeron_proto::OPEN_PER_BOT_RANGE,
                "open threads per bot",
            ),
            (
                limits.max_per_task,
                zeron_proto::MAX_PER_TASK_RANGE,
                "threads per task",
            ),
        ] {
            if let Some(value) = value
                && !range.contains(value)
            {
                return Err(RpcError::BadParams(format!(
                    "bot {}: {name} must be {} and {value} is not",
                    bot.id,
                    range.describe()
                )));
            }
        }
        self.workspace
            .set_bot_thread_limits(&bot.id, &limits)
            .map_err(failed)?;
        RpcReply::value(&self.workspace.bot(&bot.id).map_err(failed)?)
    }

    /// `SetBotSendMode {botId, mode}` → the bot row: what a message sent while
    /// one of this bot's turns runs does (issue #428).
    ///
    /// `mode` is `"queue"`, `"steer"`, or absent/null for *not chosen here*,
    /// which resolves to this device's setting and then to the built-in default
    /// (queue). Any other word is refused by name rather than read as one of
    /// the two, so a typo never silently becomes the default.
    pub(super) fn set_bot_send_mode(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            mode: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self.bot_for_capabilities(&p.bot_id)?;
        let mode = match p.mode.as_deref() {
            None | Some("") => None,
            Some(word) => Some(zeron_proto::SendMode::from_str(word).ok_or_else(|| {
                RpcError::BadParams(format!(
                    "bot {}: {word} is not a send mode (queue or steer)",
                    bot.id
                ))
            })?),
        };
        self.workspace
            .set_bot_send_mode(&bot.id, mode)
            .map_err(failed)?;
        RpcReply::value(&self.workspace.bot(&bot.id).map_err(failed)?)
    }

    /// Every MCP server this device can hand to an agent: the managed external
    /// servers by id (registered, whether or not they are on — an attached but
    /// disabled server is off, and says so in the listing), and each plugin's
    /// native server by the name its run uses (`plugin-<pluginId>`), which is
    /// what its `McpServer` carries.
    pub(super) fn known_mcp_servers(&self) -> Vec<String> {
        let mut known: Vec<String> = Vec::new();
        if let Some(mcp_servers) = self.mcp_servers.as_ref() {
            for server in mcp_servers.snapshot().servers {
                known.push(server.id);
            }
        }
        if let Some(plugins) = self.plugins.as_ref() {
            for server in plugins.native_mcp_servers() {
                known.push(server.name);
            }
        }
        known.sort();
        known.dedup();
        known
    }

    /// Sync a bot's attached shared skills into its home, saying what is not in
    /// place rather than failing the call that changed the row: the row is the
    /// truth, and the next run syncs again.
    fn sync_bot_skills(&self, bot_id: &str) {
        let Ok(Some(bot)) = self.workspace.bot(bot_id) else {
            return;
        };
        let library = crate::bot_skills::SkillLibrary::new(self.repos.data_dir());
        let store = crate::bots::BotStore::new(self.repos.data_dir());
        match crate::bot_skills::sync(&store, &library, &bot) {
            Ok(outcome) if !outcome.is_complete() => tracing::warn!(
                bot = %bot.id,
                missing = ?outcome.missing,
                shadowed = ?outcome.shadowed,
                "skill: some attached skills are not in place"
            ),
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(bot = %bot.id, %error, "skill: could not sync the shared skills")
            }
        }
    }

    /// The bot a capability call edits: unknown and archived are refused by
    /// name, because which skills and servers a bot holds is a decision about a
    /// working bot.
    fn bot_for_capabilities(&self, bot_id: &str) -> Result<Bot, RpcError> {
        let bot = self
            .workspace
            .bot(bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
        if bot.is_archived() {
            return Err(RpcError::Failed(format!(
                "bot {} is archived: its capabilities do not change",
                bot.id
            )));
        }
        Ok(bot)
    }

    /// The bot whose links a call edits, refusing what cannot be edited.
    fn bot_for_links(&self, bot_id: &str) -> Result<Bot, RpcError> {
        let bot = self
            .workspace
            .bot(bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
        if bot.is_archived() {
            return Err(RpcError::Failed(format!(
                "bot {} is archived: its projects do not change",
                bot.id
            )));
        }
        Ok(bot)
    }

    /// The project a link call names: an id, a unique id prefix, else an exact
    /// name — the app's own three spellings, so a person can name a project the
    /// way they see it. Ambiguity is refused rather than guessed.
    pub(super) fn resolve_project(
        &self,
        project: Option<&str>,
        name: Option<&str>,
    ) -> Result<Space, RpcError> {
        let spaces = self.workspace.read_spaces().map_err(failed)?;
        let key = project.map(str::trim).filter(|k| !k.is_empty());
        if let Some(key) = key {
            if let Some(found) = spaces.iter().find(|space| space.id == key) {
                return Ok(found.clone());
            }
            let prefix: Vec<&Space> = spaces
                .iter()
                .filter(|space| space.id.starts_with(key))
                .collect();
            match prefix.as_slice() {
                [one] => return Ok((**one).clone()),
                [] if name.is_none() => {
                    return Err(RpcError::Failed(format!("no such project: {key}")));
                }
                [] => {}
                several => {
                    return Err(RpcError::BadParams(format!(
                        "{key} fits {} projects: {} — name one by its full id",
                        several.len(),
                        several
                            .iter()
                            .map(|space| space.id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
            }
        }
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        let Some(name) = name else {
            return Err(RpcError::BadParams(
                "a link names a project (project, projectId or name)".into(),
            ));
        };
        let named: Vec<&Space> = spaces
            .iter()
            .filter(|space| space.display_name() == name)
            .collect();
        match named.as_slice() {
            [one] => Ok((**one).clone()),
            [] => Err(RpcError::Failed(format!("no such project: {name}"))),
            several => Err(RpcError::BadParams(format!(
                "{name} names {} projects: {} — use the id",
                several.len(),
                several
                    .iter()
                    .map(|space| space.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    /// A project the bot has linked, named the way a link call names it: by id
    /// or prefix, by the project's name, or by the role the bot holds there.
    fn linked_project(
        &self,
        bot: &Bot,
        key: Option<&str>,
        name: Option<&str>,
    ) -> Result<zeron_proto::BotProject, RpcError> {
        let key = key.map(str::trim).filter(|k| !k.is_empty());
        match key {
            Some(key) => {
                if let Some(link) = bot.project_link(key) {
                    return Ok(link.clone());
                }
                let prefix: Vec<&zeron_proto::BotProject> = bot
                    .projects
                    .iter()
                    .filter(|link| link.space_id.starts_with(key))
                    .collect();
                match prefix.as_slice() {
                    [one] => return Ok((*one).clone()),
                    [] => {}
                    several => {
                        return Err(RpcError::BadParams(format!(
                            "{key} fits {} of {}'s projects: {} — name one by its full id",
                            several.len(),
                            bot.id,
                            several
                                .iter()
                                .map(|link| link.space_id.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )));
                    }
                }
            }
            None => {}
        }
        // By name: the project's display name, else what the bot is to it.
        let spaces = self.workspace.read_spaces().map_err(failed)?;
        let wanted = key.or(name.map(str::trim).filter(|n| !n.is_empty()));
        let Some(wanted) = wanted else {
            return Err(RpcError::BadParams(
                "an unlink names a project (project, projectId or name)".into(),
            ));
        };
        let matching: Vec<&zeron_proto::BotProject> = bot
            .projects
            .iter()
            .filter(|link| {
                spaces
                    .iter()
                    .find(|space| space.id == link.space_id)
                    .is_some_and(|space| {
                        space.display_name() == wanted || link.role.as_deref() == Some(wanted)
                    })
            })
            .collect();
        match matching.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(RpcError::Failed(format!(
                "{} is not linked to {wanted}",
                bot.id
            ))),
            several => Err(RpcError::BadParams(format!(
                "{wanted} fits {} of {}'s projects: {} — use the id",
                several.len(),
                bot.id,
                several
                    .iter()
                    .map(|link| link.space_id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    /// `OpenBotConversation {botId}` → `{chatId, created}`: a chat of the bot's
    /// the person can open, **made only if the bot already has one**, and
    /// `created` is now always false (issue #425, Phase 3).
    ///
    /// The method used to make a bot's "main conversation" on first open, which
    /// is the on-demand creation this phase retires: nothing may mint a chat
    /// the person reads except the person asking for one (`NewBotChat`). What
    /// it answers now is the chat a bot row already names — the legacy
    /// `conversationChatId` — so an older client that still calls it gets the
    /// chat it always got, and a bot that never had one is told so by name
    /// rather than given a new one.
    ///
    /// A bot's scheduled work, mail, mentions and thread results no longer
    /// need this at all: they use an existing user-facing chat, and
    /// `message_bot` with no `chat` opens one (issue #699).
    pub(super) fn open_bot_conversation(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self
            .workspace
            .bot(&p.bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", p.bot_id)))?;
        let existing = bot.conversation_chat_id.as_deref().filter(|chat_id| {
            self.workspace
                .chat(chat_id)
                .ok()
                .flatten()
                .is_some_and(|chat| !chat.archived)
        });
        // (A chat that exists still gets the marker and the bot's binding, so a
        // half-created pair from an older client is repaired instead of
        // reported fine — the same idempotence as before.)
        match existing {
            Some(chat_id) => {
                self.attach_conversation(chat_id, &bot)?;
                RpcReply::value(&serde_json::json!({ "chatId": chat_id, "created": false }))
            }
            None => Err(RpcError::Failed(format!(
                "bot {} has no chat to open: open one with NewBotChat (a bot makes no \
                 conversations on demand — issue #425)",
                bot.id
            ))),
        }
    }

    /// `NewBotChat {botId, title?, chatId?}` → `{chatId}`: one more
    /// user-facing chat of `bot` (issue #180).
    ///
    /// The chat belongs to the bot — its `botId`, and [`BotChatKind::Chat`] so
    /// every device can tell it from a worker thread — and runs the bot's own
    /// identity: its binding, its home, its instructions, memory, skills and
    /// MCP servers, exactly as the main conversation does. It has its own
    /// transcript, session and turn order; nothing is shared with the bot's
    /// other chats but the bot itself.
    ///
    /// It is not the bot's "main conversation" — there is no such role since
    /// issue #425's Phase 3 — and it does not move the legacy
    /// `Bot::conversation_chat_id`, which is metadata nothing routes by. Work
    /// that did not come from a more specific chat (automations, mail,
    /// mentions, commitments, thread results) uses an existing user-facing
    /// chat of the bot (the newest one when there is no legacy preference).
    /// The bot's device hosts it, so its turns run where the bot lives.
    ///
    /// Idempotent only when the caller names the id (`chatId`): pressing `+`
    /// twice makes two chats, which is what the control means.
    pub(super) fn new_bot_chat(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            title: Option<String>,
            #[serde(default)]
            chat_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self
            .workspace
            .bot(&p.bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", p.bot_id)))?;
        let chat_id = self.make_bot_chat(&bot, p.title, p.chat_id, None)?;
        RpcReply::value(&serde_json::json!({ "chatId": chat_id }))
    }

    /// `NewBotConversation {title?, chatId?}` → `{chatId, created}`: one more
    /// user-facing, top-level conversation the calling bot opens for itself
    /// (issue #455).
    ///
    /// The bot is the one whose own conversation is calling — the engine
    /// reads it the way `SpawnBotThread` does, never from the caller's word —
    /// so an agent can only ever open a chat as itself, and a chat that is not
    /// a bot's own conversation (a thread it started, a collaboration, a
    /// plain chat, an archived bot's) is refused by name.
    ///
    /// It is `NewBotChat`'s control with the bot as the caller, so the chat is
    /// the same shape: the bot's identity, binding, home and `BotChatKind::Chat`.
    /// There is no count or rate bound (ADR 0086, issue #652): a bot may open
    /// as many conversations as it needs, just as the person's own `+` may. A
    /// named `chatId` is a retry — it is neither created again nor counted.
    ///
    /// The new chat records `createdByChatId`: engine-stamped provenance, so
    /// the person can read which of the bot's chats opened it.
    pub(super) fn new_bot_conversation(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            title: Option<String>,
            #[serde(default)]
            chat_id: Option<String>,
            // A caller may name the bot only as the app does; an agent's is
            // overwritten below with the conversation that is calling.
            #[serde(default)]
            bot_id: Option<String>,
        }
        let mut p: Params = super::parse_params(params)?;
        // The bot is the one this call is running as, read from the calling
        // chat exactly as `SpawnBotThread` reads it: not from an argument, so
        // one bot can never open a conversation as another.
        let creator_chat = super::bot_threads::calling_chat().ok_or_else(|| {
            RpcError::Failed(
                "only a bot's own conversation opens a conversation for itself: an agent \
                 running in a chat the person talks to the bot in, and not a hand-made server"
                    .into(),
            )
        })?;
        let bot_id = self.bot_conversation(&creator_chat)?;
        p.bot_id = Some(bot_id.clone());
        let bot = self
            .workspace
            .bot(&bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
        // A retry naming the chat it made reports that chat rather than making
        // a second one.
        let named = p
            .chat_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .map(str::to_string);
        let created = match named.as_deref() {
            Some(existing) => self.workspace.chat(existing).map_err(failed)?.is_none(),
            None => true,
        };
        let chat_id = self.make_bot_chat(&bot, p.title, named, Some(&creator_chat))?;
        RpcReply::value(&serde_json::json!({ "chatId": chat_id, "created": created }))
    }

    /// Create one more user-facing chat of `bot` (issues #180, #455), or hand
    /// back the one `chat_id` names when it is already such a chat.
    ///
    /// `created_by` is the chat whose bot opened it for itself, when a bot did
    /// (issue #455); a person's `NewBotChat` passes `None`. The id is never
    /// read from a foreign chat as a retry: a named id that is not this bot's
    /// own user-facing chat is refused by name.
    fn make_bot_chat(
        &self,
        bot: &Bot,
        title: Option<String>,
        chat_id: Option<String>,
        created_by: Option<&str>,
    ) -> Result<String, RpcError> {
        if bot.is_archived() {
            return Err(RpcError::Failed(format!(
                "bot {} is archived: it takes no more chats",
                bot.id
            )));
        }
        let chat_id = chat_id.unwrap_or_else(crate::new_id);
        if let Some(existing) = self.workspace.chat(&chat_id).map_err(failed)? {
            // A retry names the chat it made. One that is not this bot's own
            // user-facing chat is not a retry — it is a different chat, and
            // handing it back would say the `+` did something it did not.
            if existing.bot_id.as_deref() != Some(bot.id.as_str())
                || !existing.is_bot_user_chat(bot.conversation_chat_id.as_deref())
            {
                return Err(RpcError::Failed(format!(
                    "chat {chat_id} is not a chat of {}",
                    bot.id
                )));
            }
            return Ok(chat_id);
        }
        if chat_id.starts_with("bot-inbox-") {
            return Err(RpcError::BadParams(format!(
                "chat {chat_id} looks like a retired background inbox id: name another id, or \
                 omit chat to open a new chat"
            )));
        }
        let config = Self::conversation_config(&self.conversation_binding_for(bot));
        self.workspace
            .create_chat_hosted(
                &chat_id,
                None,
                Some(&bot.device_id),
                Some(&bot.device_id),
                Some(config),
                Some(crate::bots::BotStore::home_cwd(&bot.id)),
                None,
                None,
            )
            .map_err(failed)?;
        self.workspace
            .set_chat_bot_as(&chat_id, &bot.id, zeron_proto::BotChatKind::Chat)
            .map_err(failed)?;
        if let Some(creator) = created_by {
            self.workspace
                .set_chat_created_by(&chat_id, Some(creator))
                .map_err(failed)?;
        }
        match title.map(|title| title.trim().to_string()) {
            Some(title) if !title.is_empty() => {
                // A title given as the chat is made is engine-written, not a
                // person's rename: keep it updateable by the auto-titler.
                self.workspace
                    .rename_chat_auto(&chat_id, &title)
                    .map_err(failed)?;
            }
            _ => {
                // Its own name, not the bot's: a chat titled after the bot would
                // read as the bot's main conversation in a tree under it. The
                // engine's placeholder, not a name: the first turn's prompt
                // names the chat like any other, and a person's rename still
                // wins (issue #225). The number is recorded with the name, so a
                // rename to empty puts this chat's own number back (issue #267).
                let number = self.next_bot_chat_number(bot, &chat_id)?;
                self.name_bot_chat_placeholder(bot, &chat_id, number)?;
            }
        }
        Ok(chat_id)
    }

    /// `SetBotInstructions {botId, text}` / `SetBotMemory {botId, text}`: write
    /// the home file, so the next turn starts from it.
    pub(super) fn set_bot_file(
        &self,
        params: serde_json::Value,
        name: &str,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            text: String,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self
            .workspace
            .bot(&p.bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", p.bot_id)))?;
        let path = self
            .bot_store()
            .write_file(&bot.id, name, &p.text)
            .map_err(failed)?;
        RpcReply::value(&serde_json::json!({ "path": path.to_string_lossy() }))
    }

    /// The folder whose index answers a memory query for `id`: the bot whose
    /// home holds the memory, resolved from the subbot policy when `id` names a
    /// subbot (ADR 0046, amendment 2026-12-03).
    ///
    /// A shared subbot that inherits has no single answer — its memory is
    /// whichever bot it is acting for — so asking by the subbot's own id is
    /// refused rather than answered with one bot's knowledge.
    fn memory_folder(&self, id: &str) -> Result<String, RpcError> {
        let id = id.trim();
        if let Some(subbot) = self.workspace.subbot(id).map_err(failed)? {
            return match (subbot.memory, subbot.is_worker(), subbot.scope) {
                (zeron_proto::SubbotMemory::Own, _, _) => Ok(subbot.id),
                (zeron_proto::SubbotMemory::Off, _, _) => Err(keeps_no_memory(subbot.name.trim())),
                (zeron_proto::SubbotMemory::Inherit, true, _) => subbot
                    .owner_bot_id
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {id}"))),
                (zeron_proto::SubbotMemory::Inherit, false, SubbotScope::Own) => subbot
                    .owner_bot_id
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {id}"))),
                (zeron_proto::SubbotMemory::Inherit, false, SubbotScope::Shared) => {
                    Err(RpcError::Failed(format!(
                        "{} remembers with the bot it acts for, and is shared: search as that bot \
                         (its memory is the bot's own)",
                        subbot.name.trim()
                    )))
                }
            };
        }
        // A `worker` is implicit (ADR 0046): with no row of its own, its id is
        // its bot's plus the reserved suffix, and so is its memory.
        let folder_id = match id.strip_suffix(WORKER_ID_SEPARATOR) {
            Some(bot) if !bot.is_empty() => bot.to_string(),
            _ => id.to_string(),
        };
        // The bot named is checked so an unknown id is refused rather than
        // answered with an empty listing.
        if self.workspace.bot(&folder_id).map_err(failed)?.is_none() {
            return Err(RpcError::Failed(format!("no such bot: {id}")));
        }
        Ok(folder_id)
    }

    /// `MemorySearch {botId?, query, limit?}` → `{hits, topics}`: ranked
    /// passages from a bot's `memory/` topic files, and the topic listing the
    /// prompt carries (so an empty folder reads as empty, not as no match).
    ///
    /// The index is swept first, so a file the bot wrote a moment ago (with its
    /// own file tools — the engine does not write memory) is searchable at
    /// once; the watch and the periodic sweep are what keep it current the rest
    /// of the time. A derivative index that is unavailable costs the call, not
    /// the bot's memory: the files are still there to be read and grepped.
    ///
    /// A query with no words is refused like the tool refuses it: FTS5 has
    /// nothing to match, and a forwarded caller must not get the whole store.
    ///
    /// Whose memory answers is the identity's policy, not its folder (ADR 0046,
    /// amendment 2026-12-03): the bot's for a `worker` or an inheriting subbot,
    /// the subbot's own for an `own` one, and none at all for a subbot that
    /// keeps no memory — which is a refusal by name, not an empty listing.
    pub(super) fn memory_search(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
            query: String,
            #[serde(default)]
            limit: Option<u16>,
        }
        let mut p: Params = super::parse_params(params)?;
        // The tool refuses a blank query and so does `MemoryIndex::search`; the
        // RPC is reachable directly (and forwarded), so it says so too instead
        // of running an empty `MATCH` over the caller's files (issue 32).
        if p.query.trim().is_empty() {
            return Err(RpcError::BadParams("memory search needs a query".into()));
        }
        // An agent searches its own memory: whose it is comes from the calling
        // conversation, so a caller cannot read another bot's topics by asking.
        // A run's memory is its subbot policy's, not its folder's (ADR 0046,
        // amendment 2026-12-03) — the worker's is its bot's, a reviewer-type
        // subbot has none.
        if let Some(calling) = super::bot_threads::calling_chat() {
            match self.doc_host.run_memory(&calling) {
                Some(crate::doc_host::RunMemory::Folder(owner)) => p.bot_id = Some(owner),
                Some(crate::doc_host::RunMemory::SpawnCopy(home)) => {
                    return Err(RpcError::Failed(format!(
                        "this thread's memory is a copy taken at spawn ({}): read its `MEMORY.md` \
                         and `memory/` files directly; nothing written there reaches the bot's home",
                        home.display()
                    )));
                }
                Some(crate::doc_host::RunMemory::Off(name)) => {
                    return Err(keeps_no_memory(&name));
                }
                None => p.bot_id = Some(self.bot_conversation(&calling)?),
            }
        }
        let bot_id = p
            .bot_id
            .ok_or_else(|| RpcError::BadParams("memory search needs a botId".into()))?;
        // Which memory the named identity has (ADR 0046, amendment 2026-12-03):
        // its policy decides, not its folder, so a `worker` reads its bot's, an
        // `own` subbot its own, and a subbot that keeps none is answered by
        // name instead of with its parent's knowledge.
        let folder_id = self.memory_folder(&bot_id)?;
        let Some(index) = self.doc_host.memory_index() else {
            return Err(RpcError::Failed(
                "this engine has no bot memory index; read the bot's memory/ files directly".into(),
            ));
        };
        // Files are the truth: look at them before answering, so the answer is
        // never older than the folder by more than the stat it cost.
        if let Err(error) = index.sync() {
            return Err(RpcError::Failed(format!("memory index: {error}")));
        }
        let hits = index
            .search(
                Some(&crate::bots::home_dir_name(&folder_id)),
                &p.query,
                p.limit.map(usize::from),
            )
            .map_err(failed)?;
        // The listing goes with the hits: a bot that has not written a topic
        // yet should hear that the folder is empty, not that nothing matched.
        let topics = index.topics(&folder_id).unwrap_or_default();
        RpcReply::value(&serde_json::json!({ "hits": hits, "topics": topics }))
    }

    /// `SetBotThreads {botId, model?, clearModel?, readOnly?}` → the bot row:
    /// the model binding and read-only capability a bot's threads run with
    /// when they run as the bot itself (issue #639). `model` replaces the
    /// thread binding (checked exactly as a bot's own), `clearModel` hands it
    /// back to the bot's binding, and `readOnly` sets the capability flag.
    pub(super) async fn set_bot_threads(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            model: Option<BotBinding>,
            #[serde(default)]
            clear_model: bool,
            #[serde(default)]
            read_only: Option<bool>,
        }
        let p: Params = super::parse_params(params)?;
        let bot = self
            .workspace
            .bot(&p.bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", p.bot_id)))?;
        if p.model.is_some() && p.clear_model {
            return Err(RpcError::BadParams(
                "model and clearModel say two things: name the model, or take it away, not both"
                    .into(),
            ));
        }
        if let Some(model) = p.model.as_ref() {
            self.check_binding(model).await?;
        }
        let mut threads = bot.threads.clone();
        if let Some(model) = p.model {
            threads.model = Some(model);
        } else if p.clear_model {
            threads.model = None;
        }
        if let Some(read_only) = p.read_only {
            threads.read_only = read_only;
        }
        self.workspace
            .set_bot_threads(&bot.id, &threads)
            .map_err(failed)?;
        RpcReply::value(&self.workspace.bot(&bot.id).map_err(failed)?)
    }

    /// `SetBotDecisionModel {botId, model?, clearModel?}` → the bot row: the
    /// dedicated model a bot's workflow judged stages run on. A model is
    /// checked exactly as a bot's own; `clearModel` returns the stage to the
    /// decision-role/reviewer resolution. Unlike the bot's ordinary binding,
    /// changing it touches no chat row — it is read when a decision thread is
    /// opened.
    pub(super) async fn set_bot_decision_model(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            model: Option<BotBinding>,
            #[serde(default)]
            clear_model: bool,
        }
        let p: Params = super::parse_params(params)?;
        if p.model.is_some() && p.clear_model {
            return Err(RpcError::BadParams(
                "model and clearModel say two things: name the model, or take it away, not both"
                    .into(),
            ));
        }
        let bot = self
            .workspace
            .bot(&p.bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", p.bot_id)))?;
        if let Some(model) = p.model.as_ref() {
            self.check_binding(model).await?;
        }
        let model = match (&p.model, p.clear_model) {
            (Some(model), _) => Some(model),
            (None, true) => None,
            (None, false) => bot.decision_model.as_ref(),
        };
        self.workspace
            .set_bot_decision_model(&bot.id, model)
            .map_err(failed)?;
        RpcReply::value(&self.workspace.bot(&bot.id).map_err(failed)?)
    }

    /// `SetBotTitleModel {botId, model?, clearModel?}` → the bot row: the
    /// harness/model this bot's automatic chat titles use. A model is checked
    /// exactly as a bot's own; `clearModel` returns the bot to the device's
    /// title settings, then Auto.
    pub(super) async fn set_bot_title_model(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            #[serde(default)]
            model: Option<BotBinding>,
            #[serde(default)]
            clear_model: bool,
        }
        let p: Params = super::parse_params(params)?;
        if p.model.is_some() && p.clear_model {
            return Err(RpcError::BadParams(
                "model and clearModel say two things: name the model, or take it away, not both"
                    .into(),
            ));
        }
        let bot = self
            .workspace
            .bot(&p.bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", p.bot_id)))?;
        if let Some(model) = p.model.as_ref() {
            self.check_binding(model).await?;
        }
        let model = match (&p.model, p.clear_model) {
            (Some(model), _) => Some(model),
            (None, true) => None,
            (None, false) => bot.title_model.as_ref(),
        };
        self.workspace
            .set_bot_title_model(&bot.id, model)
            .map_err(failed)?;
        RpcReply::value(&self.workspace.bot(&bot.id).map_err(failed)?)
    }

    /// `SetBotBinding {botId, backend}`: pin (or clear) the model and effort a
    /// bot runs with, refusing anything the backend does not declare.
    pub(super) async fn set_bot_binding(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            backend: BotBinding,
        }
        let p: Params = super::parse_params(params)?;
        // The app's composer picker writes through this for any bot; an agent
        // may only for the settings bot's own conversation, where changing a
        // bot's model is the job (`configure-model`). Without the gate a bot's
        // token could repoint any binding, its own included.
        self.settings_writer()?;
        let bot = self
            .workspace
            .bot(&p.bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", p.bot_id)))?;
        self.check_binding(&p.backend).await?;
        self.workspace
            .set_bot_backend(&bot.id, &p.backend)
            .map_err(failed)?;
        let bot = self.workspace.bot(&bot.id).map_err(failed)?.unwrap_or(bot);
        // The bot's conversation runs the bot's backend: a change lands on the
        // chat rows too, so the next turn in any of them is the new one. Every
        // chat the person talks to the bot in inherits its binding — its main
        // conversation and the additional ones alike (issue #180). Since issue
        // #641 the shared default is not re-applied; the row carries exactly
        // the bot's own binding.
        let config = Self::conversation_config(&self.conversation_binding_for(&bot));
        for chat_id in self.bot_user_chat_ids(&bot)? {
            if self.sessions.turn_in_flight(&chat_id) {
                continue;
            }
            self.workspace
                .set_chat_config(&chat_id, &config)
                .map_err(failed)?;
        }
        let updated = self.workspace.bot(&bot.id).map_err(failed)?;
        RpcReply::value(&updated)
    }

    /// The ids of the chats the person talks to `bot` in, as they exist on this
    /// device: its main conversation and any additional chat made under it.
    /// Execution threads the bot started are not among them.
    pub(super) fn bot_user_chat_ids(&self, bot: &Bot) -> Result<Vec<String>, RpcError> {
        Ok(self
            .workspace
            .read_chats()
            .map_err(failed)?
            .into_iter()
            .filter(|chat| chat.is_bot_user_chat_of(bot))
            .map(|chat| chat.id)
            .collect())
    }

    /// The bot's own chats in the order it made them: its conversation first,
    /// then the additional chats it was given.
    ///
    /// A chat's place among them is its number ("Ada 2", issue #225), so the
    /// order has to be the order they were made in. A row keeps `createdAt` to
    /// the millisecond and its id is a random UUID, so two rows made in the same
    /// instant have no order of their own: the conversation, always the bot's
    /// first chat, is put first by the rule rather than left to that tie (a tie
    /// used to let an additional chat sort ahead of the conversation it was made
    /// after), and a chat made from here on records the number it was made with
    /// instead of being placed by one (issue #267).
    fn bot_chats_in_order(&self, bot: &Bot) -> Result<Vec<Chat>, RpcError> {
        let mut chats: Vec<Chat> = self
            .workspace
            .read_chats()
            .map_err(failed)?
            .into_iter()
            .filter(|chat| chat.is_bot_user_chat_of(bot))
            .collect();
        // (`read_chats` sorts by id; a chat's place is where it was made.)
        let conversation = bot.conversation_chat_id.as_deref();
        chats.sort_by(|a, b| {
            (conversation != Some(a.id.as_str()))
                .cmp(&(conversation != Some(b.id.as_str())))
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(chats)
    }

    /// The number the bot's next chat is made with: one past the highest the
    /// bot's chats carry, so no two chats read the same number and a deleted
    /// chat's number is not handed on to a new one (issue #267). A row written
    /// before numbers were recorded carries its place instead.
    fn next_bot_chat_number(&self, bot: &Bot, chat_id: &str) -> Result<u32, RpcError> {
        let highest = self
            .bot_chats_in_order(bot)?
            .into_iter()
            // (The chat being named is already a row; it takes no place yet, and
            // must not shift the places the others fall back to.)
            .filter(|chat| chat.id != chat_id)
            .enumerate()
            .map(|(place, chat)| chat.bot_chat_number.unwrap_or(place as u32 + 1))
            .max()
            .unwrap_or(0);
        Ok(highest + 1)
    }

    /// The number a bot's chat carries: the one it was made with, or its place
    /// among the bot's chats for a row written before numbers were recorded.
    /// That fallback place is recorded as the chat's number, so the next clear
    /// finds the same number even if the bot's chats have moved since.
    fn bot_chat_number(&self, bot: &Bot, chat_id: &str) -> Result<u32, RpcError> {
        let chats = self.bot_chats_in_order(bot)?;
        let Some(place) = chats.iter().position(|chat| chat.id == chat_id) else {
            return Ok(chats.len() as u32);
        };
        if let Some(number) = chats[place].bot_chat_number {
            return Ok(number);
        }
        let number = place as u32 + 1;
        self.workspace
            .set_chat_bot_number(chat_id, number)
            .map_err(failed)?;
        Ok(number)
    }

    /// Give a bot's additional chat its engine placeholder — the bot's name and
    /// the chat's number ("Ada 2", issue #225) — and record that number on the
    /// row.
    ///
    /// The number is the one the chat was made with (issue #267): `NewBotChat`
    /// passes the number it made the chat with, and a rename to empty passes
    /// the number the row carries, so clearing an older chat cannot take a
    /// newer chat's number: the count the bot has now is not this chat's place.
    /// The placeholder carries `titleAuto`, so the auto-titler may replace it
    /// once the chat has content, exactly as for a chat just made (ADR 0049).
    fn name_bot_chat_placeholder(
        &self,
        bot: &Bot,
        chat_id: &str,
        number: u32,
    ) -> Result<bool, RpcError> {
        self.workspace
            .set_chat_bot_number(chat_id, number)
            .map_err(failed)?;
        self.workspace
            .rename_chat_auto(chat_id, &format!("{} {}", bot.name, number))
            .map_err(failed)
    }

    /// `RenameChat {chatId, title}` with a blank title: a person renamed the
    /// chat to empty, which is no name rather than a name of nothing (issue
    /// #267). The chat falls back to the name the engine generates for it. A
    /// bot's additional chat takes its placeholder back ("Ada 2"), the number
    /// it was made with, just as the `+` named it (issue #225) and the
    /// auto-titler may name it again once the chat has content; every other
    /// chat is left with no title at all, which the app reads as its own word
    /// for an untitled chat and the auto-titler replaces from the chat's
    /// content on its next turn.
    ///
    /// A bot's main conversation is the bot's row, never a row under it, so it
    /// is left untitled like any other chat rather than named after the bot.
    pub(super) fn clear_chat_title(&self, chat_id: &str) -> Result<bool, RpcError> {
        let Some(chat) = self.workspace.chat(chat_id).map_err(failed)? else {
            return Ok(false);
        };
        let placeholder_of = chat
            .bot_id
            .as_deref()
            .and_then(|id| self.workspace.bot(id).ok().flatten())
            .filter(|bot| {
                chat.is_bot_user_chat_of(bot)
                    && bot.conversation_chat_id.as_deref() != Some(chat.id.as_str())
            });
        let Some(bot) = placeholder_of else {
            return self.workspace.clear_chat_title(chat_id).map_err(failed);
        };
        let number = self.bot_chat_number(&bot, chat_id)?;
        self.name_bot_chat_placeholder(&bot, chat_id, number)
    }

    /// `RenameBot {botId, name}` → the row as it now reads.
    pub(super) fn rename_bot(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            name: String,
        }
        let p: Params = super::parse_params(params)?;
        // The settings bot's own conversation may rename a bot as the app
        // does (design 3.9); no other agent reaches another bot's row.
        self.settings_writer()?;
        let name = p.name.trim();
        if name.is_empty() {
            return Err(RpcError::BadParams("a bot needs a name".into()));
        }
        if !self.workspace.rename_bot(&p.bot_id, name).map_err(failed)? {
            return Err(RpcError::Failed(format!("no such bot: {}", p.bot_id)));
        }
        RpcReply::value(&self.workspace.bot(&p.bot_id).map_err(failed)?)
    }

    /// `SetBotArchived {botId, archived}` → the row as it now reads.
    pub(super) fn set_bot_archived(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            archived: bool,
        }
        let p: Params = super::parse_params(params)?;
        if !self
            .workspace
            .set_bot_archived(&p.bot_id, p.archived)
            .map_err(failed)?
        {
            return Err(RpcError::Failed(format!("no such bot: {}", p.bot_id)));
        }
        RpcReply::value(&self.workspace.bot(&p.bot_id).map_err(failed)?)
    }

    /// `WakeBot {botId, text, chatId?, label?}` → `{turnId, chatId}`: queue a
    /// turn for the bot's chat and let the queue deliver it.
    ///
    /// Written down before this answers (`bot-turns.json`), so a turn queued
    /// while the engine is going down is delivered by the next one; delivered
    /// exactly once (its id is the doc message id); deferred while the chat is
    /// busy rather than dropped. The label is why the bot is woken — a message
    /// from another bot, a thread's result, a mention, or the watchdog's owed
    /// promise — and it rides the message, so the bot reads it in context and
    /// the transcript shows what the person would want to know anyway.
    pub(super) fn wake_bot(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
            text: String,
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            label: Option<WakeLabel>,
        }
        // The wire names the reason in one word plus who it is about; the
        // engine's `TurnLabel` is the same set, spelled for the transcript.
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct WakeLabel {
            kind: String,
            #[serde(default)]
            from: Option<String>,
            #[serde(default)]
            about: Option<String>,
            #[serde(default)]
            chat: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        if p.text.trim().is_empty() {
            return Err(RpcError::BadParams("a wake needs text".into()));
        }
        let bot = self
            .workspace
            .bot(&p.bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", p.bot_id)))?;
        if bot.is_archived() {
            return Err(RpcError::Failed(format!(
                "bot {} is archived: it takes no turns",
                bot.id
            )));
        }
        let Some(turns) = self.doc_host.bot_turns() else {
            return Err(RpcError::Failed("the turn queue is not wired here".into()));
        };
        // Where the turn lands: the chat the caller named, else an existing
        // chat the person already reads the bot in — a wake opens no chat on
        // its own (issue #699).
        let chat_id = match p.chat_id {
            Some(chat_id) => chat_id,
            None => match crate::bots::addressed_chat(&self.workspace, &bot) {
                Ok(Some(chat_id)) => chat_id,
                Ok(None) => {
                    return Err(RpcError::Failed(format!(
                        "bot {} has no chat to be woken in: open one with NewBotChat first",
                        bot.id
                    )));
                }
                Err(error) => {
                    return Err(RpcError::Failed(format!(
                        "bot {} has no chat to be woken in: {error}",
                        bot.id
                    )));
                }
            },
        };
        let chat = self
            .workspace
            .chat(&chat_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such chat: {chat_id}")))?;
        if chat.bot_id.as_deref() != Some(bot.id.as_str()) {
            // A turn handed to a chat that is not the bot's would run as an
            // ordinary chat: no identity, no memory — the turn would answer as
            // nobody. Refused rather than silently mis-delivered.
            return Err(RpcError::Failed(format!(
                "chat {chat_id} is not {}'s conversation",
                bot.id
            )));
        }
        if chat.device_id != self.doc_host.device_id() {
            // The queue is this device's file, and only the chat's host can
            // start its turns: a turn queued here would wait forever.
            return Err(RpcError::Failed(format!(
                "chat {chat_id} runs on {} — wake it there",
                chat.device_id
            )));
        }
        let label = match p.label {
            None => TurnLabel::Mention { chat: None },
            Some(label) => match label.kind.as_str() {
                "message" => TurnLabel::Message {
                    from: label.from.unwrap_or_else(|| "another bot".into()),
                },
                "result" => TurnLabel::Result {
                    about: label.about.unwrap_or_else(|| "a thread you started".into()),
                },
                "mention" => TurnLabel::Mention { chat: label.chat },
                "owed" => TurnLabel::Owed,
                other => {
                    return Err(RpcError::BadParams(format!(
                        "no such turn label: {other} (expected message, result, mention or owed)"
                    )));
                }
            },
        };
        let turn = turns.enqueue(crate::bot_turns::NewTurn {
            bot_id: bot.id.clone(),
            chat_id: chat_id.clone(),
            label,
            body: p.text,
            reply_to: None,
            expectation_id: None,
        });
        RpcReply::value(&serde_json::json!({ "turnId": turn.id, "chatId": chat_id }))
    }

    /// `ListBotTurns {botId?}` → `{turns}`: what the queue still owes, oldest
    /// first — queued while the engine was down, waiting for a busy chat, or
    /// left claimed by a crash.
    pub(super) fn list_bot_turns(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let Some(turns) = self.doc_host.bot_turns() else {
            return Err(RpcError::Failed("the turn queue is not wired here".into()));
        };
        let waiting: Vec<crate::bot_turns::Turn> = turns
            .pending()
            .into_iter()
            .filter(|turn| p.bot_id.as_deref().is_none_or(|id| id == turn.bot_id))
            .collect();
        RpcReply::value(&serde_json::json!({ "turns": waiting }))
    }

    /// `ListBots {includeBackend?}` → `{bots}`: who an agent may write to. The id
    /// (the address), the name (how it is spoken of), whether it is archived (an
    /// archived bot takes no turns), and the device its turns run on (mail
    /// reaches one whose home is here). Deliberately not the home paths or the
    /// backend unless `includeBackend` asks: a sender needs an address, not the
    /// bot's insides, while the settings bot's light model listing asks for
    /// `backend` and `pinned` (issue #611).
    pub(super) fn list_bots(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            include_backend: bool,
        }
        let p: Params = super::parse_params(params)?;
        let mut bots = self.workspace.read_bots().map_err(failed)?;
        // Stable order: an agent that lists twice sees the same list.
        bots.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        let bots: Vec<serde_json::Value> = bots
            .iter()
            .map(|bot| {
                let mut row = serde_json::json!({
                    "id": bot.id,
                    "name": bot.name,
                    "archived": bot.is_archived(),
                    "deviceId": bot.device_id,
                    "local": bot.device_id == self.doc_host.device_id(),
                });
                if p.include_backend {
                    let pinned = bot
                        .backend
                        .model
                        .as_deref()
                        .is_some_and(|model| !model.trim().is_empty());
                    row["backend"] = serde_json::json!(bot.backend);
                    row["pinned"] = serde_json::json!(pinned);
                }
                row
            })
            .collect();
        RpcReply::value(&serde_json::json!({ "bots": bots }))
    }

    /// The Dashboard-script store, watched (idempotently): the watch is what
    /// makes a rewritten `dashboard.luau` reach the Dashboard showing it.
    fn bot_dashboards(&self) -> crate::bot_dashboards::BotDashboards {
        self.bot_dashboards.watch();
        self.bot_dashboards.clone()
    }

    /// `GetBotDashboard {botId}` → `{dashboard}`: one bot's own Dashboard
    /// script (issue #425, Phase 2), as [`crate::bot_dashboards`] reads it.
    ///
    /// The file lives in the bot's home on the device that holds it, so an
    /// app showing the Dashboard from another device sends `targetDeviceId`
    /// and gets the file from there — the same bytes whichever device draws
    /// it. A bot this profile does not know is refused by name; a bot with no
    /// file is `state: "missing"`, which is not an error.
    pub(super) fn get_bot_dashboard(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
        }
        let p: Params = super::parse_params(params)?;
        RpcReply::value(&serde_json::json!({ "dashboard": self.dashboard_of(&p.bot_id)? }))
    }

    /// `ListBotDashboards {botIds?}` → `{dashboards}`: every bot's script, or
    /// the named ones.
    pub(super) fn list_bot_dashboards(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_ids: Option<Vec<String>>,
        }
        let p: Params = super::parse_params(params)?;
        let store = self.bot_dashboards();
        let mut bots = self.workspace.read_bots().map_err(failed)?;
        if let Some(named) = p.bot_ids {
            bots.retain(|bot| named.iter().any(|id| id == &bot.id));
        }
        bots.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        RpcReply::value(&serde_json::json!({ "dashboards": store.read_all(bots.iter()) }))
    }

    /// `WatchBotDashboard {botId}` → the bot's script, current value first,
    /// then a frame whenever its file changed (the Dashboard's hot reload).
    pub(super) fn watch_bot_dashboard(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
        }
        let p: Params = super::parse_params(params)?;
        // (Refused now rather than as an empty stream: a watcher of a bot that
        // is not here would wait forever for a file nothing would write.)
        let first = self.dashboard_of(&p.bot_id)?;
        let store = self.bot_dashboards();
        let changed = store.changed();
        let bot_id = p.bot_id.clone();
        let engine = self.clone();
        Ok(RpcReply::Stream(Box::pin(futures::stream::unfold(
            (first, changed, false),
            move |(first, mut changed, emitted)| {
                let (bot_id, store, engine) = (bot_id.clone(), store.clone(), engine.clone());
                async move {
                    if emitted {
                        changed.changed().await.ok()?;
                    }
                    let frame = if emitted {
                        engine
                            .dashboard_of(&bot_id)
                            .unwrap_or_else(|_| first.clone())
                    } else {
                        first.clone()
                    };
                    let _ = &store;
                    Some((
                        serde_json::json!({ "dashboard": frame }),
                        (first, changed, true),
                    ))
                }
            },
        ))))
    }

    /// One bot's Dashboard script, refused by name for a bot this profile has
    /// no row of.
    fn dashboard_of(&self, bot_id: &str) -> Result<crate::bot_dashboards::BotDashboard, RpcError> {
        let Some(bot) = self.workspace.bot(bot_id).map_err(failed)? else {
            return Err(RpcError::Failed(format!(
                "no bot `{bot_id}` in this profile"
            )));
        };
        Ok(self.bot_dashboards.of(&bot))
    }

    /// `MessageBot {bot?, botId?, name?, chat?, chatId?, text, fromChatId?}` →
    /// `{turnId, botId, chatId}`: a bot writes to another bot, in its own
    /// words.
    ///
    /// The sender is the calling chat when an agent asks (its `zeron mcp`
    /// server names it, and the engine vouches for that name), or, for this
    /// device's app, `fromChatId`. Either way it must be a bot's own
    /// conversation: a chat that is nobody's bot has no identity to sign with
    /// and no conversation for an answer to come back to.
    ///
    /// Delivery is the turn queue's ([`crate::bot_turns`]): this writes the row
    /// and answers, so the sender carries on and is answered later, as a
    /// `[reply from …]` turn — never blocking, never waiting.
    ///
    /// Where it lands (issues #470, #699): one bot delegating to one bot is a
    /// chat of that bot's, not a collaboration thread and not a hidden
    /// background chat. With no `chat` named, a non-reply message opens a new
    /// user-facing chat of the recipient and returns its `chatId`; the caller
    /// passes that id back on follow-ups. A named `chat`/`chatId` uses one of
    /// the recipient's user-facing chats (`createChat` makes it). An answer
    /// (`reply: true`) goes back to the chat the question was asked in, and an
    /// expectationless reply falls back to the durable pair record; a reply
    /// creates no chat.
    pub(super) fn message_bot(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot: Option<String>,
            #[serde(default)]
            bot_id: Option<String>,
            #[serde(default)]
            name: Option<String>,
            text: String,
            /// The sender is answering a message it was given, so the turn
            /// reads `[reply from …]` rather than `[message from …]`.
            #[serde(default)]
            reply: bool,
            /// This message needs an answer: a durable expectation is opened
            /// on it, and the recipient's turn says how to close it (issue
            /// #79). Opt-in, so loose FYI mail obliges nobody.
            #[serde(default)]
            expects_reply: bool,
            /// When answering, the expectation the asking turn named: it closes
            /// exactly that wait. Without it, a reply closes the one open wait
            /// between the two conversations, when there is exactly one.
            #[serde(default)]
            expectation_id: Option<String>,
            #[serde(default)]
            from_chat_id: Option<String>,
            /// The recipient's chat this lands in (issue #470): one of its
            /// user-facing chats. Omitted, a non-reply message opens a new
            /// user-facing chat of the recipient (issue #699); a reply routes
            /// to the chat the question came from.
            #[serde(default)]
            chat: Option<String>,
            #[serde(default)]
            chat_id: Option<String>,
            /// Make the named chat when it is not there (issue #470): a
            /// delegating bot's first message to a bot it has not written to
            /// yet. Only ever a chat of the recipient, made the way `NewBotChat`
            /// makes one, and only with `chat`/`chatId` naming it — nothing is
            /// made on a guess.
            #[serde(default)]
            create_chat: bool,
        }
        let p: Params = super::parse_params(params)?;
        if p.text.trim().is_empty() {
            return Err(RpcError::BadParams("a message needs text".into()));
        }
        if p.expectation_id.is_some() && !p.reply {
            return Err(RpcError::BadParams(
                "expectationId names the wait an answer closes: pass reply: true with it".into(),
            ));
        }
        if p.expects_reply && p.reply {
            return Err(RpcError::BadParams(
                "a reply answers a wait; it cannot ask for one (`expectsReply` is for the \
                 question)"
                    .into(),
            ));
        }
        let named_chat = p
            .chat
            .as_deref()
            .or(p.chat_id.as_deref())
            .map(str::trim)
            .filter(|chat| !chat.is_empty())
            .map(str::to_string);
        if p.create_chat && named_chat.is_none() {
            return Err(RpcError::BadParams(
                "createChat makes the chat it names: pass chat (or chatId) with it".into(),
            ));
        }
        let sender_chat = match zeron_rpc::caller() {
            zeron_rpc::Caller::Agent { chat: Some(chat) } => chat,
            zeron_rpc::Caller::Agent { chat: None } => {
                return Err(RpcError::Failed(
                    "only a bot writing from its own conversation sends a bot message".into(),
                ));
            }
            _ => p.from_chat_id.clone().ok_or_else(|| {
                RpcError::BadParams(
                    "fromChatId names the bot's conversation that is writing".into(),
                )
            })?,
        };
        let Some(turns) = self.doc_host.bot_turns() else {
            return Err(RpcError::Failed("the turn queue is not wired here".into()));
        };
        let sender_chat_row = self.workspace.chat(&sender_chat).map_err(failed)?;
        let sender = match sender_chat_row.as_ref().filter(|chat| chat.is_explicit_room()) {
            Some(room) => super::bot_threads::calling_bot()
                .and_then(|id| self.workspace.bot(&id).map_err(failed).ok().flatten())
                .filter(|bot| room.is_active_participant(&bot.id))
                .or_else(|| {
                    self.doc_host
                        .run_speaker(&room.id)
                        .filter(|bot| room.is_active_participant(&bot.id))
                })
                .ok_or_else(|| {
                    RpcError::Failed(format!(
                        "no bot's turn is active in room {sender_chat}: mention a participant or call from the bot's own conversation"
                    ))
                })?,
            None => self.bot_of_conversation(&sender_chat)?,
        };
        let sender_name = display_name(&sender);
        let target = self.resolve_bot(p.bot.as_deref(), p.bot_id.as_deref(), p.name.as_deref())?;
        if target.id == sender.id {
            return Err(RpcError::Failed("a bot cannot message itself".into()));
        }
        if target.is_archived() {
            return Err(RpcError::Failed(format!(
                "bot {} is archived: it takes no turns",
                target.id
            )));
        }
        // A room holding both bots is where a message between them belongs
        // (issue #917, Unit 2): one attempt writes the sender's words into the
        // room's transcript and wakes the recipient there — no BotMail mirror,
        // no turn in another chat, and a reply is just the next utterance in
        // the same room.
        let room_id = {
            let mut found = sender_chat_row
                .as_ref()
                .filter(|chat| {
                    !chat.archived
                        && chat.is_explicit_room()
                        && chat.is_active_participant(&sender.id)
                        && chat.is_active_participant(&target.id)
                })
                .map(|chat| chat.id.clone());
            if found.is_none() {
                found = self
                    .workspace
                    .read_chats()
                    .map_err(failed)?
                    .into_iter()
                    .find(|chat| {
                        !chat.archived
                            && chat.is_explicit_room()
                            && chat.is_active_participant(&sender.id)
                            && chat.is_active_participant(&target.id)
                    })
                    .map(|chat| chat.id);
            }
            found
        };
        if let Some(room_id) = room_id {
            let room = self
                .workspace
                .chat(&room_id)
                .map_err(failed)?
                .ok_or_else(|| RpcError::Failed(format!("no such room: {room_id}")))?;
            if room.device_id != self.doc_host.device_id() {
                return Err(RpcError::Failed(format!(
                    "room {room_id} is hosted on {}, not this device",
                    room.device_id
                )));
            }
            let message_id = format!("room-msg-{}", crate::new_id());
            let expectations = self.doc_host.reply_expectations();
            if p.expects_reply && expectations.is_none() {
                return Err(RpcError::Failed(
                    "the reply-expectation ledger is not wired here".into(),
                ));
            }
            let wait = if p.reply {
                self.reply_wait(p.expectation_id.as_deref(), &room_id, &target.id)?
            } else {
                None
            };
            let expectation_id = if p.expects_reply {
                expectations.as_ref().map(|store| store.next_id())
            } else {
                None
            };
            let handle = self.doc_host.open(&room_id).map_err(failed)?;
            let now = chrono::Utc::now();
            let already = handle
                .doc()
                .read_entries_shared()
                .is_ok_and(|entries| entries.iter().any(|entry| entry.id == message_id));
            if !already {
                let entry = zeron_doc::SessionMessageEntry {
                    answers: None,
                    speaker_bot_id: Some(sender.id.clone()),
                    reply_to: None,
                    id: message_id.clone(),
                    role: zeron_doc::MessageRole::Assistant,
                    parts: vec![zeron_doc::MessagePart::Text {
                        id: format!("{message_id}-text"),
                        text: p.text.clone(),
                    }],
                    created_at: now.timestamp_millis(),
                    device_id: self.doc_host.device_id().to_owned(),
                    status: Some(zeron_doc::MessageStatus::Complete),
                    continuation_of: None,
                    duration_ms: None,
                };
                handle.doc().push_message(&entry).map_err(|error| {
                    RpcError::Failed(format!("room message could not be written: {error}"))
                })?;
                handle.publish_messages();
                self.workspace.note_message(&room.id, &p.text);
                crate::unread::note_unread(&self.doc_host, &self.workspace, &room.id);
            }
            let mut turn_id = message_id.clone();
            if !p.reply {
                let label = if p.reply {
                    zeron_proto::TurnLabel::Reply {
                        from: sender_name.clone(),
                    }
                } else {
                    zeron_proto::TurnLabel::Message {
                        from: sender_name.clone(),
                    }
                };
                let turn = turns.enqueue(crate::bot_turns::NewTurn::plain(
                    target.id.clone(),
                    room.id.clone(),
                    label,
                    p.text.clone(),
                ));
                turn_id = turn.id.clone();
            }
            let mut opened = None;
            let mut answered = None;
            let mut already_closed = false;
            if let (Some(store), Some(id)) = (expectations.as_ref(), expectation_id.clone()) {
                let subject = p.text.clone();
                match store.create_with_id(
                    id,
                    crate::reply_expectations::NewExpectation {
                        sender_bot_id: sender.id.clone(),
                        sender_chat_id: room.id.clone(),
                        recipient_bot_id: target.id.clone(),
                        recipient_chat_id: room.id.clone(),
                        message_turn_id: turn_id.clone(),
                        subject,
                    },
                    chrono::Utc::now(),
                ) {
                    Ok((row, _)) => opened = Some(row.id),
                    Err(error) => tracing::error!(%error, turn = %turn_id,
                        "a reply expectation couldn't be written; the message still goes"),
                }
            }
            if let (Some(store), Some(row)) = (expectations.as_ref(), wait.as_ref()) {
                match store.close(
                    &row.id,
                    zeron_proto::reply_expectation::ReplyResolution::Answered,
                    None,
                    Some(turn_id.clone()),
                    chrono::Utc::now(),
                ) {
                    Ok(closed) => {
                        already_closed = !closed.changed();
                        answered = Some(closed.row().id.clone());
                    }
                    Err(error) => tracing::warn!(%error, expectation = %row.id,
                        "an answer could not close its reply expectation"),
                }
            }
            return RpcReply::value(&serde_json::json!({
                "turnId": turn_id,
                "botId": target.id,
                "chatId": room.id,
                "expectationId": opened.or_else(|| answered.clone()),
                "expectationClosed": answered,
                "alreadyClosed": already_closed,
            }));
        }
        // A question that expects an answer reserves its wait's id first: the
        // turn carries it, and the ledger row is written under it with the turn
        // as the correlation (issue #79).
        let expectations = self.doc_host.reply_expectations();
        if p.expects_reply && expectations.is_none() {
            return Err(RpcError::Failed(
                "the reply-expectation ledger is not wired here".into(),
            ));
        }
        let expectation_id = if p.expects_reply {
            expectations.as_ref().map(|store| store.next_id())
        } else {
            None
        };
        // Which wait this answer closes is settled *before* the answer is
        // queued: naming one that isn't there fails the call with nothing
        // delivered, rather than an answer the recipient got and the tool
        // reports failed (a model retries, and the answer arrives twice).
        let wait = if p.reply {
            self.reply_wait(p.expectation_id.as_deref(), &sender_chat, &target.id)?
        } else {
            None
        };
        // Where the message lands (issues #470, #699). In order: the chat the
        // question was asked in when this is the answer (issue #180, so each
        // exchange is read where it started); the chat the caller named; for a
        // reply without a wait, the durable pair record ([`Self::pair_chat`])
        // so the answer still reaches the conversation it came from; and for a
        // non-reply with no chat named, a new user-facing chat of the target
        // (issue #699). Never a hidden background chat, never the target's
        // legacy `conversation_chat_id`.
        let answered_in = wait
            .as_ref()
            .and_then(|row| {
                self.workspace
                    .chat(&row.sender_chat_id)
                    .map_err(failed)
                    .ok()
                    .flatten()
            })
            .filter(|chat| chat.is_bot_user_chat_of(&target) && !chat.archived)
            .map(|chat| chat.id);
        let chat_id = match answered_in {
            Some(chat_id) => chat_id,
            None => match named_chat.as_deref() {
                Some(named) => self.recipient_chat(&target, named, p.create_chat, &sender_chat)?,
                None if p.reply => self.pair_chat(&target, &sender_chat)?.ok_or_else(|| {
                    RpcError::Failed(format!(
                        "which chat of {} does this reply answer in? name one of its chats with \
                         chat, or read list_chats for the one the two of you already use",
                        target.id
                    ))
                })?,
                None => self.make_bot_chat(&target, None, None, Some(&sender_chat))?,
            },
        };
        let chat = self
            .workspace
            .chat(&chat_id)
            .map_err(failed)?
            .ok_or_else(|| {
                RpcError::Failed(format!("bot {}'s conversation is missing", target.id))
            })?;
        if chat.archived {
            return Err(RpcError::Failed(format!(
                "bot {}'s conversation is archived: it takes no turns",
                target.id
            )));
        }
        if chat.device_id != self.doc_host.device_id() {
            // The queue is this device's file: a message queued here for a
            // chat another device hosts would never be delivered.
            return Err(RpcError::Failed(format!(
                "bot {} runs on {} — message it there",
                target.id, chat.device_id
            )));
        }
        let subject = p.text.clone();
        let turn = turns.enqueue(crate::bot_turns::NewTurn {
            bot_id: target.id.clone(),
            chat_id: chat_id.clone(),
            // Both directions name the bot that is writing: the recipient
            // reads `[message from Ada]`, or `[reply from Ada]` when these words
            // answer its own.
            label: if p.reply {
                zeron_proto::TurnLabel::Reply {
                    from: sender_name.clone(),
                }
            } else {
                zeron_proto::TurnLabel::Message {
                    from: sender_name.clone(),
                }
            },
            body: p.text,
            reply_to: Some(crate::bot_turns::ReplyTo {
                bot_id: sender.id.clone(),
                chat_id: sender_chat.clone(),
            }),
            expectation_id: expectation_id.clone(),
        });
        // The pair's chat, recorded durably both ways (issue #470): a reply that
        // carries no durable expectation has no queued turn left once the ask
        // settles, so the record — not the queue — is what routes its answer
        // back. The recipient's later answer comes from `chat_id` to
        // `sender_chat`, so that direction is recorded too.
        turns.record_pair(&sender_chat, &target.id, &chat_id);
        turns.record_pair(&chat_id, &sender.id, &sender_chat);
        let mut opened = None;
        if let (Some(store), Some(id)) = (expectations.as_ref(), expectation_id.clone()) {
            match store.create_with_id(
                id,
                crate::reply_expectations::NewExpectation {
                    sender_bot_id: sender.id.clone(),
                    sender_chat_id: sender_chat.clone(),
                    recipient_bot_id: target.id.clone(),
                    recipient_chat_id: chat_id.clone(),
                    message_turn_id: turn.id.clone(),
                    subject,
                },
                chrono::Utc::now(),
            ) {
                Ok((row, _)) => {
                    tracing::info!(expectation = %row.id, from = %row.sender_bot_id,
                        to = %row.recipient_bot_id, turn = %turn.id,
                        "a bot asked for a reply and the wait is on the ledger");
                    opened = Some(row.id);
                }
                Err(error) => tracing::error!(%error, turn = %turn.id,
                    "a reply expectation couldn't be written; the message still goes"),
            }
        }
        // An answer closes the wait it answers, exactly once. A duplicate
        // delivery of the same answer finds it closed and changes nothing; a
        // close that fails here leaves the answer delivered and the wait open,
        // which the sender's surface shows.
        let mut answered = None;
        let mut already_closed = false;
        if let (Some(store), Some(row)) = (expectations.as_ref(), wait.as_ref()) {
            match store.close(
                &row.id,
                zeron_proto::reply_expectation::ReplyResolution::Answered,
                None,
                Some(turn.id.clone()),
                chrono::Utc::now(),
            ) {
                Ok(closed) => {
                    already_closed = !closed.changed();
                    answered = Some(closed.row().id.clone());
                }
                Err(error) => tracing::warn!(%error, expectation = %row.id,
                    "an answer could not close its reply expectation"),
            }
        }
        RpcReply::value(&serde_json::json!({
            "turnId": turn.id,
            "botId": target.id,
            "chatId": chat_id,
            "expectationId": opened.or_else(|| answered.clone()),
            "expectationClosed": answered,
            "alreadyClosed": already_closed,
        }))
    }

    /// The recipient's chat a `chat`/`chatId` name points at (issue #470): one
    /// of its user-facing chats, by id, unique id prefix or exact title.
    ///
    /// A thread the recipient started and an archived chat are refused by
    /// name. `create` makes the named chat the way `NewBotChat` makes one —
    /// the recipient's device, its binding, its home, marked a chat from its
    /// first row. A retired `bot-inbox-*` id is refused rather than recreated
    /// (issue #699).
    fn recipient_chat(
        &self,
        target: &Bot,
        key: &str,
        create: bool,
        sender_chat: &str,
    ) -> Result<String, RpcError> {
        let chats: Vec<Chat> = self
            .workspace
            .read_chats()
            .map_err(failed)?
            .into_iter()
            .filter(|chat| chat.is_bot_user_chat_of(target))
            .collect();
        let found = match chats.iter().find(|chat| chat.id == key).cloned() {
            Some(chat) => Some(chat),
            None => {
                let by_prefix: Vec<&Chat> = chats
                    .iter()
                    .filter(|chat| chat.id.starts_with(key))
                    .collect();
                match by_prefix.as_slice() {
                    [one] => Some((*one).clone()),
                    several if several.len() > 1 => {
                        return Err(RpcError::BadParams(format!(
                            "{key} fits {} chats of {}: name one by its whole id",
                            several.len(),
                            target.id
                        )));
                    }
                    _ => {
                        let titled: Vec<&Chat> = chats
                            .iter()
                            .filter(|chat| {
                                chat.title
                                    .as_deref()
                                    .is_some_and(|title| title.trim().eq_ignore_ascii_case(key))
                            })
                            .collect();
                        match titled.as_slice() {
                            [one] => Some((*one).clone()),
                            several if several.len() > 1 => {
                                return Err(RpcError::BadParams(format!(
                                    "{key} titles {} chats of {}: name one by its id",
                                    several.len(),
                                    target.id
                                )));
                            }
                            _ => None,
                        }
                    }
                }
            }
        };
        match found {
            Some(chat) if chat.archived => Err(RpcError::Failed(format!(
                "the chat {key} is archived: it takes no turns — name or make another chat of {}",
                target.id
            ))),
            Some(chat) => Ok(chat.id),
            None if create && key.starts_with("bot-inbox-") => {
                Err(RpcError::BadParams(format!(
                    "chat {key} looks like a retired background inbox id: name another id, or \
                     omit chat to open a new chat of {}",
                    target.id
                )))
            }
            None if create => {
                // Main's own chat-making (issue #180/#455): the bot's device,
                // binding and home, admission-controlled, marked a chat from its
                // first row — a bot opening it for itself, so `created_by` names
                // the delegating chat.
                self.make_bot_chat(target, None, Some(key.to_string()), Some(sender_chat))
            }
            None => Err(RpcError::Failed(format!(
                "no chat {key} of {}: name one of its chats, or pass createChat to make it",
                target.id
            ))),
        }
    }

    /// The chat a `reply: true` without a durable expectation answers in
    /// (issue #470): the chat the sender already works with `target` in.
    ///
    /// The durable pair record decides it first: the chat the two last
    /// exchanged in, written when the message is queued and kept after the turn
    /// settles — so the answer still routes back to the chat its question came
    /// from, however many chats the sender owns. Failing that, the still-open
    /// ledger row of a question, then the single user-facing chat of the target
    /// that exists, else `None`.
    ///
    /// Never a chat this creates (issue #699: only a non-reply with no `chat`
    /// opens a new chat). A reply with no record and more than one candidate
    /// asks the caller to name the chat.
    fn pair_chat(&self, target: &Bot, sender_chat: &str) -> Result<Option<String>, RpcError> {
        let turns = self.doc_host.bot_turns();
        // The durable record of the pair's last exchange, either direction.
        let recorded = turns
            .as_ref()
            .and_then(|turns| turns.pair_chat(sender_chat, &target.id));
        if let Some(chat) = recorded
            // The recorded chat must still be there and still take turns: one
            // the person deleted or archived since is not the one to use, and
            // handing it back would fail the send with "conversation is missing".
            && self
                .workspace
                .chat(&chat)
                .ok()
                .flatten()
                .is_some_and(|chat| !chat.archived && chat.is_bot_user_chat_of(target))
        {
            return Ok(Some(chat));
        }
        // No usable record: the still-open ledger row of a question, or a
        // pending turn, names the chat next.
        let mut used: Vec<(chrono::DateTime<chrono::Utc>, String)> = Vec::new();
        if let Some(turns) = turns.as_ref() {
            used.extend(
                turns
                    .pending()
                    .into_iter()
                    .filter(|turn| {
                        turn.bot_id == target.id
                            && turn
                                .reply_to
                                .as_ref()
                                .is_some_and(|reply| reply.chat_id == sender_chat)
                    })
                    .map(|turn| (turn.created_at, turn.chat_id)),
            );
        }
        if let Some(expectations) = self.doc_host.reply_expectations() {
            used.extend(
                expectations
                    .all()
                    .into_iter()
                    .filter(|row| {
                        row.sender_chat_id == sender_chat && row.recipient_bot_id == target.id
                    })
                    .map(|row| (row.created_at, row.recipient_chat_id)),
            );
        }
        used.sort();
        used.dedup_by(|a, b| a.1 == b.1);
        if let Some((_, chat)) = used.last() {
            return Ok(Some(chat.clone()));
        }
        let chats: Vec<Chat> = self
            .workspace
            .read_chats()
            .map_err(failed)?
            .into_iter()
            .filter(|chat| !chat.archived && chat.is_bot_user_chat_of(target))
            .collect();
        match chats.as_slice() {
            [one] => Ok(Some(one.id.clone())),
            _ => Ok(None),
        }
    }

    /// The bot whose *own* conversation `chat_id` is. A chat the bot spawned
    /// (a worker thread) is not: mail from a worker would arrive signed as the
    /// bot, and its answer would land in a thread the person is not reading.
    /// Every chat the person talks to the bot in is one (issue #180): the
    /// main conversation and any additional chat made under it.
    pub(super) fn bot_of_conversation(&self, chat_id: &str) -> Result<zeron_proto::Bot, RpcError> {
        let chat = self.workspace.chat(chat_id).map_err(failed)?;
        let named = match chat.as_ref().and_then(|chat| chat.bot_id.as_deref()) {
            Some(bot_id) => self.workspace.bot(bot_id).map_err(failed)?,
            None => None,
        };
        // A row written before the marker (or a hand-made one) still reads as
        // the bot's conversation when the bot row names it.
        let bot = match named {
            Some(bot)
                if chat
                    .as_ref()
                    .is_some_and(|chat| chat.is_bot_user_chat_of(&bot)) =>
            {
                Some(bot)
            }
            _ => self
                .workspace
                .read_bots()
                .map_err(failed)?
                .into_iter()
                .find(|bot| bot.conversation_chat_id.as_deref() == Some(chat_id)),
        };
        match bot {
            Some(bot) if !bot.is_archived() => Ok(bot),
            Some(bot) => Err(RpcError::Failed(format!(
                "bot {} is archived: it sends no messages",
                bot.id
            ))),
            None => Err(RpcError::Failed(format!(
                "chat {chat_id} is not a bot's own conversation, so there is no bot here to send as"
            ))),
        }
    }

    /// The bot a message names: by id (or a unique id prefix), else by exact
    /// name. A name two bots share is refused rather than guessed — the same
    /// rule an ambiguous chat key follows.
    pub(super) fn resolve_bot(
        &self,
        bot: Option<&str>,
        bot_id: Option<&str>,
        name: Option<&str>,
    ) -> Result<zeron_proto::Bot, RpcError> {
        let bots = self.workspace.read_bots().map_err(failed)?;
        let key = bot.or(bot_id).map(str::trim).filter(|k| !k.is_empty());
        if let Some(key) = key {
            if let Some(found) = bots.iter().find(|b| b.id == key) {
                return Ok(found.clone());
            }
            let prefix: Vec<&zeron_proto::Bot> =
                bots.iter().filter(|b| b.id.starts_with(key)).collect();
            match prefix.as_slice() {
                [one] => return Ok((*one).clone()),
                [] if name.is_none() => {
                    return Err(RpcError::Failed(format!("no such bot: {key}")));
                }
                [] => {}
                several => {
                    return Err(RpcError::BadParams(format!(
                        "{key} fits {} bots: {} — name one by its full id",
                        several.len(),
                        several
                            .iter()
                            .map(|b| b.id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
            }
        }
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        let Some(name) = name else {
            return Err(RpcError::BadParams(
                "a bot message names its recipient (bot, botId or name)".into(),
            ));
        };
        let named: Vec<&zeron_proto::Bot> = bots.iter().filter(|b| b.name.trim() == name).collect();
        match named.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(RpcError::Failed(format!("no such bot: {name}"))),
            several => Err(RpcError::BadParams(format!(
                "{name} names {} bots: {} — use the id",
                several.len(),
                several
                    .iter()
                    .map(|b| b.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    /// `MentionBots {chatId, text}` → `{mentions, unresolved}`: hand a message
    /// to every bot it names with `@handle`, from any conversation.
    ///
    /// This is the send side of a mention, and it is deliberately the same
    /// machinery every other wake uses: one durable row per bot in the turn
    /// queue ([`crate::bot_turns`]), labelled `[mention in …]` when the words
    /// came from a conversation that is not the bot's own, and settled by that
    /// queue (deferred while the bot is busy, delivered exactly once).
    ///
    /// What a mention is *not*: a way to make a bot. A handle that names no bot
    /// is answered in `unresolved` and creates nothing — no bot, no chat, no
    /// turn — so a typo can never leave a silent empty conversation behind.
    /// The wording is in the answer, not only in a log, because the person who
    /// typed it is the one who has to fix it.
    ///
    /// The reply's way back is a row of its own ([`crate::bot_mentions`]),
    /// written as the turn is queued: the bot's answer is posted into `chatId`,
    /// attributed to the bot.
    pub(super) async fn mention_bots(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            chat_id: String,
            text: String,
            /// What to call the conversation in the label, when the client
            /// knows a better name than the chat row's title.
            #[serde(default)]
            title: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        if p.text.trim().is_empty() {
            return Err(RpcError::BadParams("a mention needs text".into()));
        }
        let handles = zeron_proto::bot_mention::mentions_in(&p.text);
        if handles.is_empty() {
            return RpcReply::value(&serde_json::json!({
                "mentions": [],
                "unresolved": [],
            }));
        }
        let chat = self
            .workspace
            .chat(&p.chat_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such chat: {}", p.chat_id)))?;
        // The bots this device can hand a turn to: its own rows. A bot whose
        // home is another device is resolved too — its handle is the person's,
        // and "@ada runs on the build box" is a better answer than "no bot by
        // that name" — and then refused by name when the turn would be queued.
        let rows = self.workspace.read_bots().map_err(failed)?;
        // The identity a subbot mention addresses: each bot's own and the
        // shared ones, never the implicit `worker` (that is the bot's ordinary
        // thread, not a distinct person-facing identity). A retired subbot is
        // left out: it starts no run, so its handle must not resolve.
        let subbot_rows = self.subbot_rows()?;
        let bots: Vec<zeron_proto::bot_mention::MentionableBot> = rows
            .iter()
            .map(|bot| zeron_proto::bot_mention::MentionableBot {
                archived: bot.is_archived(),
                id: bot.id.clone(),
                name: bot.name.clone(),
                subbots: if bot.is_archived() {
                    Vec::new()
                } else {
                    subbot_rows
                        .iter()
                        .filter(|subbot| {
                            !subbot.is_worker() && !subbot.is_done() && subbot.serves(&bot.id)
                        })
                        .map(|subbot| zeron_proto::bot_mention::MentionableSubbot {
                            id: subbot.id.clone(),
                            name: subbot.name.clone(),
                            handle: zeron_proto::bot_mention::handle_of(
                                &subbot.name,
                                &subbot.id,
                            ),
                        })
                        .collect()
                },
            })
            .collect();
        let found = zeron_proto::bot_mention::resolve(&handles, &bots);
        let mut sent: Vec<zeron_proto::bot_mention::Mention> = Vec::new();
        let mut unresolved = found.unresolved;
        let Some(turns) = self.doc_host.bot_turns() else {
            return Err(RpcError::Failed("the turn queue is not wired here".into()));
        };
        let Some(mentions) = self.doc_host.bot_mentions() else {
            return Err(RpcError::Failed(
                "the mention store is not wired here".into(),
            ));
        };
        // The label names the conversation; a client that knows a better
        // name (a draft's title, say) may pass it.
        let title = p
            .title
            .clone()
            .or_else(|| chat.title.clone())
            .filter(|title| !title.trim().is_empty());
        for mention in found.mentions {
            let bot = self
                .workspace
                .bot(&mention.bot_id)
                .map_err(failed)?
                .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", mention.bot_id)))?;
            if bot.device_id != self.doc_host.device_id() {
                // The turn queue is this device's file: a turn queued for a
                // chat another engine hosts would wait forever here.
                unresolved.push(zeron_proto::bot_mention::Unresolved::unavailable(
                    &mention.typed,
                    format!("{} runs on another device — mention it there", mention.name),
                ));
                continue;
            }
            // A room's participants are its truth (issue #917, Unit 2): a
            // mention in an explicit room wakes the named participant in the
            // room itself. Nothing is queued in the bot's own conversation and
            // nothing is copied back — the bot speaks in the room's transcript.
            if chat.is_explicit_room() {
                if !chat.is_active_participant(&bot.id) {
                    unresolved.push(zeron_proto::bot_mention::Unresolved::unavailable(
                        &mention.typed,
                        format!(
                            "{} is not a participant of this room — invite it first",
                            mention.name
                        ),
                    ));
                    continue;
                }
                if let Some(subbot_id) = mention.subbot_id.clone() {
                    let subbot = match subbot_rows.iter().find(|subbot| {
                        subbot.id == subbot_id && subbot.serves(&bot.id) && !subbot.is_done()
                    }) {
                        Some(subbot) => subbot,
                        None => {
                            unresolved.push(zeron_proto::bot_mention::Unresolved::unavailable(
                                &mention.typed,
                                format!(
                                    "{} no longer runs for {}",
                                    mention
                                        .subbot_name
                                        .as_deref()
                                        .unwrap_or("that subbot"),
                                    mention.name
                                ),
                            ));
                            continue;
                        }
                    };
                    if subbot.device_id != self.doc_host.device_id() {
                        unresolved.push(zeron_proto::bot_mention::Unresolved::unavailable(
                            &mention.typed,
                            format!(
                                "{} runs on another device — mention it there",
                                subbot.name.trim()
                            ),
                        ));
                        continue;
                    }
                    match self
                        .start_thread(
                            &bot,
                            &chat,
                            p.text.clone(),
                            None,
                            None,
                            None,
                            Some(subbot.id.clone()),
                            None,
                            None,
                            false,
                        )
                        .await
                    {
                        Ok(_) => sent.push(mention),
                        Err(error) => {
                            unresolved.push(zeron_proto::bot_mention::Unresolved::unavailable(
                                &mention.typed,
                                error.to_string(),
                            ));
                        }
                    }
                    continue;
                }
                let body = zeron_proto::room::mention_turn_body(
                    &p.text,
                    title.as_deref(),
                    "The person",
                );
                let label = TurnLabel::Mention {
                    chat: title.clone(),
                };
                turns.enqueue(crate::bot_turns::NewTurn::plain(
                    bot.id.clone(),
                    chat.id.clone(),
                    label,
                    body,
                ));
                sent.push(mention);
                continue;
            }
            // A subbot has no conversation of its own: naming it starts a
            // thread as that identity (the same thread `SpawnBotThread` makes
            // when a bot names a `subbot`), parented by the conversation that
            // named it. Its answer is written back by the mention supervisor,
            // not queued as a `[result for …]` turn in someone else's chat.
            if let Some(subbot_id) = mention.subbot_id.clone() {
                let subbot = match subbot_rows
                    .iter()
                    .find(|subbot| subbot.id == subbot_id && subbot.serves(&bot.id) && !subbot.is_done())
                {
                    Some(subbot) => subbot,
                    None => {
                        unresolved.push(zeron_proto::bot_mention::Unresolved::unavailable(
                            &mention.typed,
                            format!(
                                "{} no longer runs for {}",
                                mention
                                    .subbot_name
                                    .as_deref()
                                    .unwrap_or("that subbot"),
                                mention.name
                            ),
                        ));
                        continue;
                    }
                };
                if subbot.device_id != self.doc_host.device_id() {
                    unresolved.push(zeron_proto::bot_mention::Unresolved::unavailable(
                        &mention.typed,
                        format!(
                            "{} runs on another device — mention it there",
                            subbot.name.trim()
                        ),
                    ));
                    continue;
                }
                let mention_id = format!("mention-{}", crate::new_id());
                let thread = match self
                    .start_thread(
                        &bot,
                        &chat,
                        p.text.clone(),
                        None,
                        None,
                        None,
                        Some(subbot.id.clone()),
                        None,
                        Some(mention_id.clone()),
                        false,
                    )
                    .await
                {
                    Ok(thread) => thread,
                    Err(error) => {
                        unresolved.push(zeron_proto::bot_mention::Unresolved::unavailable(
                            &mention.typed,
                            error.to_string(),
                        ));
                        continue;
                    }
                };
                mentions.record_with_id(
                    mention_id,
                    crate::bot_mentions::NewMention {
                        bot_id: bot.id.clone(),
                        bot_name: bot.name.clone(),
                        subbot_id: Some(subbot.id.clone()),
                        subbot_name: Some(subbot.name.clone()),
                        handle: mention.typed.clone(),
                        mention_chat_id: chat.id.clone(),
                        bot_chat_id: thread.child_chat_id.clone(),
                        turn_id: thread.message_id.clone(),
                    },
                );
                sent.push(mention);
                continue;
            }
            // Where it answers: a chat the person already reads the bot in.
            // The answer itself lands in the chat that named the bot
            // (`crate::bot_mentions`); the run works in the bot's own chat, and
            // no mention opens one (issue #699).
            let bot_chat_id = match crate::bots::addressed_chat(&self.workspace, &bot) {
                Ok(Some(chat_id)) => chat_id,
                Ok(None) => {
                    unresolved.push(zeron_proto::bot_mention::Unresolved::unavailable(
                        &mention.typed,
                        format!(
                            "{} has no chat to answer in: open one with NewBotChat first",
                            mention.name
                        ),
                    ));
                    continue;
                }
                Err(error) => {
                    unresolved.push(zeron_proto::bot_mention::Unresolved::unavailable(
                        &mention.typed,
                        format!("{} has no chat to answer in: {error}", mention.name),
                    ));
                    continue;
                }
            };
            // The label says where it was named; in the bot's own conversation
            // there is nowhere to say, so it stays `[mention]`.
            let label = if bot_chat_id == chat.id {
                TurnLabel::Mention { chat: None }
            } else {
                TurnLabel::Mention {
                    chat: title.clone(),
                }
            };
            let body = zeron_proto::bot_mention::mention_turn_body(&p.text, title.as_deref());
            // Nobody to answer to: a mention wakes the bot where it lives and
            // the bot answers in its own conversation, which is where the
            // person is already reading ([`crate::bot_mentions`] posts it).
            let turn = turns.enqueue(crate::bot_turns::NewTurn::plain(
                bot.id.clone(),
                bot_chat_id.clone(),
                label,
                body,
            ));
            // Written after the turn is queued but before this call answers, so
            // the reply can land from the moment the bot could answer it, and
            // a mention of the bot from its own conversation is not a reply to
            // post (it is already there).
            if chat.id != bot_chat_id {
                mentions.record(crate::bot_mentions::NewMention {
                    bot_id: bot.id.clone(),
                    bot_name: bot.name.clone(),
                    subbot_id: None,
                    subbot_name: None,
                    handle: mention.typed.clone(),
                    mention_chat_id: chat.id.clone(),
                    bot_chat_id,
                    turn_id: turn.id,
                });
            }
            sent.push(mention);
        }
        RpcReply::value(&serde_json::json!({
            "mentions": sent,
            "unresolved": unresolved,
        }))
    }

    /// `DeleteBot {botId}`: tombstone the row. The home directory and the
    /// conversation stay (a chat is never deleted by deleting its bot).
    ///
    /// The settings bot is refused here whoever asks — the app, a peer device,
    /// or the settings bot itself (it is on the agent allow-list for its own
    /// `delete-bot` skill). The one bot the first launch has cannot be undone by
    /// a misread instruction or a client's mistake; that is an engine rule, not
    /// a sentence in a prompt.
    pub(super) fn delete_bot(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            bot_id: String,
        }
        let p: Params = super::parse_params(params)?;
        if crate::settings_bot::is_settings(&p.bot_id) {
            return Err(RpcError::Failed(
                "the settings bot cannot be deleted: it is the one bot Crosspond makes for you, \
                 and the way every other bot is made"
                    .into(),
            ));
        }
        // The app deletes a bot as it always could; an agent only from the
        // settings bot's own conversation (`delete-bot`). Neither was on the
        // agent allow-list before this surface, and one bot removing another
        // is not a reach this feature hands out.
        self.settings_writer()?;
        let deleted = self.workspace.delete_bot(&p.bot_id).map_err(failed)?;
        RpcReply::value(&serde_json::json!({ "deleted": deleted }))
    }
}

/// How a bot's own name is spoken of in a label: its name, or its id when it
/// has none (the same fallback its prompt uses).
pub(super) fn display_name(bot: &Bot) -> String {
    let name = bot.name.trim();
    if name.is_empty() {
        bot.id.clone()
    } else {
        name.to_string()
    }
}

fn failed(error: EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}

/// The refusal for a memory read on a subbot that keeps none (ADR 0046,
/// amendment 2026-12-03): named, and told why, rather than answered with an
/// empty listing that would read as "knows nothing yet".
fn keeps_no_memory(name: &str) -> RpcError {
    RpcError::Failed(format!(
        "{name} keeps no memory: each task is judged from the evidence in front of it, so there is \
         no `MEMORY.md` or `memory/` to search"
    ))
}
