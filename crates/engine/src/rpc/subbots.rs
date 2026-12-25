//! The subbot surface: `CreateSubbot`, `ListSubbots`, `ConfigureSubbot`,
//! `SetSubbotDone` (ADR 0046, issue #239) and the account's role bindings that
//! point workflows at them, `SetRoleBinding` / `ListRoleBindings` (issues #241
//! and #365).
//!
//! A subbot is a bot entity that never talks to the person: an identity, a home
//! directory of plain markdown, a model configuration and a capability set,
//! which acts in threads. This module is the IPC edge of that — the row, its
//! home, and the checks that keep the identity honest. What runs a subbot is the
//! ordinary bot run machinery ([`crate::subbots`] resolves the actor, the chat's
//! host executes it), so nothing here schedules anything.
//!
//! Two rules the code enforces rather than mentions:
//!
//! - **The parent bot is the ceiling.** A subbot's skills and MCP servers are
//!   clamped to the acting bot's at run time
//!   ([`zeron_proto::Subbot::skills_for`]), and `readOnly` narrows further still:
//!   the run is clamped to `ReadOnly` at every dispatch
//!   (`DocHost::harness_for_turn`), not left to the chat row it was born with. A
//!   shared subbot therefore reaches nothing a bot it serves could not reach
//!   itself, and a reviewer cannot write.
//! - **Refusals are by name.** An id a bot or subbot already uses, the reserved
//!   `worker`, an `own` subbot with no owner, a device that holds no engine, a
//!   skill or server this device does not offer, a model configuration that
//!   names neither the parent's model nor its own, and a retired subbot named by
//!   a run — each is refused with the name in the error, never substituted.

use zeron_proto::{Subbot, SubbotMemory, SubbotModel, SubbotScope, WORKER_ID_SEPARATOR, WORKER_NAME};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;
use crate::subbots as subs;

impl EngineRpc {
    /// The subbot rows this device's doc holds, refusing a read that cannot be
    /// answered rather than pretending the bot has none.
    pub(super) fn subbot_rows(&self) -> Result<Vec<Subbot>, RpcError> {
        self.workspace.read_subbots().map_err(failed)
    }

    /// The subbot `named` picks, resolved for `bot` — refused by name when it is
    /// unknown, another bot's, retired, or ambiguous. `None` is the bot itself:
    /// no name, or the legacy `worker` alias (issue #639).
    pub(super) fn resolve_subbot(
        &self,
        bot: &zeron_proto::Bot,
        named: Option<&str>,
    ) -> Result<Option<Subbot>, RpcError> {
        let rows = self.subbot_rows()?;
        subs::resolve(&rows, bot, named).map_err(failed)
    }

    /// The bot whose surface is making this call, when the caller is an agent:
    /// the settings bot, the same gate that makes and configures bots. `None` is
    /// the person's app (or a peer device forwarding for it) — no agent gate, as
    /// for `CreateBot`.
    fn subbot_surface(&self) -> Result<Option<zeron_proto::Bot>, RpcError> {
        if super::bot_threads::calling_chat().is_none() {
            return Ok(None);
        }
        let id = self.settings_caller()?;
        self.workspace.bot(&id).map_err(failed)
    }

    /// A subbot row to edit: by id, or a bot's implicit `worker` by its
    /// `<botId>:worker` (or the bare reserved name, from the bot's own surface).
    ///
    /// An agent caller reaches every row the settings surface administers (it
    /// is the surface that makes them, as the app's caller is); a surface other
    /// than the settings bot would be held to what it may act for, and the gate
    /// in [`Self::subbot_surface`] is what keeps that true. The person's app
    /// reaches every row it shows.
    fn subbot_for_edit(
        &self,
        surface: Option<&zeron_proto::Bot>,
        subbot_id: &str,
    ) -> Result<Subbot, RpcError> {
        let rows = self.subbot_rows()?;
        let subbot_id = subbot_id.trim();
        if subbot_id.eq_ignore_ascii_case(WORKER_NAME)
            || subbot_id.ends_with(zeron_proto::WORKER_ID_SEPARATOR)
        {
            return Err(RpcError::Failed(format!(
                "`{subbot_id}` is the legacy alias for the bot itself, not a subbot: its threads' \
                 model setting is on the bot (`SetBotThreads`)"
            )));
        }
        let subbot = match rows
            .iter()
            .find(|row| row.id == subbot_id && !row.is_worker())
        {
            Some(row) => row.clone(),
            None => return Err(RpcError::Failed(format!("no such subbot: {subbot_id}"))),
        };
        // The settings bot is the surface that makes these rows (issue #306), so
        // it edits any of them, the app's footing; every other surface would be
        // held to what it may act for. It cannot be another bot: the gate above
        // ([`Self::subbot_surface`]) only ever answers the settings conversation,
        // and this is the check that keeps that true if one is added.
        if let Some(surface) = surface
            && !crate::settings_bot::is_settings(&surface.id)
            && !subbot.serves(&surface.id)
        {
            return Err(RpcError::Failed(match subbot.scope {
                SubbotScope::Own => format!(
                    "subbot {} belongs to {}: configure it from a surface that may act for that bot",
                    subbot.name.trim(),
                    subbot.owner_bot_id.as_deref().unwrap_or("another bot")
                ),
                SubbotScope::Shared => format!(
                    "subbot {} does not answer for {}",
                    subbot.name.trim(),
                    surface.name.trim()
                ),
            }));
        }
        Ok(subbot)
    }

