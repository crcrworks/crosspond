//! The settings bot's own tool surface: making, configuring and deleting bots.
//!
//! `CreateBot` is the app's call: a client mints the id, and nothing about the
//! caller matters. The settings bot is an *agent*, so its calls come in with an
//! agent token and a calling chat ([`zeron_rpc::Caller::Agent`]) — and the two
//! facts that have to hold are the engine's, not the prompt's:
//!
//! - **Only Settings may use this surface.** A caller that is not the settings
//!   bot's own conversation is refused by name. The tools exist because that
//!   bot has a job; another bot creating, repointing or removing bots would make
//!   the sidebar's provenance meaningless, and an ordinary chat is not a
//!   settings surface at all. The person's app is untouched: `Caller::Local`
//!   (its composer's model picker, its own calls) and a peer device are not
//!   agents and are let through [`EngineRpc::settings_writer`]. What a bot may
//!   already do (write to another bot, start a thread) is unchanged.
//! - **Settings cannot be deleted.** `DeleteBot` refuses it whoever asks,
//!   including the app: an engine rule, not a sentence in a prompt, so a
//!   misread instruction cannot remove the one bot the first launch has.
//!
//! Creating a bot here is the same work `CreateBot` does — row, home directory,
//! `BOTS.md`, conversation, linked projects — with the id minted by the engine
//! (an agent has nothing to mint one with) and the instruction text seeded from
//! what the person told the bot, in the same breath as the row so the new bot's
//! first turn already has it.

use zeron_proto::{Bot, BotBinding, TurnLabel};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;
use crate::EngineError;
use crate::settings_bot;

impl EngineRpc {
    /// The caller's own conversation, when it is the settings bot's: the gate
    /// `NewBot`, `BotSettings`, `SetBotBinding`, `RenameBot`, `DeleteBot` and
    /// `SetRoleBinding` pass through.
    ///
    /// `Ok` is the settings bot's id. The app (`Caller::Local`) and a peer
    /// device are not the settings bot: they have `CreateBot` already, and are
    /// told so rather than silently allowed through the agent's door.
    pub(super) fn settings_caller(&self) -> Result<String, RpcError> {
        let Some(chat_id) = super::bot_threads::calling_chat() else {
            return Err(RpcError::Failed(
                "only the settings bot creates bots: this is its own tool surface, and the app \
                 uses CreateBot"
                    .into(),
            ));
        };
        let bot = match self.bot_conversation(&chat_id) {
            Ok(bot) => bot,
            Err(error) => {
                return Err(RpcError::Failed(format!(
                    "only the settings bot makes and configures bots, from its own conversation: \
                     {error}"
                )));
            }
        };
        if !settings_bot::is_settings(&bot) {
            return Err(RpcError::Failed(format!(
                "only the settings bot makes, configures and deletes bots: {chat_id} is the \
                 conversation of {bot}. Ask the person to ask Settings"
            )));
        }
        Ok(bot)
    }

    /// The gate for the calls the person's app also makes — `SetBotBinding` and
    /// `DeleteBot`.
    ///
    /// An **agent** caller is refused unless it is the settings bot's own
    /// conversation: before this surface existed neither method was on the
    /// agent allow-list, so no bot could repoint or remove anything, and a bot
    /// reaches them now only because making and configuring bots is the
    /// settings bot's job. Its own token is not proof of that job — the calling
    /// chat is.
    ///
    /// The app (`Caller::Local`) and a peer device (`Caller::Peer`, what the
    /// engine's own forwarding carries) pass: they are the person, the composer's
    /// model picker writes through `SetBotBinding` for any bot, and refusing
    /// them would take away what existed before this PR.
    pub(super) fn settings_writer(&self) -> Result<(), RpcError> {
        if super::bot_threads::calling_chat().is_none() {
            return Ok(());
        }
        self.settings_caller().map(|_| ())
    }

