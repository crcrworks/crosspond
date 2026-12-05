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
    /// unknown, another bot's, retired, or ambiguous.
    pub(super) fn resolve_subbot(
        &self,
        bot: &zeron_proto::Bot,
        named: Option<&str>,
    ) -> Result<Subbot, RpcError> {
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
        let owned_by_id = subbot_id
            .strip_suffix(zeron_proto::WORKER_ID_SEPARATOR)
            .map(str::to_string)
            .or_else(|| match surface {
                Some(bot) if subbot_id == WORKER_NAME => Some(bot.id.clone()),
                _ => None,
            });
        let subbot = match owned_by_id {
            Some(owner) => {
                let bot = self
                    .workspace
                    .bot(&owner)
                    .map_err(failed)?
                    .ok_or_else(|| RpcError::Failed(format!("no such bot: {owner}")))?;
                subs::worker(&rows, &bot)
            }
            None => match rows.iter().find(|row| row.id == subbot_id) {
                Some(row) => row.clone(),
                None => return Err(RpcError::Failed(format!("no such subbot: {subbot_id}"))),
            },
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
            scope: SubbotScope,
            #[serde(default)]
            owner_bot_id: Option<String>,
            #[serde(default)]
            device_id: Option<String>,
            #[serde(default)]
            model: Option<SubbotModel>,
            /// What it remembers between tasks. Omitted is `inherit`: the
            /// parent bot's memory, which is what a thread always read.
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
        let name = p.name.trim();
        subs::check_name(name).map_err(failed)?;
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
            name: name.to_string(),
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
        let p: Params = super::parse_params(params)?;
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
            // The worker is a bot's reserved identity: its id and name are what
            // every thread that names nothing resolves to. Renaming it would
            // leave a row under the worker's id that no longer answers to the
            // reserved name — a phantom subbot sharing the bot's home — so the
            // name is refused like the worker's other fixed fields.
            Some(_) if subbot.is_worker() => {
                return Err(RpcError::Failed(format!(
                    "the {WORKER_NAME} keeps its name: it is what a thread that names no subbot \
                     runs, so renaming it would leave a second identity under {} — name a subbot \
                     of its own instead",
                    subbot.id
                )));
            }
            Some(name) => {
                subs::check_name(name).map_err(failed)?;
                Some(name.trim().to_string())
            }
            None => None,
        };
        if let Some(model) = p.model.as_ref() {
            self.check_model(ceiling.as_ref(), model).await?;
        }
        if let Some(memory) = p.memory {
            // The worker is the bot: its memory is the bot's own files, and a
            // policy that pointed anywhere else would be a second memory for the
            // same identity. Changing what the bot remembers is editing the bot.
            if subbot.is_worker() && memory != SubbotMemory::Inherit {
                return Err(RpcError::Failed(format!(
                    "the {WORKER_NAME} remembers with its bot: its memory is the bot's own \
                     `MEMORY.md` and `memory/` — edit those, or configure a subbot of its own"
                )));
            }
        }
        // The worker's skills and MCP servers are its parent bot's: it does not
        // hold a list of its own to edit, so naming one is refused rather than
        // written where nothing reads it.
        let skills = match p.skills.as_ref() {
            Some(_) if subbot.is_worker() => {
                return Err(RpcError::Failed(format!(
                    "the {WORKER_NAME} runs with its bot's skills: configure the bot instead (`SetBotSkills`)"
                )));
            }
            Some(skills) => Some(self.check_skills(ceiling.as_ref(), skills)?),
            None => None,
        };
        let servers = match p.mcp_servers.as_ref() {
            Some(_) if subbot.is_worker() => {
                return Err(RpcError::Failed(format!(
                    "the {WORKER_NAME} runs with its bot's MCP servers: configure the bot instead (`SetBotMcpServers`)"
                )));
            }
            Some(servers) => Some(self.check_mcp_servers(ceiling.as_ref(), servers)?),
            None => None,
        };
        // The worker is implicit until somebody configures it: the first write
        // makes its row, which is where the overrides live (its home, skills
        // and MCP servers stay its parent bot's — only the model configuration
        // and the capability flag are the worker's own).
        if subbot.is_worker() && self.workspace.subbot(&subbot.id).map_err(failed)?.is_none() {
            self.workspace.upsert_subbot(&subbot).map_err(failed)?;
        }
        if let Some(name) = name.as_deref() {
            self.workspace
                .rename_subbot(&subbot.id, name)
                .map_err(failed)?;
        }
        if let Some(model) = p.model.as_ref() {
            self.workspace
                .set_subbot_model(&subbot.id, model)
                .map_err(failed)?;
        }
        if let Some(memory) = p.memory {
            if !subbot.is_worker() {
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
    /// `SetRoleBinding {role, subbot?}` → `{roles}`: which subbot fills one
    /// workflow role for the whole account (ADR 0046 §5, issues #241, #310 and
    /// #365).
    ///
    /// A role is the same job whichever bot's workflow runs it, so the binding
    /// lives once, in Settings → Bots, rather than on each bot's row. `subbot`
    /// names the one that fills it — by id, id prefix or name, refused by name
    /// when no bot may run it; naming nothing (or a bot's `worker`) clears the
    /// role, and an unbound role falls back to each acting bot's own `worker`.
    /// There is no per-template level any more: a template declares its roles
    /// and the account answers each one once.
    pub(super) fn set_role_binding(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            role: String,
            #[serde(default)]
            subbot: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let role = zeron_proto::RoleBinding::clean_role(&p.role).map_err(RpcError::BadParams)?;
        let named = p
            .subbot
            .as_deref()
            .map(str::trim)
            .filter(|named| !named.is_empty());
        // The subbot is resolved against a bot it may act for: its owner, or —
        // for a shared one — the first live bot, because a shared subbot
        // answers for every bot and a worker belongs to the one bot that named
        // it. A shared subbot that no bot may run is still bindable: every bot
        // clamps it to its own capability at run time.
        let subbot = match named {
            Some(named) => {
                let rows = self.subbot_rows()?;
                let bots = self.workspace.read_bots().map_err(failed)?;
                let candidate = rows
            .iter()
                    .find(|row| row.id == named || row.name.trim() == named)
                    .or_else(|| {
                        let prefix: Vec<&Subbot> = rows
                            .iter()
                            .filter(|row| row.id.starts_with(named))
            .collect();
                        match prefix.as_slice() {
                            [one] => Some(*one),
                            _ => None,
        }
        });
                let owner = candidate
                    .and_then(|row| row.owner_bot_id.as_deref())
                    .and_then(|owner| bots.iter().find(|bot| bot.id == owner))
                    .or_else(|| bots.first());
                let Some(owner) = owner else {
                    return Err(RpcError::Failed(
                        "no bot is here to run a subbot: make a bot before binding its roles"
                            .into(),
                    ));
                };
                Some(subs::resolve(&rows, owner, Some(named)).map_err(failed)?)
            }
            None => None,
        };
        // The worker is the fallback, not a binding of its own: naming one is
        // the person saying "nobody in particular", which is the unbound role.
        let subbot = subbot.filter(|subbot| !subbot.is_worker());
        self.workspace
            .set_role_binding(&role, subbot.as_ref().map(|subbot| subbot.id.as_str()))
            .map_err(failed)?;
        tracing::info!(%role, subbot = subbot.as_ref().map(|s| s.id.as_str()).unwrap_or("worker"),
            "a workflow role binding was set");
        RpcReply::value(&serde_json::json!({ "roles": self.role_binding_views() }))
    }

    /// `ListRoleBindings {}` → `{roles}`: every role the account's workflow
    /// templates name, with the subbot bound to it (if any) and the templates
    /// that ask for it — plus any role bound here that no template names any
    /// more, kept so it can be cleared (ADR 0046 §5, issue #365).
    ///
    /// The templates are read from the bots on this device's home folders, so a
    /// workflow a bot wrote is as much an answer as the bundled one. A role no
    /// template names any more still lists, saying so, which is the only way a
    /// leftover binding can be found and cleared.
    pub(super) fn list_role_bindings(&self) -> Result<RpcReply, RpcError> {
        RpcReply::value(&serde_json::json!({ "roles": self.role_binding_views() }))
    }

    /// Every role the account's templates name, by the subbot bound to it and
    /// the templates asking for it — and the leftover bindings after them.
    fn role_binding_views(&self) -> Vec<serde_json::Value> {
        use std::collections::BTreeMap;
        let bindings = self.workspace.read_role_bindings().unwrap_or_default();
        // The role name as a template spelled it, and the templates that ask
        // for it (one per id, in the order the bots are read).
        let mut named: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
        let bots = self.workspace.read_bots().unwrap_or_default();
        let store = self.bot_store();
        for bot in &bots {
            let library = crate::workflows::TemplateLibrary::for_bot_home(&store.home(&bot.id));
            for entry in library.entries() {
                for contract in &entry.template.contracts {
                    let Some(role) = contract.role.as_deref().map(str::trim) else {
                        continue;
                    };
                    if role.is_empty() {
                        continue;
                    }
                    let key = role.to_lowercase();
                    let (_, templates) = named
                        .entry(key)
                        .or_insert_with(|| (role.to_string(), Vec::new()));
                    if !templates
                        .iter()
                        .any(|seen| seen.eq_ignore_ascii_case(&entry.template.id))
                    {
                        templates.push(entry.template.id.clone());
                }
            }
        }
        }
        let mut out: Vec<serde_json::Value> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for (key, (role, templates)) in &named {
            seen.push(key.clone());
            let bound = bindings
            .iter()
                .find(|binding| binding.answers(role))
                .map(|binding| binding.subbot_id.as_str());
            out.push(serde_json::json!({
                "role": role,
                "subbotId": bound,
                "templates": templates,
            }));
        }
        for binding in &bindings {
            if seen
                .iter()
                .any(|key| key.eq_ignore_ascii_case(&binding.role))
            {
                continue;
            }
            out.push(serde_json::json!({
                "role": binding.role,
                "subbotId": binding.subbot_id,
                "templates": Vec::<String>::new(),
            }));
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
        if subbot.is_worker() {
            return Err(RpcError::Failed(format!(
                "the {WORKER_NAME} cannot be done: it is what a thread that names no subbot runs"
            )));
        }
        self.workspace
            .set_subbot_done(&subbot.id, p.done)
            .map_err(failed)?;
        RpcReply::value(&self.workspace.subbot(&subbot.id).map_err(failed)?)
    }
}

fn failed(error: impl std::fmt::Display) -> RpcError {
    RpcError::Failed(error.to_string())
}
