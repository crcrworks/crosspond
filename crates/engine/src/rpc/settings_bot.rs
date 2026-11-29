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
    /// the model registry's writes pass through.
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
    /// none, never invented text), the projects it names are linked, and its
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
            harness: zeron_proto::HarnessId,
            #[serde(default)]
            model: Option<String>,
            #[serde(default)]
            reasoning: Option<zeron_proto::ReasoningLevel>,
            #[serde(default)]
            projects: Vec<String>,
        }
        let p: Params = super::parse_params(params)?;
        // The dispatcher has already held [`Self::settings_caller`]; the
        // settings bot's id is all this half needs.
        let caller = zeron_proto::SETTINGS_BOT_ID.to_string();
        let name = p.name.trim();
        if name.is_empty() {
            return Err(RpcError::BadParams("a bot needs a name".into()));
        }
        let binding = BotBinding {
            harness: p.harness,
            model: p
                .model
                .map(|model| model.trim().to_string())
                .filter(|model| !model.is_empty()),
            reasoning: p.reasoning,
        };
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
        let store = self.bot_store();
        let home = store.ensure_home(&id).map_err(failed)?;
        // What the new bot is for, in the person's words. No purpose, no
        // invented persona: the file keeps the template's meaning (empty
        // instructions) until someone writes it.
        store
            .write_file(&id, crate::bots::INSTRUCTIONS_FILE, p.purpose.as_deref().unwrap_or_default())
            .map_err(failed)?;
        let mut bot = self.new_bot_row(id.clone(), name.to_string(), binding.clone(), None);
        bot.home = Some(home.to_string_lossy().into_owned());
        // The linked projects, resolved by the same three spellings a link call
        // takes. A project that is refused refuses the create: a bot made with
        // half its projects would silently work in the wrong place.
        let mut links = Vec::new();
        for project in &p.projects {
            let space = self.resolve_project(Some(project), None)?;
            links.push(zeron_proto::BotProject {
                space_id: space.id,
                role: None,
                linked_at: chrono::Utc::now(),
            });
        }
        bot.projects = links;
        self.workspace.upsert_bot(&bot).map_err(failed)?;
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

    /// `BotSettings {bot?}` → one bot's configuration for the settings bot:
    /// name, id, whether its turns run here, its binding, the projects it is
    /// linked to (with the project's own name and folder), and whether the
    /// engine has it archived.
    ///
    /// Read-only, and only the facts a configure-model or delete-bot decision
    /// needs. The app's `WatchBots` carries the rest.
    pub(super) fn bot_settings(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot: Option<String>,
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
        RpcReply::value(&serde_json::json!({
            "id": bot.id,
            "name": bot.name,
            "archived": bot.is_archived(),
            "local": bot.device_id == self.doc_host.device_id(),
            "settings": settings_bot::is_settings(&bot.id),
            "backend": bot.backend,
            "conversationChatId": bot.conversation_chat_id,
            "projects": projects,
        }))
    }

    /// The new bot's conversation: an ordinary chat on this device, configured
    /// with its binding and working in its home. Called once, right after the
    /// row that names no conversation yet — it mints the chat, marks it as the
    /// bot's (`create_chat_hosted` sees the row and applies the marker itself)
    /// and records it on the row.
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
            .set_chat_bot(&chat_id, &bot.id)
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
        });
        Ok(())
    }
}

fn failed(error: EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}
