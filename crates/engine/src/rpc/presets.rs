//! Preset recipes on the IPC surface (issue #640, phase 2 of #634).
//!
//! A preset is a synced registry row whose declared items are a bot's main
//! model (`backend`), its `threads` setting, and workflow role bindings (with
//! each role's optional model). Two rules are enforced here rather than left to
//! a caller:
//!
//! - **Only declared items change.** Preview and apply walk exactly what the
//!   preset declares; an undeclared item is never written, even to the same
//!   value. Roles not named by the preset are left alone.
//! - **Preview before apply.** `PreviewPresetApply` returns the structured
//!   difference (what changes, what stays) without writing anything;
//!   `ApplyPreset` recomputes and returns the same difference with the updated
//!   bot. Creating a new bot can apply a preset in the same breath because
//!   there is nothing to collide with — all declared items are applied.
//!
//! The engine-seeded **Default** preset is what every new bot is born from
//! (issue #1081): a create that names no preset applies it, and a workspace's
//! row is the recipe a person edits here — it is not duplicated to be changed
//! and it cannot be deleted. `DuplicatePreset` still makes an independent copy
//! for a second recipe.

use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};

use zeron_proto::{
    Bot, BotBinding, BotThreads, Preset, PresetRoleBinding, RoleBinding, WORKER_ID_SEPARATOR,
    WORKER_NAME,
};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;
use crate::EngineError;
use crate::presets as recipes;
use crate::subbots as subs;

/// One role binding the preset will write onto the target bot, already
/// resolved to the canonical subbot id where one exists.
#[derive(Debug, Clone)]
pub(super) struct RoleWrite {
    pub role: String,
    /// `None` means the bot itself (no named identity).
    pub subbot_id: Option<String>,
    /// `None` means the role inherits the model below.
    pub model: Option<BotBinding>,
}

/// What a new bot takes from a selected preset before its row is written.
pub(super) struct PreparedPreset {
    pub roles: Vec<RoleWrite>,
}

fn failed(error: EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}

/// Normalize a binding the way every other binding write does: an empty model
/// string is "not pinned", not a model id of its own.
fn clean_binding(mut binding: BotBinding) -> BotBinding {
    binding.model = binding
        .model
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty());
    binding
}

/// Clean a declared threads setting. An empty declaration — including a legacy
/// payload carrying only the removed `readOnly` field — is no declaration at
/// all, so applying the preset leaves the bot's threads setting alone.
fn clean_threads(mut threads: BotThreads) -> Option<BotThreads> {
    threads.model = threads.model.map(clean_binding);
    (!threads.is_empty()).then_some(threads)
}

fn clean_tool_profile(mut profile: zeron_proto::BotToolProfile) -> Result<zeron_proto::BotToolProfile, String> {
    profile.validate()?;
    profile.normalize();
    Ok(profile)
}

fn clean_role_models(roles: Vec<PresetRoleBinding>) -> Vec<PresetRoleBinding> {
    roles
        .into_iter()
        .map(|mut binding| {
            binding.model = binding.model.map(clean_binding);
            binding
        })
        .collect()
}

fn is_worker_alias(bot: &Bot, named: &str) -> bool {
    named.eq_ignore_ascii_case(WORKER_NAME)
        || named == format!("{}{WORKER_ID_SEPARATOR}", bot.id)
}

impl EngineRpc {
    pub(super) fn preset_rows(&self) -> Result<Vec<Preset>, RpcError> {
        self.workspace.read_presets().map_err(failed)
    }

    pub(super) fn resolve_preset(&self, named: &str) -> Result<Preset, RpcError> {
        // (The Default preset stands in for a workspace that has not seeded its
        // row yet — a profile written before #1081 — so applying or duplicating
        // it by name always answers.)
        let rows = self.listed_presets(self.preset_rows()?);
        recipes::resolve(&rows, named).cloned().map_err(failed)
    }