    /// The bot a subbot's capability is measured against: the one it answers
    /// for. A shared subbot answers for every bot, so it has none — the run-time
    /// clamp holds it inside each acting bot instead.
    fn subbot_parent(&self, subbot: &Subbot) -> Result<Option<zeron_proto::Bot>, RpcError> {
        if subbot.scope != SubbotScope::Own {
            return Ok(None);
        }
        let Some(owner) = subbot.owner_bot_id.as_deref() else {
            return Ok(None);
        };
        self.workspace.bot(owner).map_err(failed)
    }

    /// The device that holds a subbot's home. Only this device may make one:
    /// a subbot's content is plain files, the folder is made by the engine that
    /// holds it, and a row pointing at a folder another machine has not made
    /// yet would be a promise no run could keep (cross-device subbots come
    /// later, with the home sync a bot's own home uses).
    fn subbot_device(&self, named: Option<&str>) -> Result<String, RpcError> {
        let here = self.doc_host.device_id().to_string();
        let Some(named) = named.map(str::trim).filter(|named| !named.is_empty()) else {
            return Ok(here);
        };
        if named == here {
            return Ok(here);
        }
        let devices = self.workspace.read_devices().map_err(failed)?;
        let known = devices
            .iter()
            .any(|device| device.id == named || device.id.starts_with(named));
        if !known {
            return Err(RpcError::Failed(format!(
                "no device {named} in this workspace: a subbot's home is made on one of the account's computers"
            )));
        }
        Err(RpcError::Failed(
            "a subbot's home is made by the device that makes it: create the subbot there (its \
             row then says which device holds it, and the threads it acts in run there)"
                .into(),
        ))
    }

    /// Refuse a model configuration that says "not the parent's" and names
    /// nothing: a subbot either follows its parent or runs a model this device
    /// offers, and neither is guessed at.
    async fn check_model(
        &self,
        parent: Option<&zeron_proto::Bot>,
        model: &SubbotModel,
    ) -> Result<(), RpcError> {
        if model.inherit_parent {
            return Ok(());
        }
        let Some(binding) = model.binding.as_ref() else {
            return Err(RpcError::Failed(match parent {
                Some(bot) => format!(
                    "subbot model names no model: either inherit {}'s (inheritParent) or name one",
                    bot.name.trim()
                ),
                None => "subbot model names no model: either inherit the parent bot's \
                         (inheritParent) or name one"
                    .to_string(),
            }));
        };
        self.check_binding(binding).await
    }

    /// The skills a subbot may be given, checked against this device's library
    /// and — when the subbot answers for one bot — that bot's own set: a subbot
    /// never holds a skill its bot does not.
    fn check_skills(
        &self,
        ceiling: Option<&zeron_proto::Bot>,
        skills: &[String],
    ) -> Result<Vec<String>, RpcError> {
        let library = crate::bot_skills::SkillLibrary::new(self.repos.data_dir());
        let mut kept: Vec<String> = Vec::new();
        for id in skills {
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
            if let Some(bot) = ceiling
                && !bot.uses_skill(id)
            {
                return Err(RpcError::Failed(format!(
                    "bot {} does not hold the shared skill {id:?}: a subbot is never wider than its bot — attach it to the bot first",
                    bot.name.trim()
                )));
            }
            if !kept.iter().any(|kept| kept == id) {
                kept.push(id.to_string());
            }
        }
        Ok(kept)
    }

    /// The MCP servers a subbot may be given, checked like the skills.
    fn check_mcp_servers(
        &self,
        ceiling: Option<&zeron_proto::Bot>,
        servers: &[String],
    ) -> Result<Vec<String>, RpcError> {
        let known = self.known_mcp_servers();
        let mut kept: Vec<String> = Vec::new();
        for id in servers {
            let id = id.trim();
            if id.is_empty() {
                return Err(RpcError::BadParams("an MCP server id is not empty".into()));
            }
            if !known.iter().any(|known| known == id) {
                return Err(RpcError::Failed(format!(
                    "no MCP server {id:?} on this device: register it in Settings → MCP first"
                )));
            }
            if let Some(bot) = ceiling
                && !bot.uses_mcp_server(id)
            {
                return Err(RpcError::Failed(format!(
                    "bot {} does not hold the MCP server {id:?}: a subbot is never wider than its bot — attach it to the bot first",
                    bot.name.trim()
                )));
            }
            if !kept.iter().any(|kept| kept == id) {
                kept.push(id.to_string());
            }
        }
        Ok(kept)
    }