    /// `NewBot {name, purpose?, harness, model?, reasoning?, projects?}` → the
    /// new bot's row, from the settings bot's conversation.
    ///
    /// The id is minted here (an agent names nothing it can address later), the
    /// home and its files are made as `CreateBot` makes them, `purpose` is
    /// written as the new bot's `BOTS.md` (an empty file when the person gave
    /// none, never invented text), the projects it names are linked (and a
    /// folder that is no project yet is registered, ADR 0057), and its
    /// conversation is made and handed a short `[message from Settings]` turn —
    /// so the bot's row, its conversation and its first turn exist before this
    /// answers.
    ///
    /// Refused by name: a caller that is not Settings, an empty name, a
    /// binding the device does not offer (native parity), and a project that
    /// does not exist here or fits several.
    pub(super) async fn new_bot(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            name: String,
            #[serde(default)]
            purpose: Option<String>,
            #[serde(default)]
            harness: Option<zeron_proto::HarnessId>,
            #[serde(default)]
            model: Option<String>,
            #[serde(default)]
            reasoning: Option<zeron_proto::ReasoningLevel>,
            #[serde(default)]
            projects: Vec<String>,
            #[serde(default, alias = "presetId")]
            preset: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        // The dispatcher has already held [`Self::settings_caller`]; the
        // settings bot's id is all this half needs.
        let caller = zeron_proto::SETTINGS_BOT_ID.to_string();
        let name = p.name.trim();
        if name.is_empty() {
            return Err(RpcError::BadParams("a bot needs a name".into()));
        }
        // A preset selected when the bot is born applies every item it declares
        // (issue #640). Its backend, when declared, is the bot's backend;
        // otherwise the caller's harness/model. An unpinned new binding takes
        // the device's shared default at birth and writes it into the row
        // (issue #641), rather than leaving it as a live layer.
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
            .or_else(|| {
                p.harness.map(|harness| BotBinding {
                    harness,
                    model: p.model.clone(),
                    reasoning: p.reasoning,
                })
            })
            .map(clean);
        let binding = self.initial_bot_binding(declared).ok_or_else(|| {
            RpcError::BadParams(
                "NewBot needs a harness, or a preset that declares a backend (or a shared bot default on this device)"
                    .into(),
            )
        })?;
        self.check_binding(&binding).await?;
        // A bot's id is the engine's to mint: an agent has no id to hand out,
        // and the row's id is what every later call (a mention, a message, a
        // thread) addresses. Unique against the registry, retried on the
        // unlikely collision.
        let mut id = String::new();
        for _ in 0..8 {
            let candidate = crate::new_id();
            if self.workspace.bot(&candidate).map_err(failed)?.is_none() {
                id = candidate;
                break;
            }
        }
        if id.is_empty() {
            return Err(RpcError::Failed(
                "could not mint a free bot id; try again".into(),
            ));
        }
        let mut bot = self.new_bot_row(id.clone(), name.to_string(), binding.clone(), None);
        if let Some(preset) = selected.as_ref() {
            if let Some(threads) = self.initial_bot_threads(preset.threads.clone()) {
                bot.threads = threads;
            }
            if let Some(tool_profile) = preset.tool_profile.as_ref() {
                bot.tool_profile = tool_profile.clone();
            }
        }
        // Validate and resolve the preset before creating the home or row, so
        // a refused preset leaves nothing half-made.
        let prepared = match selected.as_ref() {
            Some(preset) => Some(self.prepare_preset_for_new_bot(preset, &bot).await?),
            None => None,
        };
        let store = self.bot_store();
        let home = store.ensure_home(&id).map_err(failed)?;
        // What the new bot is for, in the person's words. No purpose, no
        // invented persona: the file keeps the template's meaning (empty
        // instructions) until someone writes it.
        store
            .write_file(&id, crate::bots::INSTRUCTIONS_FILE, p.purpose.as_deref().unwrap_or_default())
            .map_err(failed)?;
        bot.home = Some(home.to_string_lossy().into_owned());
        // The linked projects, resolved by the same three spellings a link call
        // takes — or, for a folder that exists and is no project yet, the
        // folder itself (ADR 0057, issue #304): making the bot registers what
        // it needs in the same breath, so a bot for work on an unregistered
        // repository is not stopped halfway. A project that is refused refuses
        // the create: a bot made with half its projects would silently work in
        // the wrong place.
        let caller_chat = super::bot_threads::calling_chat().unwrap_or_default();
        let mut links = Vec::new();
        for project in &p.projects {
            let space = self
                .project_for_new_bot(project, &caller_chat, &id)
                .await?;
            links.push(zeron_proto::BotProject {
                space_id: space.id,
                role: None,
                linked_at: chrono::Utc::now(),
            });
        }
        bot.projects = links;
        self.workspace.upsert_bot(&bot).map_err(failed)?;
        // Issue #641: copy the account's shared role bindings onto the new bot
        // at birth, then let a preset overwrite only the roles it declares.
        self.workspace
            .copy_account_role_bindings_to_bot(&bot.id)
            .map_err(failed)?;
        if let Some(prepared) = prepared.as_ref() {
            self.apply_preset_roles(&bot.id, &prepared.roles)?;
        }
        // Its conversation, made as `OpenBotConversation` makes one, so the bot
        // has somewhere to be greeted and the sidebar something to open.
        let chat_id = self.open_bot_chat(&bot)?;
        let mut bot = self
            .workspace
            .bot(&bot.id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed("the new bot vanished while it was made".into()))?;
        bot.conversation_chat_id = Some(chat_id.clone());
        // One short turn so the new bot speaks first: the person sees its row
        // and its hello together, and the greeting carries why it exists.
        if let Err(error) = self.queue_new_bot_greeting(&bot, &caller) {
            // A greeting that cannot be queued costs the hello, not the bot:
            // the row and its conversation are already real.
            tracing::warn!(bot = %bot.id, %error, "could not queue the new bot's greeting");
        }
        RpcReply::value(&bot)
    }