    /// Make sure every model a preset names is offered by this device exactly
    /// as a bot's own binding is checked (native parity, never swapped).
    pub(super) async fn validate_preset_bindings(&self, preset: &Preset) -> Result<(), RpcError> {
        // Presets are account-level recipes, so a declared binding may belong
        // to a harness installed on another device. Check everything this
        // device can check, and leave a harness it lacks installed to the
        // device that has it (instead of a local binary-not-found refusal).
        if let Some(binding) = preset.backend.as_ref() {
            self.check_preset_binding(binding, false).await?;
        }
        if let Some(binding) = preset.threads.as_ref().and_then(|threads| threads.model.as_ref()) {
            self.check_preset_binding(binding, false).await?;
        }
        for binding in &preset.roles {
            if let Some(model) = binding.model.as_ref() {
                // A role is a model binding where it is used: a work role runs a
                // standard model, a decision role may name a Decision Model
                // (Gemini, Jev, …), capability checked through the catalog.
                self.check_preset_binding(model, true).await?;
            }
        }
        Ok(())
    }

    /// Resolve one declared role's subbot against the target bot. A named
    /// subbot that exists is canonicalized to its id; the legacy `worker`
    /// alias is the bot itself (no identity); a name nothing answers yet is
    /// kept as written so a recipe can name a subbot before it is created
    /// (which is how the retired Development recipe named `implementer` and
    /// `reviewer`). A subbot that belongs to someone else, is retired, or
    /// fits several is refused by name before anything is written.
    fn resolve_preset_role_subbot(
        &self,
        bot: &Bot,
        declared: Option<&str>,
    ) -> Result<Option<String>, RpcError> {
        let Some(declared) = declared.map(str::trim).filter(|named| !named.is_empty()) else {
            return Ok(None);
        };
        if is_worker_alias(bot, declared) {
            return Ok(None);
        }
        let rows = self.subbot_rows()?;
        match subs::resolve(&rows, bot, Some(declared)) {
            Ok(Some(subbot)) => Ok(Some(subbot.id)),
            Ok(None) => Ok(None),
            Err(error) => {
                let message = error.to_string();
                if message.starts_with("no such subbot:") {
                    Ok(Some(declared.to_string()))
                } else {
                    Err(failed(error))
                }
            }
        }
    }

    /// The role writes a preset declares, resolved for `bot`. Roles the
    /// preset does not name are absent, so applying leaves them untouched.
    pub(super) fn prepare_preset_roles(
        &self,
        preset: &Preset,
        bot: &Bot,
    ) -> Result<Vec<RoleWrite>, RpcError> {
        let mut out = Vec::new();
        for binding in &preset.roles {
            let role = RoleBinding::clean_role(&binding.role).map_err(RpcError::BadParams)?;
            let subbot_id = self.resolve_preset_role_subbot(bot, binding.subbot_id.as_deref())?;
            out.push(RoleWrite {
                role,
                subbot_id,
                model: binding.model.clone(),
            });
        }
        Ok(out)
    }

    /// Write the preset's role bindings onto an existing bot, for the roles
    /// the preset declares only. Each declared role is written whole: its
    /// identity and its model both become what the preset says (an omitted
    /// model hands the role back to the layer below, never keeps a stale one).
    pub(super) fn apply_preset_roles(&self, bot_id: &str, roles: &[RoleWrite]) -> Result<(), RpcError> {
        for write in roles {
            self.workspace
                .write_role_binding(
                    Some(bot_id),
                    &write.role,
                    Some(write.subbot_id.as_deref()),
                    Some(write.model.as_ref()),
                )
                .map_err(failed)?;
        }
        Ok(())
    }

    /// Validate and clean a preset selected for a new bot, along with the role
    /// writes it will make. `bot` is the not-yet-written row (only its id,
    /// name and device matter for subbot resolution).
    pub(super) async fn prepare_preset_for_new_bot(
        &self,
        preset: &Preset,
        bot: &Bot,
    ) -> Result<PreparedPreset, RpcError> {
        self.validate_preset_bindings(preset).await?;
        let roles = self.prepare_preset_roles(preset, bot)?;
        Ok(PreparedPreset { roles })
    }