    /// `CreateSubbot {subbotId, name, scope, ownerBotId?, deviceId?, model?,
    /// memory?, skills?, mcpServers?, readOnly?}` → the subbot row.
    pub(super) async fn create_subbot(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            subbot_id: String,
            name: String,
            /// When to use it, in the person's words (issue #452). Omitted is
            /// "not described", which is what every row before the field did.
            #[serde(default)]
            description: Option<String>,
            scope: SubbotScope,
            #[serde(default)]
            owner_bot_id: Option<String>,
            #[serde(default)]
            device_id: Option<String>,
            #[serde(default)]
            model: Option<SubbotModel>,
            /// What it remembers between tasks. Omitted is `off`: a subbot
            /// nobody configured keeps no memory.
            #[serde(default)]
            memory: SubbotMemory,
            #[serde(default)]
            skills: Vec<String>,
            #[serde(default)]
            mcp_servers: Vec<String>,
            #[serde(default)]
            read_only: bool,
        }
        let p: Params = super::parse_params(params)?;
        let id = p.subbot_id.trim();
        if id.is_empty() {
            return Err(RpcError::BadParams("a subbot needs an id".into()));
        }
        // `:` is how a bot's implicit worker is named (`<botId>:worker`), and a
        // row carrying one of those ids *is* that worker whatever else it says.
        if id.contains(':') {
            return Err(RpcError::BadParams(format!(
                "a subbot id may not contain ':': `{id}` names the shape of a bot's implicit \
                 {WORKER_NAME} (`<botId>{WORKER_ID_SEPARATOR}`), so the two would be the same identity"
            )));
        }
        let name = subs::clean_name(&p.name).map_err(failed)?;
        let description =
            Subbot::clean_description(p.description.as_deref()).map_err(RpcError::BadParams)?;
        // The owner is the bot the subbot answers for, and — for an own subbot
        // — the ceiling its capability is checked against. A shared subbot
        // answers for every bot, so there is no single ceiling to check at
        // creation: the run-time clamp ([`zeron_proto::Subbot::skills_for`])
        // is what holds it inside each acting bot.
        let (owner, ceiling) = match p.scope {
            SubbotScope::Own => {
                let owner_id = p.owner_bot_id.as_deref().map(str::trim).filter(|id| !id.is_empty());
                let Some(owner_id) = owner_id else {
                    return Err(RpcError::BadParams(
                        "an own subbot names the bot it belongs to (ownerBotId)".into(),
                    ));
                };
                let owner = self
                    .workspace
                    .bot(owner_id)
                    .map_err(failed)?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {owner_id}")))?;
                (Some(owner.id.clone()), Some(owner))
            }
            SubbotScope::Shared => (None, None),
        };
        if let Some(existing) = self.workspace.bot(id).map_err(failed)? {
            return Err(RpcError::Failed(format!(
                "bot {} already has the id {id}: a subbot's home is a bot-shaped folder, so the two may not share one",
                existing.name.trim()
            )));
        }
        if let Some(existing) = self.workspace.subbot(id).map_err(failed)? {
            // Idempotent by id, like `CreateBot`: a retried create returns the
            // row that is there rather than making a second identity with the
            // same home.
            if existing.name != name || existing.scope != p.scope {
                return Err(RpcError::Failed(format!(
                    "subbot {id} already exists as {} ({}): ownership and name are fixed at birth",
                    existing.name.trim(),
                    existing.scope.as_str()
                )));
            }
            return RpcReply::value(&existing);
        }
        let device_id = self.subbot_device(p.device_id.as_deref())?;
        let model = p.model.unwrap_or_default();
        // A model configuration that inherits needs no check: it runs whatever
        // the parent bot runs, which is already valid.
        self.check_model(ceiling.as_ref(), &model).await?;
        let skills = self.check_skills(ceiling.as_ref(), &p.skills)?;
        let servers = self.check_mcp_servers(ceiling.as_ref(), &p.mcp_servers)?;
        let store = self.bot_store();
        // A subbot that keeps no memory gets a home with no memory files to
        // write to; switching it later to `inherit`/`own` makes them.
        let home = match p.memory {
            SubbotMemory::Off => store.ensure_home_without_memory(id).map_err(failed)?,
            _ => store.ensure_home(id).map_err(failed)?,
        };
        let subbot = Subbot {
            id: id.to_string(),
            name: name.clone(),
            description,
            scope: p.scope,
            owner_bot_id: owner,
            device_id,
            home: Some(home.to_string_lossy().into_owned()),
            model,
            memory: p.memory,
            skills,
            mcp_servers: servers,
            read_only: p.read_only,
            done_at: None,
            created_at: chrono::Utc::now(),
            updated_at: None,
        };
        self.workspace.upsert_subbot(&subbot).map_err(failed)?;
        // Read it back so the caller sees exactly what every other device will.
        let created = self
            .workspace
            .subbot(id)
            .map_err(failed)?
            .unwrap_or(subbot);
        RpcReply::value(&created)
    }

    /// `ListSubbots {botId?}` → `{subbots}`: the subbots `botId` may use (its
    /// `worker` first), or every row this profile knows when no bot is named.
    /// A `worker` is a bot's own identity, so only that bot's listing holds it
    /// (#316): the account's list is the subbots a person made, and a worker
    /// configured for an archived bot — a bot the app draws no pane for — is
    /// answered by that bot's own listing, an RPC/MCP surface.
    pub(super) fn list_subbots(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
        }
        let mut p: Params = super::parse_params(params)?;
        // An agent reads only its own bot's identities: a run of one bot
        // naming another's id used to get that bot's rows (its home, its
        // model, its memory policy) — review round 3. A chatless agent and a
        // lost caller are already refused above; this is the "names a
        // different bot" case, which is narrowed rather than refused so a
        // bot's own call keeps working however it spells its own id.
        //
        // "Its own bot" is the chat row's `botId`, not the bot's *conversation*
        // (`bot_conversation`): a thread a bot started carries the bot's id and
        // is still that bot's work, and asking the stricter question here made
        // a thread's listing error where it used to answer `[]`. A run whose
        // chat belongs to no bot reads none.
        if let Some(calling) = super::bot_threads::calling_chat() {
            let own = self
                .workspace
                .chat(&calling)
                .map_err(failed)?
                .and_then(|chat| chat.bot_id)
                .filter(|id| !id.is_empty());
            let Some(own) = own else {
                return Err(RpcError::Failed(format!(
                    "A run reads the identities of the bot whose chat it runs in, and {calling} is no bot's"
                )));
            };
            // The settings bot is the exception, and the same one the write
            // side already makes: it administers every bot's subbots
            // (`subbot_for_edit`: "the app's footing"), so it must be able to
            // read what it may edit. Narrowing it to its own would let it
            // create a bot's subbot and then never list or verify it — which
            // is exactly the workflow its instructions describe.
            if !crate::settings_bot::is_settings(&own) {
                match p.bot_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
                    Some(named) if named != own => {
                        return Err(RpcError::Failed(format!(
                            "That bot isn't yours: a run reads the identities of the bot whose chat it runs in ({own})"
                        )));
                    }
                    _ => p.bot_id = Some(own),
                }
            }
        }
        let rows = self.subbot_rows()?;
        let subbots = match p.bot_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
            Some(bot_id) => {
                let bot = self
                    .workspace
                    .bot(bot_id)
                    .map_err(failed)?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
                subs::for_bot(&rows, &bot)
            }
            // The account's list: the identities people made. A `worker` row
            // (one exists once somebody configured it) is the bot's own
            // identity, shown in its pane and never as a row beside them
            // (#316) — an archived bot's stays in its own listing, RPC/MCP
            // only, since the app draws no pane for an archived bot.
            None => rows.iter().filter(|row| !row.is_worker()).cloned().collect(),
        };
        RpcReply::value(&serde_json::json!({ "subbots": subbots }))
    }

    /// `ConfigureSubbot {subbotId, name?, model?, memory?, skills?, mcpServers?,
    /// readOnly?}` → the subbot row, each field applied only when named.
    pub(super) async fn configure_subbot(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            subbot_id: String,
            #[serde(default)]
            name: Option<String>,
            /// When to use it (issue #452). A field left out is left alone, so
            /// `clearDescription` is how a description is taken away.
            #[serde(default)]
            description: Option<String>,
            #[serde(default)]
            clear_description: bool,
            #[serde(default)]
            model: Option<SubbotModel>,
            #[serde(default)]
            memory: Option<SubbotMemory>,
            #[serde(default)]
            skills: Option<Vec<String>>,
            #[serde(default)]
            mcp_servers: Option<Vec<String>>,
            #[serde(default)]
            read_only: Option<bool>,
        }
        let p: Params = super::parse_params(params)?;
        let surface = self.subbot_surface()?;
        let subbot = self.subbot_for_edit(surface.as_ref(), p.subbot_id.trim())?;
        // The ceiling a capability is measured against is the bot the subbot
        // answers for; a shared one answers for every bot, so the run-time clamp
        // is what holds it inside each of them.
        let ceiling = self.subbot_parent(&subbot)?;
        // Every refusal is decided before the first write: a call that names
        // something this subbot may not have leaves the workspace exactly as it
        // was — not even the implicit worker's row, which the writes below make
        // when one is needed.
        let name = match p.name.as_deref() {
            Some(name) => Some(subs::clean_name(name).map_err(failed)?),
            None => None,
        };
        if p.clear_description && p.description.is_some() {
            return Err(RpcError::BadParams(
                "clearDescription and description say two things: take the description away, or \
                 write one, not both"
                    .into(),
            ));
        }
        let description = match (p.clear_description, p.description.as_deref()) {
            (true, _) => Some(None),
            (false, Some(text)) => {
                Some(Subbot::clean_description(Some(text)).map_err(RpcError::BadParams)?)
            }
            (false, None) => None,
        };
        if let Some(model) = p.model.as_ref() {
            self.check_model(ceiling.as_ref(), model).await?;
        }
        let skills = match p.skills.as_ref() {
            Some(skills) => Some(self.check_skills(ceiling.as_ref(), skills)?),
            None => None,
        };
        let servers = match p.mcp_servers.as_ref() {
            Some(servers) => Some(self.check_mcp_servers(ceiling.as_ref(), servers)?),
            None => None,
        };
        if let Some(name) = name.as_deref() {
            self.workspace
                .rename_subbot(&subbot.id, name)
                .map_err(failed)?;
        }
        if let Some(description) = description.as_ref() {
            self.workspace
                .set_subbot_description(&subbot.id, description.as_deref())
                .map_err(failed)?;
        }
        if let Some(model) = p.model.as_ref() {
            self.workspace
                .set_subbot_model(&subbot.id, model)
                .map_err(failed)?;
        }
        if let Some(memory) = p.memory {
            self.workspace
                .set_subbot_memory(&subbot.id, memory)
                .map_err(failed)?;
            // The folder follows the policy: `own`/`inherit` need the
            // memory files a home is made with, and `off` should not sit
            // next to an index inviting writes it forbids.
            if memory != SubbotMemory::Off
                && let Some(home) = subbot.home.as_deref()
            {
                self.bot_store()
                    .ensure_memory(std::path::Path::new(home))
                    .map_err(failed)?;
            }
        }
        if let Some(read_only) = p.read_only {
            self.workspace
                .set_subbot_read_only(&subbot.id, read_only)
                .map_err(failed)?;
        }
        if let Some(skills) = skills.as_ref() {
            self.workspace
                .set_subbot_skills(&subbot.id, skills)
                .map_err(failed)?;
        }
        if let Some(servers) = servers.as_ref() {
            self.workspace
                .set_subbot_mcp_servers(&subbot.id, servers)
                .map_err(failed)?;
        }
        RpcReply::value(&self.workspace.subbot(&subbot.id).map_err(failed)?)
    }

    /// `SetSubbotDone {subbotId, done}` → the subbot row: retire it (or bring it
    /// back). Kept as reference, never deleted; the `worker` cannot be retired.
    /// `SetRoleBinding {role, subbot?, model?, bot?, clearSubbot?, clearModel?}`
    /// → `{roles}`: who fills one workflow role, and what it runs — for one bot,
    /// or as the account's shared birth seed (ADR 0046 §5, issues #241, #310,
    /// #365, #387, #608 and #641).
    ///
    /// `bot` names the bot the binding is for; omitted, the write is the
    /// account's seed, copied onto new bots at birth and never a live layer for
    /// existing bots. `subbot` names the one that fills it — by id, id prefix
    /// or name, refused by name when no bot may run it; `model` is a whole
    /// `BotBinding` the role runs in that scope. `clearSubbot` / `clearModel`
    /// take one fact away without touching the other, and an unset role falls
    /// back to the bot's thread model, and to the bot itself for the identity.
    ///
    /// A call naming none of `subbot`, `model`, `clearSubbot` or `clearModel`
    /// changes nothing and answers the current roles (issue #608): omission is
    /// not a clear, so a caller checking a role can never drop its identity.
    /// Clearing is explicit through `clearSubbot` / `clearModel`.
    pub(super) async fn set_role_binding(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            role: String,
            #[serde(default)]
            subbot: Option<String>,
            #[serde(default)]
            model: Option<zeron_proto::BotBinding>,
            #[serde(default)]
            bot: Option<String>,
            #[serde(default)]
            clear_subbot: bool,
            #[serde(default)]
            clear_model: bool,
        }
        let p: Params = super::parse_params(params)?;
        let role = zeron_proto::RoleBinding::clean_role(&p.role).map_err(RpcError::BadParams)?;
        let scope = p
            .bot
            .as_deref()
            .map(str::trim)
            .filter(|bot| !bot.is_empty())
            .map(|named| {
                self.workspace
                    .bot(named)
                    .map_err(failed)?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {named}")))
            })
            .transpose()?
            .map(|bot| bot.id.clone());
        let named = p
            .subbot
            .as_deref()
            .map(str::trim)
            .filter(|named| !named.is_empty());
        // The subbot is resolved against a bot it may act for: its owner, the
        // bot the override is for, or — for a shared one — the first live bot,
        // because a shared subbot answers for every bot and a worker belongs to
        // the one bot that named it. A shared subbot that no bot may run is
        // still bindable: every bot clamps it to its own capability at run time.
        let (subbot, subbot_was_worker) = match named {
            Some(named) => {
                let rows = self.subbot_rows()?;
                let bots = self.workspace.read_bots().map_err(failed)?;
                let alias = named.eq_ignore_ascii_case(WORKER_NAME)
                    || named == format!("{}{WORKER_ID_SEPARATOR}", scope.as_deref().unwrap_or(""))
                    || (scope.is_none()
                        && named.ends_with(WORKER_ID_SEPARATOR)
                        && bots.iter().any(|bot| {
                            named == format!("{}{}", bot.id, WORKER_ID_SEPARATOR)
                        }));
                if alias {
                    (None, true)
                } else {
                    let candidate = rows
                        .iter()
                        .find(|row| row.id == named || row.name.trim() == named)
                        .or_else(|| {
                            let prefix: Vec<&Subbot> =
                                rows.iter().filter(|row| row.id.starts_with(named)).collect();
                            match prefix.as_slice() {
                                [one] => Some(*one),
                                _ => None,
                            }
                        });
                    let owner = scope
                        .as_deref()
                        .and_then(|id| bots.iter().find(|bot| bot.id == id))
                        .or_else(|| {
                            candidate
                                .and_then(|row| row.owner_bot_id.as_deref())
                                .and_then(|owner| bots.iter().find(|bot| bot.id == owner))
                        })
                        .or_else(|| bots.first());
                    let Some(owner) = owner else {
                        return Err(RpcError::Failed(
                            "no bot is here to run a subbot: make a bot before binding its roles"
                                .into(),
                        ));
                    };
                    (subs::resolve(&rows, owner, Some(named)).map_err(failed)?, false)
                }
            }
            None => (None, false),
        };
        let subbot_named = subbot.is_some() || subbot_was_worker;
        if subbot_named && !subbot_was_worker && p.clear_subbot {
            return Err(RpcError::BadParams(
                "subbot and clearSubbot say two things: name the subbot, or take the identity \
                 away, not both"
                    .into(),
            ));
        }
        if p.model.is_some() && p.clear_model {
            return Err(RpcError::BadParams(
                "model and clearModel say two things: name the model, or take it away, not both"
                    .into(),
            ));
        }
        if let Some(model) = p.model.as_ref() {
            // A role is a model binding where it is used: a work role runs a
            // standard model, while a decision role (or `reviewer`, the default
            // judge) may name a Decision Model — Gemini or Jev, capability
            // checked through the harness's catalog. Both kinds are accepted
            // through the Decision check; a model this device cannot run is
            // still refused by name.
            self.check_decision_binding(model).await?;
        }
        // Whether the identity is written, and how (issue #608): a named subbot
        // sets it, an explicit `clearSubbot` or naming a `worker` takes it away,
        // and omitting both leaves it alone. Omission never means clear — a
        // role-only call is a read, not a silent write.
        let write_subbot: Option<Option<&str>> =
            match (subbot.as_ref(), p.clear_subbot, subbot_was_worker) {
                (Some(subbot), _, _) => Some(Some(subbot.id.as_str())),
                (None, true, _) => Some(None),
                (None, false, true) => Some(None),
                (None, false, false) => None,
            };
        let write_model: Option<Option<&zeron_proto::BotBinding>> =
            match (p.model.as_ref(), p.clear_model) {
                (Some(model), _) => Some(Some(model)),
                (None, true) => Some(None),
                (None, false) => None,
            };
        if write_subbot.is_none() && write_model.is_none() {
            return RpcReply::value(&serde_json::json!({
                "roles": self.role_binding_views(scope.as_deref())
            }));
        }
        self.workspace
            .write_role_binding(scope.as_deref(), &role, write_subbot, write_model)
            .map_err(failed)?;
        // An account-level write is a creation seed now, never a live layer;
        // recording the snapshot marker here keeps an upgraded workspace's
        // one-time copy from ever re-seeding a bot the person edits later.
        if scope.is_none() {
            self.workspace
                .mark_role_bindings_snapshotted()
                .map_err(failed)?;
        }
        tracing::info!(
            %role,
            bot = scope.as_deref().unwrap_or("every bot"),
            subbot = subbot.as_ref().map(|s| s.id.as_str()).unwrap_or("-"),
            model = p.model.as_ref().and_then(|m| m.model.as_deref()).unwrap_or("-"),
            "a workflow role binding was set"
        );
        RpcReply::value(&serde_json::json!({ "roles": self.role_binding_views(scope.as_deref()) }))
    }

    /// `ListRoleBindings {bot?}` → `{roles}`: every role the workflow templates
    /// name, the subbot bound to it and the templates that ask for it — plus any
    /// role bound here that no template names any more, kept so it can be
    /// cleared (ADR 0046 §5, issues #365, #387 and #641).
    ///
    /// `bot` names whose view this is: the account's shared seed answers as
    /// `subbotId` and `model`, that bot's own binding as `overrideSubbotId` and
    /// `overrideModel`, and `resolved` — the one line a person (and the run)
    /// reads, using **only** that bot's own binding (issue #641). Without `bot`
    /// the listing is the account's seeds, with `resolved` absent.
    ///
    /// A bot's view is scoped to the workflows that bot actually owns: the
    /// loadable files in its own `workflows/` folder, not the device-wide union
    /// of every bot's templates and not the engine's bundled `development`
    /// fallback (a bot whose file is missing or deleted still *offers*
    /// `development`, but it does not own its roles). A role no template names
    /// any more still lists in the account view, saying so, which is the only
    /// way a leftover binding can be found and cleared; a bot with no own
    /// workflow at all has no role rows.
    pub(super) fn list_role_bindings(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        // A bot's view is that bot's: an unknown one is refused by name rather
        // than answered as the account's (which would read as "it overrides
        // nothing" about a bot nobody has).
        let scope = p
            .bot
            .as_deref()
            .map(str::trim)
            .filter(|bot| !bot.is_empty())
            .map(|named| {
                self.workspace
                    .bot(named)
                    .map_err(failed)?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {named}")))
            })
            .transpose()?
            .map(|bot| bot.id);
        RpcReply::value(&serde_json::json!({ "roles": self.role_binding_views(scope.as_deref()) }))
    }

    /// Every role the templates name, with the account's seed, this bot's own
    /// binding and the resolved model — and the leftover bindings after them.
    ///
    /// With `bot_id` the role set is that bot's own workflow files only
    /// (`bundled == false` entries in its home library); without it the
    /// account view folds every bot's templates as before.
    fn role_binding_views(&self, bot_id: Option<&str>) -> Vec<serde_json::Value> {
        use std::collections::BTreeMap;
        let bindings = self.workspace.read_role_bindings().unwrap_or_default();
        // The role name as a template spelled it, the templates that ask for
        // it (one per id, in the order the bots are read), and whether it is a
        // judged stage's decision role.
        let mut named: BTreeMap<String, (String, Vec<String>, bool)> = BTreeMap::new();
        let bots = self.workspace.read_bots().unwrap_or_default();
        let store = self.bot_store();
        let mut collect = |library: &crate::workflows::TemplateLibrary, owned_only: bool| {
            for entry in library.entries() {
                // The engine's bundled fallback is not a workflow this bot has:
                // a bot with no `workflows/` file still runs `development`, but
                // its settings must not show that template's roles (issue #987).
                if owned_only && entry.bundled {
                    continue;
                }
                for contract in &entry.template.contracts {
                    for (role, decision) in [
                        (contract.role.as_deref(), false),
                        (contract.decision_role.as_deref(), true),
                    ] {
                        let Some(role) = role.map(str::trim).filter(|role| !role.is_empty()) else {
                            continue;
                        };
                        let key = role.to_lowercase();
                        let (_, templates, is_decision) = named
                            .entry(key)
                            .or_insert_with(|| (role.to_string(), Vec::new(), false));
                        *is_decision |= decision;
                        if !templates
                            .iter()
                            .any(|seen| seen.eq_ignore_ascii_case(&entry.template.id))
                        {
                            templates.push(entry.template.id.clone());
                        }
                    }
                }
            }
        };
        match bot_id {
            Some(id) => {
                if let Some(bot) = bots.iter().find(|bot| bot.id == id) {
                    let library =
                        crate::workflows::TemplateLibrary::for_bot(bot, &store.home(&bot.id));
                    collect(&library, true);
                }
            }
            None => {
                for bot in &bots {
                    let library =
                        crate::workflows::TemplateLibrary::for_bot(bot, &store.home(&bot.id));
                    collect(&library, false);
                }
            }
        }
        drop(collect);
        // The role names to answer: every one the templates ask for, then any
        // this bot or the account has a row for that no template names now.
        let scope_bot = bot_id.and_then(|id| bots.iter().find(|bot| bot.id == id));
        let mut seen: Vec<String> = Vec::new();
        let mut out: Vec<serde_json::Value> = Vec::new();
        for (key, (role, templates, decision)) in &named {
            seen.push(key.clone());
            out.push(self.role_binding_view(
                role, templates, *decision, bot_id, scope_bot, &bindings,
            ));
        }
        // A bot that owns no workflow has no role rows at all: leftover or
        // account bindings must not put roles back into a workflow-less bot's
        // settings (issue #987).
        if bot_id.is_some() && named.is_empty() {
            return out;
        }
        for binding in &bindings {
            let in_scope = match (bot_id, binding.bot_id.as_deref()) {
                // A bot's view never adds account-level leftovers for roles its
                // own workflows do not declare; they stay in the account view.
                (Some(id), Some(owner)) => owner.eq_ignore_ascii_case(id),
                (None, None) => true,
                (Some(_), None) | (None, Some(_)) => false,
            };
            if !in_scope
                || seen
                    .iter()
                    .any(|key| key.eq_ignore_ascii_case(&binding.role))
            {
                continue;
            }
            seen.push(binding.role.to_lowercase());
            out.push(self.role_binding_view(
                &binding.role, &[], false, bot_id, scope_bot, &bindings,
            ));
        }
        out
    }

    /// One role's row for a listing: the account's answer, `bot_id`'s override,
    /// and — when a bot asked — what a run of it actually uses.
    fn role_binding_view(
        &self,
        role: &str,
        templates: &[String],
        is_decision_role: bool,
        bot_id: Option<&str>,
        scope_bot: Option<&zeron_proto::Bot>,
        bindings: &[zeron_proto::RoleBinding],
    ) -> serde_json::Value {
        let account = bindings
            .iter()
            .find(|binding| binding.bot_id.is_none() && binding.answers(role));
        let over = bot_id.and_then(|id| {
            bindings
                .iter()
                .find(|binding| binding.overrides(id) && binding.answers(role))
        });
        let mut out = serde_json::json!({
            "role": role,
            "templates": templates,
            // Whether this role may decide a judged stage (so its direct model
            // picker offers Decision Models: Gemini, Jev, …). The reviewer role
            // is the default judge even when no template names it explicitly.
            "decision": is_decision_role || role.eq_ignore_ascii_case(zeron_proto::REVIEWER_ROLE),
            "subbotId": account
                .map(|binding| binding.subbot_id.as_str())
                .filter(|id| !id.is_empty()),
            "model": account.and_then(|binding| binding.model.clone()),
        });
        if let Some(bot_id) = bot_id {
            out["botId"] = serde_json::json!(bot_id);
            out["overrideSubbotId"] = serde_json::json!(
                over.map(|binding| binding.subbot_id.as_str())
                    .filter(|id| !id.is_empty())
            );
            out["overrideModel"] = serde_json::json!(over.and_then(|binding| binding.model.clone()));
        }
        if let Some(bot) = scope_bot {
            let rows = self.workspace.read_subbots().unwrap_or_default();
            let resolved = if is_decision_role {
                subs::resolve_decision_role(&rows, bindings, bot, role)
            } else {
                subs::resolve_role(&rows, bindings, bot, role, None)
                    .map(|resolved| (role.to_string(), resolved))
            };
            match resolved {
                Ok((answered, resolved)) => {
                    out["resolved"] = serde_json::json!({
                        "role": answered,
                        "layer": resolved.layer,
                        "subbotId": resolved.subbot.as_ref().map(|subbot| subbot.id.clone()),
                        "actorId": resolved.actor_id(bot),
                        "harness": resolved.binding.harness,
                        "model": resolved.binding.model,
                        "reasoning": resolved.binding.reasoning,
                        "explanation": resolved.explanation(&answered),
                    });
                }
                Err(error) => {
                    // A role bound to something this bot cannot run is said in
                    // the row rather than failing the whole listing: the person
                    // is looking at the page that fixes it.
                    out["resolvedError"] = serde_json::json!(error.to_string());
                }
            }
        }
        out
    }

    pub(super) fn set_subbot_done(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            subbot_id: String,
            done: bool,
        }
        let p: Params = super::parse_params(params)?;
        let surface = self.subbot_surface()?;
        let subbot = self.subbot_for_edit(surface.as_ref(), p.subbot_id.trim())?;
        self.workspace
            .set_subbot_done(&subbot.id, p.done)
            .map_err(failed)?;
        RpcReply::value(&self.workspace.subbot(&subbot.id).map_err(failed)?)
    }
}

fn failed(error: impl std::fmt::Display) -> RpcError {
    RpcError::Failed(error.to_string())
}