    /// The project a new bot is linked to, named as `NewBot.projects` names
    /// one: an existing project's id, unique id prefix or exact name; else a
    /// folder path (ADR 0057, issue #304), or a GitHub repository URL (full or
    /// `owner/repo`) which is cloned (or reused) and registered for the new
    /// bot. A folder registered here is this device's, its provenance the
    /// settings conversation that is making the bot, and its git state is left
    /// to the owning device's SpacesSync — the same row a `createSpace` the
    /// person's app makes leaves behind. A path that is no folder either is
    /// refused in the words a link call uses.
    async fn project_for_new_bot(
        &self,
        entry: &str,
        chat: &str,
        bot_id: &str,
    ) -> Result<zeron_proto::Space, RpcError> {
        let key = entry.trim();
        match self.resolve_project(Some(key), None) {
            Ok(space) => return Ok(space),
            // Fits several: the caller must say which, never a guess.
            Err(RpcError::BadParams(message)) => return Err(RpcError::BadParams(message)),
            Err(_) => {}
        }
        let device = self.workspace.device_id().to_owned();
        let spaces = self.workspace.read_spaces().map_err(failed)?;
        let folder = std::path::Path::new(key);
        if let Some(existing) = spaces.iter().find(|space| {
            space.device_id == device
                && super::agent_gate::folder_key(&space.path) == super::agent_gate::folder_key(key)
        }) {
            return Ok(existing.clone());
        }
        let looks_like_url = key.contains("://")
            || key.starts_with("git@")
            || (key.matches('/').count() == 1
                && !key.starts_with('/')
                && !key.starts_with('~')
                && !key.starts_with('.')
                && !key.contains('\\')
                && !key.chars().any(char::is_whitespace));
        if crate::repos::parse_github_repo_url(key).is_some() || looks_like_url {
            let home = crate::bots::BotStore::new(self.repos.data_dir())
                .ensure_home(bot_id)
                .map_err(failed)?;
            let created_by = Some(chat).filter(|chat| !chat.is_empty());
            let (space, _, _) = self
                .project_from_repo_url(key, Some(home), created_by)
                .await?;
            return Ok(space);
        }
        if key.is_empty() || !folder.is_absolute() || !folder.is_dir() {
            return Err(RpcError::Failed(format!(
                "no such project: {key} (and no existing folder at that path to register)"
            )));
        }
        let id = crate::new_id();
        let created_by = Some(chat).filter(|chat| !chat.is_empty());
        self.workspace
            .create_space_with(&id, &device, key, None, false, created_by)
            .map_err(failed)?;
        self.workspace
            .space(&id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("the project at {key} vanished while it was made")))
    }

    /// `BotSettings {bot?, includeAvailable?}` → one bot's configuration for
    /// the settings bot: name, id, whether its turns run here, its binding, the
    /// projects it is linked to (with the project's own name and folder), the
    /// skills and MCP servers it holds, whether the engine has it archived, and
    /// its thread limits, send mode and archive state (issues #406, #428, #612).
    ///
    /// Read-only. The capability halves are the inspectable side of ADR 0023:
    /// `skills` says which shared library entries are attached (and which are
    /// attached but not in place here), which skills the bot has privately in
    /// its home, and — unless `includeAvailable` is false — what the library
    /// offers to attach; `mcpServers` says which servers are attached and which
    /// of those a run of the bot would actually stamp (attached *and* enabled
    /// *and* ready), plus the device snapshot only when `includeAvailable` is
    /// true (issue #611 keeps that snapshot out of light reads). The app's
    /// `WatchBots`, `ListSharedSkills` and `ListMcpServers` carry the rest.
    pub(super) fn bot_settings(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot: Option<String>,
            #[serde(default = "default_true")]
            include_available: bool,
        }
        fn default_true() -> bool {
            true
        }
        let p: Params = super::parse_params(params)?;
        let bot = match p.bot.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
            Some(key) => self.resolve_bot(Some(key), None, Some(key))?,
            None => {
                let settings = self
                    .workspace
                    .bot(settings_bot::ID)
                    .map_err(failed)?
                    .ok_or_else(|| RpcError::Failed("the settings bot is not here".into()))?;
                settings
            }
        };
        let spaces = self.workspace.read_spaces().map_err(failed)?;
        let projects: Vec<serde_json::Value> = bot
            .projects
            .iter()
            .map(|link| {
                let space = spaces.iter().find(|space| space.id == link.space_id);
                serde_json::json!({
                    "projectId": link.space_id,
                    "role": link.role,
                    "name": space.map(|space| space.display_name()),
                    "path": space.map(|space| space.path.clone()),
                    "here": space.is_some_and(|space| space.device_id == bot.device_id),
                })
            })
            .collect();
        let device_limits = self.repos.thread_limit_settings();
        let resolved_limits = self.resolved_thread_limits(&bot);
        let device_send_mode = self.repos.send_mode_settings();
        let resolved_send_mode =
            zeron_proto::SendMode::resolve(bot.send_mode, device_send_mode);
        RpcReply::value(&serde_json::json!({
            "id": bot.id,
            "name": bot.name,
            "archived": bot.is_archived(),
            "archivedAt": bot.archived_at,
            "local": bot.device_id == self.doc_host.device_id(),
            "settings": settings_bot::is_settings(&bot.id),
            "backend": bot.backend,
            "threads": bot.threads,
            "decisionModel": bot.decision_model,
            "titleModel": bot.title_model,
            "toolProfile": bot.tool_profile,
            "developmentWorkflow": bot.development_workflow,
            "conversationChatId": bot.conversation_chat_id,
            "projects": projects,
            "threadLimits": {
                "bot": bot.thread_limits,
                "device": device_limits,
                "resolved": resolved_limits,
            },
            "sendMode": {
                "bot": bot.send_mode,
                "device": device_send_mode,
                "resolved": resolved_send_mode,
            },
            "skills": self.bot_skills_view(&bot, p.include_available),
            "mcpServers": self.bot_mcp_view(&bot, p.include_available),
        }))
    }

    /// The skill half of `BotSettings` (ADR 0023): what is attached, what a
    /// bot has privately in its home, and what this device's library offers.
    ///
    /// An attached id that the library does not hold here is listed in
    /// `missing` rather than hidden: the row is the person's, and a bot whose
    /// skill is not on the device that runs it is a fact they should see. A
    /// `shadowed` id is attached but a private skill of that name sits in the
    /// home: the private one is what a turn reads.
    fn bot_skills_view(&self, bot: &Bot, include_available: bool) -> serde_json::Value {
        let library = crate::bot_skills::SkillLibrary::new(self.repos.data_dir());
        let store = crate::bots::BotStore::new(self.repos.data_dir());
        let missing: Vec<&String> = bot
            .skills
            .iter()
            .filter(|id| library.get(id).is_none())
            .collect();
        let private = crate::bot_skills::private_skills(&store, &bot.id, &library);
        let shadowed: Vec<&String> = bot
            .skills
            .iter()
            .filter(|id| private.iter().any(|name| name == *id))
            .collect();
        let mut view = serde_json::json!({
            "attached": bot.skills,
            "private": private,
            "missing": missing,
            "shadowed": shadowed,
        });
        if include_available {
            view["available"] = serde_json::json!(library.list());
            view["root"] = serde_json::json!(library.root().to_string_lossy());
        }
        view
    }

    /// The MCP half of `BotSettings` (ADR 0023): what is attached, what this
    /// device has, and which attached servers a run would stamp — a server that
    /// is attached but off, or still waiting for its sign-in, is listed and
    /// left out of `effective`, so "I attached it" and "the bot has its tools"
    /// are not the same sentence.
    fn bot_mcp_view(&self, bot: &Bot, include_available: bool) -> serde_json::Value {
        let known = self.known_mcp_servers();
        let snapshot = self
            .mcp_servers
            .as_ref()
            .map(|servers| servers.snapshot())
            .unwrap_or_default();
        let effective: Vec<&String> = bot
            .mcp_servers
            .iter()
            .filter(|id| {
                snapshot
                    .servers
                    .iter()
                    .any(|server| &&server.id == id && crate::mcp_servers::is_remote_ready(server))
                    || self
                        .plugins
                        .as_ref()
                        .is_some_and(|plugins| {
                            plugins.native_mcp_servers().iter().any(|server| &&server.name == id)
                        })
            })
            .collect();
        let missing: Vec<&String> = bot
            .mcp_servers
            .iter()
            .filter(|id| !known.contains(id))
            .collect();
        let mut view = serde_json::json!({
            "attached": bot.mcp_servers,
            "missing": missing,
            "effective": effective,
        });
        if include_available {
            view["available"] = serde_json::json!(snapshot.servers);
            view["native"] = serde_json::json!(self
                .plugins
                .as_ref()
                .map(|plugins| plugins.native_mcp_servers().iter().map(|server| server.name.clone()).collect::<Vec<_>>())
                .unwrap_or_default());
        }
        view
    }

    /// The new bot's conversation: an ordinary chat on this device, configured
    /// with its binding and working in its home. Called once, right after the
    /// row that names no conversation yet — it mints the chat, marks it as the
    /// bot's user-facing chat (`set_chat_bot_as`: the row does not name it as
    /// the conversation yet, so reading the kind back would see a thread) and
    /// records it on the row.
    fn open_bot_chat(&self, bot: &Bot) -> Result<String, RpcError> {
        let chat_id = crate::new_id();
        self.workspace
            .create_chat_hosted(
                &chat_id,
                None,
                Some(&bot.device_id),
                Some(&bot.device_id),
                Some(crate::bots::conversation_config(&bot.backend)),
                // The home is the bot's working folder (design 3.6): the
                // conversation starts there, not in a dated scratch folder the
                // person never opens again.
                Some(crate::bots::BotStore::home_cwd(&bot.id)),
                None,
                None,
            )
            .map_err(failed)?;
        self.workspace
            .set_chat_bot_as(&chat_id, &bot.id, zeron_proto::BotChatKind::Chat)
            .map_err(failed)?;
        self.workspace
            .rename_chat(&chat_id, bot.name.trim())
            .map_err(failed)?;
        self.workspace
            .set_bot_conversation(&bot.id, &chat_id)
            .map_err(failed)?;
        Ok(chat_id)
    }

    /// Queue the new bot's first turn: a greeting labelled `[message from
    /// Settings]`, the same durable queue every other wake uses, so it is
    /// delivered once — now, or after a restart.
    fn queue_new_bot_greeting(&self, bot: &Bot, settings: &str) -> Result<(), RpcError> {
        let chat_id = bot
            .conversation_chat_id
            .clone()
            .ok_or_else(|| RpcError::Failed("the new bot has no conversation".into()))?;
        let Some(turns) = self.doc_host.bot_turns() else {
            return Err(RpcError::Failed("the turn queue is not wired here".into()));
        };
        let settings_name = self
            .workspace
            .bot(settings)
            .map_err(failed)?
            .map(|bot| bot.name)
            .unwrap_or_else(|| settings.to_string());
        turns.enqueue(crate::bot_turns::NewTurn {
            bot_id: bot.id.clone(),
            chat_id,
            label: TurnLabel::Message {
                from: settings_name,
            },
            body: format!(
                "You are {}, a new Crosspond bot, and your person has just made you. Say hello \
                 in one or two lines: what you are for, in their words, and ask what they want to \
                 do first.",
                bot.name.trim()
            ),
            reply_to: None,
            expectation_id: None,
        });
        Ok(())
    }
}

fn failed(error: EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}