    /// The structured difference applying `preset` to `bot` would make. Only
    /// declared items appear; each says whether it changes and its before/after
    /// value. `hasChanges` is false when every declared item is already equal.
    fn preset_changes(&self, preset: &Preset, bot: &Bot) -> Result<Vec<Value>, RpcError> {
        let bindings = self.workspace.read_role_bindings().map_err(failed)?;
        let mut changes = Vec::new();
        if let Some(backend) = preset.backend.as_ref() {
            let changed = &bot.backend != backend;
            changes.push(json!({
                "item": "backend",
                "changed": changed,
                "status": if changed { "changed" } else { "unchanged" },
                "before": bot.backend,
                "after": backend,
            }));
        }
        if let Some(threads) = preset.threads.as_ref() {
            let changed = &bot.threads != threads;
            changes.push(json!({
                "item": "threads",
                "changed": changed,
                "status": if changed { "changed" } else { "unchanged" },
                "before": bot.threads,
                "after": threads,
            }));
        }
        if let Some(tool_profile) = preset.tool_profile.as_ref() {
            let changed = &bot.tool_profile != tool_profile;
            changes.push(json!({
                "item": "toolProfile",
                "changed": changed,
                "status": if changed { "changed" } else { "unchanged" },
                "before": bot.tool_profile,
                "after": tool_profile,
            }));
        }
        for binding in &preset.roles {
            let role = RoleBinding::clean_role(&binding.role).map_err(RpcError::BadParams)?;
            let current = bindings
                .iter()
                .find(|row| row.overrides(&bot.id) && row.answers(&role));
            let before_subbot = current
                .map(|row| row.subbot_id.as_str())
                .filter(|id| !id.trim().is_empty());
            let before_model = current.and_then(|row| row.model.clone());
            let after_subbot = self.resolve_preset_role_subbot(bot, binding.subbot_id.as_deref())?;
            let changed = before_subbot != after_subbot.as_deref()
                || before_model != binding.model;
            changes.push(json!({
                "item": "role",
                "role": role,
                "changed": changed,
                "status": if changed { "changed" } else { "unchanged" },
                "before": {
                    "subbotId": before_subbot,
                    "model": before_model,
                },
                "after": {
                    "subbotId": after_subbot,
                    "model": binding.model,
                },
            }));
        }
        Ok(changes)
    }

    /// `ListPresets {}` → `{presets}`: every preset row (the Default recipe
    /// first, then by name). Read-only and the same for every caller.
    pub(super) fn list_presets(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        let _: serde_json::Map<String, Value> = super::parse_params(params)?;
        let presets = self.listed_presets(self.preset_rows()?);
        RpcReply::value(&json!({ "presets": presets }))
    }

    /// `CreatePreset {presetId?, name, description?, backend?, threads?,
    /// roles?}` → the preset row. `presetId` is derived from the name when
    /// omitted; an id already used is refused by name.
    pub(super) async fn create_preset(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default, alias = "id")]
            preset_id: Option<String>,
            name: String,
            #[serde(default)]
            description: Option<String>,
            #[serde(default)]
            backend: Option<BotBinding>,
            #[serde(default)]
            threads: Option<BotThreads>,
            #[serde(default)]
            tool_profile: Option<zeron_proto::BotToolProfile>,
            #[serde(default)]
            roles: Vec<PresetRoleBinding>,
        }
        let p: Params = super::parse_params(params)?;
        let name = recipes::clean_name(&p.name).map_err(RpcError::BadParams)?;
        let description =
            recipes::clean_description(p.description.as_deref()).map_err(RpcError::BadParams)?;
        let backend = p.backend.map(clean_binding);
        let threads = p.threads.and_then(clean_threads);
        let tool_profile = p
            .tool_profile
            .map(clean_tool_profile)
            .transpose()
            .map_err(RpcError::BadParams)?;
        let roles = recipes::clean_roles(clean_role_models(p.roles)).map_err(RpcError::BadParams)?;
        let id = match p.preset_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) => {
                let id = recipes::clean_id(id).map_err(RpcError::BadParams)?;
                if self.workspace.preset(&id).map_err(failed)?.is_some() {
                    return Err(RpcError::Failed(format!(
                        "preset {id} already exists: choose another id or update it"
                    )));
                }
                id
            }
            None => {
                let base = recipes::id_from_name(&name);
                let mut candidate = base.clone();
                let mut suffix = 2;
                while self.workspace.preset(&candidate).map_err(failed)?.is_some() {
                    candidate = format!("{base}-{suffix}");
                    suffix += 1;
                }
                candidate
            }
        };
        let preset = Preset {
            id,
            name,
            description,
            backend,
            threads,
            tool_profile,
            roles,
            bundled: false,
            created_at: Utc::now(),
            updated_at: None,
        };
        self.validate_preset_bindings(&preset).await?;
        self.workspace.upsert_preset(&preset).map_err(failed)?;
        let saved = self
            .workspace
            .preset(&preset.id)
            .map_err(failed)?
            .unwrap_or(preset);
        RpcReply::value(&saved)
    }

    /// `UpdatePreset {presetId, name?, description?, clearDescription?,
    /// backend?, clearBackend?, threads?, clearThreads?, roles?}` → the preset
    /// row. Omitted fields keep what the preset has; clear flags undeclare an
    /// item. The Default preset is edited in place (issue #1081): it is what a
    /// new bot is born from, so a person changes the recipe rather than
    /// duplicating it.
    pub(super) async fn update_preset(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(alias = "preset", alias = "id")]
            preset_id: String,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            description: Option<String>,
            #[serde(default)]
            clear_description: bool,
            #[serde(default)]
            backend: Option<BotBinding>,
            #[serde(default)]
            clear_backend: bool,
            #[serde(default)]
            threads: Option<BotThreads>,
            #[serde(default)]
            clear_threads: bool,
            #[serde(default)]
            tool_profile: Option<zeron_proto::BotToolProfile>,
            #[serde(default)]
            clear_tool_profile: bool,
            #[serde(default)]
            roles: Option<Vec<PresetRoleBinding>>,
        }
        let p: Params = super::parse_params(params)?;
        let mut preset = match p
            .preset_id
            .trim()
            .eq_ignore_ascii_case(zeron_proto::DEFAULT_PRESET_ID)
        {
            true => self.default_preset()?,
            false => self.resolve_preset(&p.preset_id)?,
        };
        if p.description.is_some() && p.clear_description {
            return Err(RpcError::BadParams(
                "description and clearDescription say two things: write one, or take it away"
                    .into(),
            ));
        }
        if p.backend.is_some() && p.clear_backend {
            return Err(RpcError::BadParams(
                "backend and clearBackend say two things: declare a model, or undeclare it"
                    .into(),
            ));
        }
        if p.threads.is_some() && p.clear_threads {
            return Err(RpcError::BadParams(
                "threads and clearThreads say two things: declare the setting, or undeclare it"
                    .into(),
            ));
        }
        if p.tool_profile.is_some() && p.clear_tool_profile {
            return Err(RpcError::BadParams(
                "toolProfile and clearToolProfile say two things: declare it, or take it away"
                    .into(),
            ));
        }
        let mut changed = false;
        if let Some(name) = p.name.as_deref() {
            preset.name = recipes::clean_name(name).map_err(RpcError::BadParams)?;
            changed = true;
        }
        if p.clear_description {
            preset.description = None;
            changed = true;
        } else if let Some(description) = p.description.as_deref() {
            preset.description =
                recipes::clean_description(Some(description)).map_err(RpcError::BadParams)?;
            changed = true;
        }
        if p.clear_backend {
            preset.backend = None;
            changed = true;
        } else if let Some(backend) = p.backend {
            let backend = clean_binding(backend);
            self.check_preset_binding(&backend, false).await?;
            preset.backend = Some(backend);
            changed = true;
        }
        if p.clear_threads {
            preset.threads = None;
            changed = true;
        } else if let Some(threads) = p.threads {
            let threads = clean_threads(threads);
            if let Some(model) = threads.as_ref().and_then(|threads| threads.model.as_ref()) {
                self.check_preset_binding(model, false).await?;
            }
            preset.threads = threads;
            changed = true;
        }
        if p.clear_tool_profile {
            preset.tool_profile = None;
            changed = true;
        } else if let Some(tool_profile) = p.tool_profile {
            preset.tool_profile =
                Some(clean_tool_profile(tool_profile).map_err(RpcError::BadParams)?);
            changed = true;
        }
        if let Some(roles) = p.roles {
            let roles =
                recipes::clean_roles(clean_role_models(roles)).map_err(RpcError::BadParams)?;
            for binding in &roles {
                if let Some(model) = binding.model.as_ref() {
                    self.check_preset_binding(model, true).await?;
                }
            }
            preset.roles = roles;
            changed = true;
        }
        if !changed {
            return RpcReply::value(&preset);
        }
        preset.updated_at = Some(Utc::now());
        self.workspace.upsert_preset(&preset).map_err(failed)?;
        let saved = self
            .workspace
            .preset(&preset.id)
            .map_err(failed)?
            .unwrap_or(preset);
        RpcReply::value(&saved)
    }

    /// `DuplicatePreset {presetId, name?, newPresetId?}` → the new editable
    /// preset row, carrying the source's declared items. The Default preset is
    /// copied this way for a second recipe; editing Default itself needs no
    /// copy (issue #1081).
    pub(super) fn duplicate_preset(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(alias = "preset", alias = "source", alias = "from")]
            preset_id: String,
            #[serde(default)]
            name: Option<String>,
            #[serde(default, alias = "id")]
            new_preset_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let source = self.resolve_preset(&p.preset_id)?;
        let name = match p.name.as_deref() {
            Some(name) => recipes::clean_name(name).map_err(RpcError::BadParams)?,
            None => recipes::clean_name(&format!("{} copy", source.name.trim()))
                .map_err(RpcError::BadParams)?,
        };
        let id = match p
            .new_preset_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            Some(id) => {
                let id = recipes::clean_id(id).map_err(RpcError::BadParams)?;
                if self.workspace.preset(&id).map_err(failed)?.is_some() {
                    return Err(RpcError::Failed(format!(
                        "preset {id} already exists: choose another id for the copy"
                    )));
                }
                id
            }
            None => {
                let base = recipes::id_from_name(&name);
                let mut candidate = base.clone();
                let mut suffix = 2;
                while self.workspace.preset(&candidate).map_err(failed)?.is_some() {
                    candidate = format!("{base}-{suffix}");
                    suffix += 1;
                }
                candidate
            }
        };
        let copy = Preset {
            id,
            name,
            description: source.description.clone(),
            backend: source.backend.clone(),
            threads: source.threads.clone(),
            tool_profile: source.tool_profile.clone(),
            roles: source.roles.clone(),
            bundled: false,
            created_at: Utc::now(),
            updated_at: None,
        };
        self.workspace.upsert_preset(&copy).map_err(failed)?;
        let saved = self
            .workspace
            .preset(&copy.id)
            .map_err(failed)?
            .unwrap_or(copy);
        RpcReply::value(&saved)
    }

    /// `DeletePreset {presetId}` → `{deleted}`. The Default preset is refused:
    /// it is what a new bot is born from, so it is edited rather than removed
    /// (issue #1081).
    pub(super) fn delete_preset(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(alias = "preset", alias = "id")]
            preset_id: String,
        }
        let p: Params = super::parse_params(params)?;
        if p.preset_id
            .trim()
            .eq_ignore_ascii_case(zeron_proto::DEFAULT_PRESET_ID)
        {
            return Err(RpcError::Failed(
                "the Default preset is what every new bot starts from and cannot be deleted: edit it instead".into(),
            ));
        }
        let preset = self.resolve_preset(&p.preset_id)?;
        let deleted = self.workspace.delete_preset(&preset.id).map_err(failed)?;
        RpcReply::value(&json!({
            "deleted": deleted,
            "presetId": preset.id,
        }))
    }

    /// `PreviewPresetApply {presetId, botId}` → `{presetId, botId, changes,
    /// hasChanges}`: what applying the preset to the bot would change, with no
    /// write anywhere. This is the difference a person sees before applying.
    pub(super) async fn preview_preset_apply(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(alias = "preset")]
            preset_id: String,
            #[serde(alias = "bot")]
            bot_id: String,
        }
        let p: Params = super::parse_params(params)?;
        let preset = self.resolve_preset(&p.preset_id)?;
        let bot = self
            .workspace
            .bot(&p.bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", p.bot_id)))?;
        self.validate_preset_bindings(&preset).await?;
        let changes = self.preset_changes(&preset, &bot)?;
        let has_changes = changes
            .iter()
            .any(|change| change["changed"].as_bool() == Some(true));
        RpcReply::value(&json!({
            "presetId": preset.id,
            "presetName": preset.name,
            "botId": bot.id,
            "changes": changes,
            "hasChanges": has_changes,
        }))
    }

    /// `ApplyPreset {presetId, botId}` → `{bot, presetId, changes,
    /// hasChanges}`: apply exactly the items the preset declares, leaving
    /// every undeclared item (and every role not named) untouched. All checks
    /// happen before the first write, so a refused apply changes nothing.
    pub(super) async fn apply_preset(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(alias = "preset")]
            preset_id: String,
            #[serde(alias = "bot")]
            bot_id: String,
        }
        let p: Params = super::parse_params(params)?;
        let preset = self.resolve_preset(&p.preset_id)?;
        let bot = self
            .workspace
            .bot(&p.bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", p.bot_id)))?;
        self.validate_preset_bindings(&preset).await?;
        let changes = self.preset_changes(&preset, &bot)?;
        let has_changes = changes
            .iter()
            .any(|change| change["changed"].as_bool() == Some(true));
        let roles = self.prepare_preset_roles(&preset, &bot)?;
        if let Some(backend) = preset.backend.as_ref() {
            self.workspace
                .set_bot_backend(&bot.id, backend)
                .map_err(failed)?;
            // Match `SetBotBinding`: the bot's user-facing chats carry the
            // binding the next turn actually runs, unless a turn is in flight.
            let updated = self
                .workspace
                .bot(&bot.id)
                .map_err(failed)?
                .unwrap_or_else(|| bot.clone());
            let config = crate::bots::conversation_config(
                &self.conversation_binding_for(&updated),
            );
            for chat_id in self.bot_user_chat_ids(&updated)? {
                if self.sessions.turn_in_flight(&chat_id) {
                    continue;
                }
                self.workspace
                    .set_chat_config(&chat_id, &config)
                    .map_err(failed)?;
            }
        }
        if let Some(threads) = preset.threads.as_ref() {
            self.workspace
                .set_bot_threads(&bot.id, threads)
                .map_err(failed)?;
        }
        if let Some(tool_profile) = preset.tool_profile.as_ref() {
            self.workspace
                .set_bot_tool_profile(&bot.id, tool_profile)
                .map_err(failed)?;
        }
        self.apply_preset_roles(&bot.id, &roles)?;
        let updated = self
            .workspace
            .bot(&bot.id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {}", bot.id)))?;
        RpcReply::value(&json!({
            "bot": updated,
            "presetId": preset.id,
            "presetName": preset.name,
            "changes": changes,
            "hasChanges": has_changes,
        }))
    }

    /// Resolve an optional preset named by a create call: the one named, or the
    /// Default preset when the caller names none (issue #1081).
    pub(super) fn preset_for_create(
        &self,
        named: Option<&str>,
    ) -> Result<Preset, RpcError> {
        match named.map(str::trim).filter(|named| !named.is_empty()) {
            Some(named) => self.resolve_preset(named),
            // No preset named: the **Default** preset is what a new bot is born
            // from (issue #1081). A workspace that has no `default` row yet (a
            // profile written before the engine seeded one) gets the engine's
            // own copy, so a bot is never born from nothing.
            None => self.default_preset(),
        }
    }

    /// The Default preset: this workspace's row when it has one (the person's
    /// edits are the recipe), else the engine's own copy as it ships.
    pub(super) fn default_preset(&self) -> Result<Preset, RpcError> {
        if let Some(preset) = self
            .workspace
            .preset(zeron_proto::DEFAULT_PRESET_ID)
            .map_err(failed)?
        {
            return Ok(preset);
        }
        Ok(zeron_proto::default_preset(Utc::now()))
    }

    /// The Default preset as a listing names it: the row, or the engine's copy
    /// for a workspace that has not seeded one.
    fn listed_presets(&self, mut presets: Vec<Preset>) -> Vec<Preset> {
        if !presets
            .iter()
            .any(|preset| preset.id == zeron_proto::DEFAULT_PRESET_ID)
        {
            presets.insert(0, zeron_proto::default_preset(Utc::now()));
        }
        presets
    }
}
