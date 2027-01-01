//! The settings bot's own tools: make a bot, read or change its binding, rename
//! one, delete one.
//!
//! Bot creation is a conversation, not a form (design 3.9, issue 39): the engine
//! ships one bot — Settings — and this is how it makes the others. Two things
//! are the engine's rather than these tools': only the settings bot's own
//! conversation may call them ([`methods::NEW_BOT`], [`methods::BOT_SETTINGS`],
//! and `DeleteBot`'s refusal of the settings bot itself), and a new bot's id,
//! home, conversation and greeting are made by the engine, so nothing here has
//! to be trusted with them.
//!
//! The subbot tools (ADR 0046, issue #306) are the same surface one step down:
//! `create_subbot` and `configure_subbot` make the identities a bot's threads
//! run as, `set_role_binding` says which one fills a workflow role for the whole
//! account (the step that makes a template's `implementer`/`reviewer` real), and
//! `list_subbots` reads what is there. What the engine keeps is the same list: ids and homes, the parent
//! bot as the capability ceiling, and the refusals by name (a retired subbot,
//! another bot's own, the reserved `worker`). Nothing here retires a subbot —
//! `SetSubbotDone` stays the app's, since a retired row is the person's call.
//!
//! The skills the settings bot ships with (`create-bot`, `configure-model`,
//! `delete-bot`, `create-subbot`, under its home's `.agents/skills/`) are where
//! the *discipline* lives — make a first version and say what you assumed,
//! never guess a model id, confirm a delete in the person's words, give a
//! reviewer `readOnly` and bind the roles. These descriptions only say what the
//! tool does.

use anyhow::anyhow;
use serde::Deserialize;
use serde_json::{Value, json};
use zeron_rpc::methods;

use super::Tools;

pub(super) const CREATE_BOT: &str = "create_bot";
pub(super) const READ_BOT_MODEL_DEFAULT: &str = "read_bot_model_default";
pub(super) const SET_BOT_MODEL_DEFAULT_TOOL: &str = "set_bot_model_default";
pub(super) const CONFIGURE_BOT_MODEL: &str = "configure_bot_model";
pub(super) const CONFIGURE_BOT_CAPABILITIES: &str = "configure_bot_capabilities";
pub(super) const LIST_SHARED_SKILLS: &str = "list_shared_skills";
pub(super) const RENAME_BOT: &str = "rename_bot";
pub(super) const DELETE_BOT: &str = "delete_bot";
pub(super) const CREATE_SUBBOT: &str = "create_subbot";
pub(super) const CONFIGURE_SUBBOT: &str = "configure_subbot";
pub(super) const SET_ROLE_BINDING: &str = "set_role_binding";
pub(super) const LIST_ROLE_BINDINGS: &str = "list_role_bindings";
pub(super) const LIST_SUBBOTS: &str = "list_subbots";
pub(super) const GET_SUBBOT: &str = "get_subbot";
pub(super) const LINK_BOT_PROJECT: &str = "link_bot_project";
pub(super) const UNLINK_BOT_PROJECT: &str = "unlink_bot_project";
pub(super) const LIST_BOT_MODELS: &str = "list_bot_models";
pub(super) const READ_BOT_SETTINGS: &str = "read_bot_settings";
pub(super) const LIST_PRESETS: &str = "list_presets";
pub(super) const CREATE_PRESET: &str = "create_preset";
pub(super) const CONFIGURE_PRESET: &str = "configure_preset";
pub(super) const DUPLICATE_PRESET: &str = "duplicate_preset";
pub(super) const DELETE_PRESET: &str = "delete_preset";
pub(super) const PREVIEW_PRESET_APPLY: &str = "preview_preset_apply";
pub(super) const APPLY_PRESET: &str = "apply_preset";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CreateBotArgs {
    name: String,
    /// What the bot is for, in the person's words: the engine writes it as the
    /// new bot's `BOTS.md`, so it decides how that bot behaves.
    purpose: Option<String>,
    /// The agent it runs on. Optional: with no harness (and no shared bot
    /// default on this device) the Default preset's backend applies, and a
    /// device that pins none either lets the agent choose its own model.
    harness: Option<zeron_proto::HarnessId>,
    model: Option<String>,
    reasoning: Option<zeron_proto::ReasoningLevel>,
    /// Project ids (`list_projects`) the bot's threads may work in.
    #[serde(default)]
    projects: Vec<String>,
    /// A preset id, unique id prefix or exact name to apply at birth: every
    /// item the preset declares (backend, threads, workflow roles) is applied.
    /// Omitted: the **Default** preset applies (issue #1081).
    preset: Option<String>,
    /// The engine that should own the new bot. MCP bot creation is local-only
    /// (issue #1200): omit it, or name this engine's own device.
    device_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SetBotModelDefaultArgs {
    /// The harness the shared default runs on. Required unless `clear`.
    harness: Option<zeron_proto::HarnessId>,
    model: Option<String>,
    reasoning: Option<zeron_proto::ReasoningLevel>,
    /// Remove the shared default entirely; refuses to combine with a binding.
    #[serde(default)]
    clear: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ConfigureBotModelArgs {
    /// A bot's name or id; omitted means the settings bot itself.
    bot: Option<String>,
    /// Omitted: read the current binding and change nothing.
    harness: Option<zeron_proto::HarnessId>,
    model: Option<String>,
    reasoning: Option<zeron_proto::ReasoningLevel>,
    /// False leaves the device-wide skill list and MCP server snapshot out of
    /// the reply (issue #611); default true, as before.
    include_available: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ConfigureBotCapabilitiesArgs {
    /// A bot's name or id; omitted means the settings bot itself.
    bot: Option<String>,
    /// Library ids (`list_shared_skills`). Omitted: leave the skill set alone.
    /// An empty list detaches every shared skill.
    skills: Option<Vec<String>>,
    /// MCP server ids (`list_mcp_servers`). Omitted: leave the server set
    /// alone. An empty list detaches every one.
    mcp_servers: Option<Vec<String>>,
    /// Optional Crosspond tool profile: `default`, `full`, or a whole
    /// `{profile?, categories?}` object (issue #659). Omitted: leave it alone.
    tool_profile: Option<ToolProfileArg>,
    /// Optional Crosspond tool categories, written whole (`plugins`, `templates`,
    /// `themes`). Omitted: leave the category list alone; empty clears it.
    tool_categories: Option<Vec<String>>,
    /// False leaves the device-wide skill list and MCP server snapshot out of
    /// the reply (issue #611); default true, as before.
    include_available: Option<bool>,
}

/// The `toolProfile` argument to `configure_bot_capabilities`: either a named
/// profile (`default`/`full`) or a whole `{profile?, categories?}` object.
#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum ToolProfileArg {
    Name(String),
    Profile(zeron_proto::BotToolProfile),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RenameBotArgs {
    /// A bot's name or id; omitted means the settings bot itself.
    bot: Option<String>,
    name: String,
}

#[derive(Deserialize)]
pub(super) struct DeleteBotArgs {
    bot: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CreateSubbotArgs {
    name: String,
    /// When to use it, in the person's words (issue #452): the line a parent
    /// bot reads beside its name when it decides where work belongs.
    description: Option<String>,
    /// `own` (the default) for one bot's subbot, `shared` for one every bot may
    /// bind. The engine reads the same two words.
    scope: Option<String>,
    /// The bot an `own` subbot answers for: its id or exact name.
    owner: Option<String>,
    /// A model configuration of its own; leave all three out to run the bot's.
    harness: Option<zeron_proto::HarnessId>,
    model: Option<String>,
    reasoning: Option<zeron_proto::ReasoningLevel>,
    /// `off` (the default), `inherit` or `own`.
    memory: Option<String>,
    skills: Option<Vec<String>>,
    mcp_servers: Option<Vec<String>>,
    read_only: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ConfigureSubbotArgs {
    /// A subbot's id, its unique name, `<botId>:worker`, or `worker` with
    /// `bot` naming whose.
    subbot: String,
    /// Qualifies a bare `worker`: the bot whose worker it is, by id or exact name.
    bot: Option<String>,
    name: Option<String>,
    /// When to use it, in the person's words. Omitted keeps the one it has;
    /// `clearDescription` takes it away.
    description: Option<String>,
    #[serde(default)]
    clear_description: bool,
    harness: Option<zeron_proto::HarnessId>,
    model: Option<String>,
    reasoning: Option<zeron_proto::ReasoningLevel>,
    /// Hand it back to the bot's own model: the one thing that cannot be said by
    /// leaving fields out, since leaving the model out keeps the one it has.
    inherit_model: Option<bool>,
    memory: Option<String>,
    skills: Option<Vec<String>>,
    mcp_servers: Option<Vec<String>>,
    read_only: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SetRoleBindingArgs {
    /// The role, as a workflow template spells it (`implementer`, `reviewer`).
    role: String,
    /// The subbot that fills it, by id or unique name. Omitted keeps whatever
    /// the role has; clearing is explicit with `clearSubbot` (or naming
    /// `worker`). A role-only call reads and changes nothing (issue #608).
    subbot: Option<String>,
    /// The bot this binding is for, by id or exact name. Omitted: the
    /// account-level seed copied onto new bots at birth; existing bots are
    /// never re-bound by it (issue #641).
    bot: Option<String>,
    /// What the role runs in this scope — the agent it runs on. Omitted keeps
    /// the model a layer already set.
    harness: Option<zeron_proto::HarnessId>,
    model: Option<String>,
    reasoning: Option<zeron_proto::ReasoningLevel>,
    /// Take the identity away without touching the model.
    #[serde(default)]
    clear_subbot: bool,
    /// Hand the model back to the layer below, without touching the identity.
    #[serde(default)]
    clear_model: bool,
}

#[derive(Deserialize)]
pub(super) struct ListSubbotsArgs {
    bot: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct ListRoleBindingsArgs {
    /// A bot whose resolved view to read; omitted is the account-level seed.
    bot: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct GetSubbotArgs {
    /// A subbot's id, its unique name, `<botId>:worker`, or `worker` with `bot`.
    subbot: String,
    /// Qualifies a bare `worker` or scopes the lookup to one bot.
    bot: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LinkBotProjectArgs {
    /// The bot to link, by id or exact name.
    bot: String,
    /// Project id, unique id prefix, or exact name (`list_projects`).
    project: String,
    /// What the bot is to that project, one short line; omit to clear the role.
    role: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct UnlinkBotProjectArgs {
    /// The bot to unlink, by id or exact name.
    bot: String,
    /// Project id, unique id prefix, or exact name.
    project: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReadBotSettingsArgs {
    /// A bot's id, unique id prefix, or exact name; omitted is Settings itself.
    bot: Option<String>,
    /// True also returns the device-wide skill and MCP server listings.
    include_available: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CreatePresetArgs {
    name: String,
    description: Option<String>,
    /// The bot's main model this recipe declares. Omit to leave the bot's own.
    backend: Option<zeron_proto::BotBinding>,
    /// The bot's Threads setting this recipe declares. Omit to leave it alone.
    threads: Option<zeron_proto::BotThreads>,
    /// The optional Crosspond tool categories this recipe enables (issue #659).
    tool_profile: Option<zeron_proto::BotToolProfile>,
    /// Workflow roles this recipe declares: `{role, subbotId?, model?}`.
    #[serde(default)]
    roles: Vec<zeron_proto::PresetRoleBinding>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ConfigurePresetArgs {
    /// The preset's id, unique id prefix or exact name.
    preset: String,
    name: Option<String>,
    description: Option<String>,
    #[serde(default)]
    clear_description: bool,
    backend: Option<zeron_proto::BotBinding>,
    #[serde(default)]
    clear_backend: bool,
    threads: Option<zeron_proto::BotThreads>,
    #[serde(default)]
    clear_threads: bool,
    tool_profile: Option<zeron_proto::BotToolProfile>,
    #[serde(default)]
    clear_tool_profile: bool,
    /// Whole list replacement; empty undeclares every role.
    roles: Option<Vec<zeron_proto::PresetRoleBinding>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DuplicatePresetArgs {
    /// The source preset: id, unique prefix or exact name.
    preset: String,
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeletePresetArgs {
    preset: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PreviewPresetApplyArgs {
    preset: String,
    /// The bot to preview against: id or exact name.
    bot: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ApplyPresetArgs {
    preset: String,
    /// The bot to apply to: id or exact name.
    bot: String,
}

impl Tools {
    pub(super) async fn create_bot(&self, args: CreateBotArgs) -> anyhow::Result<Value> {
        let name = args.name.trim();
        anyhow::ensure!(!name.is_empty(), "a bot needs a name");
        if let Some(target) = args
            .device_id
            .as_deref()
            .map(str::trim)
            .filter(|target| !target.is_empty())
        {
            let local = self.zeron.local_device_id().await?;
            anyhow::ensure!(
                target == local,
                "bot creation over MCP is local-only: this engine is device `{local}`, so it cannot create a bot owned by `{target}`; create it on that computer, or omit deviceId to make it here"
            );
        }
        let preset = args
            .preset
            .as_deref()
            .map(str::trim)
            .filter(|preset| !preset.is_empty());
        // No harness and no preset is no longer a refusal (issue #1081): the
        // engine applies the Default preset, whose backend (or this device's
        // shared bot default) decides what the bot runs. Only a device with
        // neither has nothing to run.
        let mut params = json!({
            "name": name,
            "purpose": args.purpose,
            "harness": args.harness,
            "model": args.model,
            "reasoning": args.reasoning,
            "projects": args.projects,
        });
        if let Some(preset) = preset {
            params["preset"] = json!(preset);
        }
        let created = self
            .zeron
            .call_rpc(methods::NEW_BOT, params)
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to create bots: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "bot": created,
            "note": "Made. It is already in the sidebar and its conversation is open to one greeting turn, which it writes itself. Tell the person its name and what it runs on — do not make a second one to say the same thing.",
        }))
    }

    /// The shared default's `backend` as the engine answers it (null = none).
    async fn shared_bot_default_backend(&self) -> anyhow::Result<Value> {
        let read = self
            .zeron
            .call_rpc(methods::GET_BOT_MODEL_DEFAULT, json!({}))
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to read the shared bot default: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(read["backend"].clone())
    }

    /// Read the device's shared bot default: what an unpinned bot's own turns
    /// run before the harness's own default. Answered even when none is set,
    /// so Settings can say which of the two cases it is.
    pub(super) async fn read_bot_model_default(&self) -> anyhow::Result<Value> {
        let read = json!({ "backend": self.shared_bot_default_backend().await? });
        // `set` is the first distinction: no default at all (the harness's own
        // default decides) is not the same statement as a default that names a
        // harness and deliberately pins no model.
        let default = read["backend"].clone();
        let set = !default.is_null();
        let note = if !set {
            "No shared bot default is set on this device: a bot that pins no model runs its harness's own default. Say that, and do not name a model as though one were chosen."
        } else if default["model"].is_null() {
            "The shared bot default names a harness and no model: a bot that pins no model runs that harness and lets it choose its own model. It is not the same as no default at all."
        } else {
            "A new bot that pins no model copies this binding into its own row at creation. Existing bots are never touched by it."
        };
        Ok(json!({
            "set": set,
            "default": default,
            "note": note,
        }))
    }

    /// Set or clear the device's shared bot default (issue #607). The engine
    /// checks the binding exactly as a bot's own (`check_binding`): a harness
    /// this device does not run, or a model/effort it does not declare, is
    /// refused by name, never swapped. Clearing needs an explicit `clear` —
    /// naming nothing is refused here rather than silently clearing.
    pub(super) async fn set_bot_model_default(
        &self,
        args: SetBotModelDefaultArgs,
    ) -> anyhow::Result<Value> {
        let previous = self.shared_bot_default_backend().await?;
        let backend = if args.clear {
            anyhow::ensure!(
                args.harness.is_none() && args.model.is_none() && args.reasoning.is_none(),
                "`clear` removes the shared default and names no binding: drop harness/model/reasoning with it"
            );
            Value::Null
        } else {
            let Some(harness) = args.harness else {
                anyhow::bail!(
                    "nothing to change: name a `harness` (with its model/reasoning) to set the shared default, or `clear: true` to remove it"
                );
            };
            let model = args
                .model
                .map(|model| model.trim().to_string())
                .filter(|model| !model.is_empty());
            json!({ "harness": harness, "model": model, "reasoning": args.reasoning })
        };
        let saved = self
            .zeron
            .call_rpc(methods::SET_BOT_MODEL_DEFAULT, json!({ "backend": backend }))
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to change the shared bot default: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        let default = saved["backend"].clone();
        let set = !default.is_null();
        Ok(json!({
            "set": set,
            "default": default,
            "previous": previous,
            "note": if set {
                "Set. New bots that pin no model will copy this binding at creation; existing bots keep their own bindings."
            } else {
                "Cleared. No shared bot default is stored now: a new unpinned bot keeps its own binding and lets its harness choose; existing bots are untouched."
            },
        }))
    }

    /// Read a bot's binding, or change it. The engine refuses a model or effort
    /// level the harness does not declare (native parity: never guessed, never
    /// swapped), and applies a change to the bot's conversation at once.
    pub(super) async fn configure_bot_model(
        &self,
        args: ConfigureBotModelArgs,
    ) -> anyhow::Result<Value> {
        let include_available = args.include_available.unwrap_or(true);
        let current = self
            .zeron
            .call(
                methods::BOT_SETTINGS,
                json!({ "bot": args.bot, "includeAvailable": include_available }),
            )
            .await?;
        let Some(harness) = args.harness else {
            return Ok(json!({
                "bot": current,
                "note": "Nothing changed: say the current binding in the person's words (a binding with no model lets its harness choose; the shared bot default in read_bot_model_default is copied only at a new bot's creation).",
            }));
        };
        // A model the person cleared goes back to no model pinned, which is
        // `model: null` rather than `model: ""` (the engine refuses neither,
        // but an empty string reads as a pinned model that is not one). An
        // existing unpinned bot lets its harness choose; the shared default is
        // copied only at a new bot's creation.
        let model = args
            .model
            .map(|model| model.trim().to_string())
            .filter(|model| !model.is_empty());
        let bot_id = current["id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("BotSettings answered without an id"))?
            .to_string();
        let updated = self
            .zeron
            .call_rpc(
                methods::SET_BOT_BINDING,
                json!({
                    "botId": bot_id,
                    "backend": {
                        "harness": harness,
                        "model": model,
                        "reasoning": args.reasoning,
                    },
                }),
            )
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to change a bot's model: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "bot": updated,
            "previous": current,
            "note": "Applied to the bot and to its conversation: its next turn runs the new binding. A turn already running finishes on the old one.",
        }))
    }

    /// Read a bot's skills and MCP servers, or change either set.
    ///
    /// Both are per bot, and both are written whole: what is passed is the new
    /// set, not an addition to it. The engine refuses an id this device does not
    /// have, by name, so a typo is never kept as a promise — and answers with
    /// what the bot actually holds afterwards.
    pub(super) async fn configure_bot_capabilities(
        &self,
        args: ConfigureBotCapabilitiesArgs,
    ) -> anyhow::Result<Value> {
        let include_available = args.include_available.unwrap_or(true);
        let current = self
            .zeron
            .call(
                methods::BOT_SETTINGS,
                json!({ "bot": args.bot, "includeAvailable": include_available }),
            )
            .await?;
        let bot_id = current["id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("BotSettings answered without an id"))?
            .to_string();
        let mut profile_params = serde_json::Map::new();
        if let Some(arg) = args.tool_profile.as_ref() {
            match arg {
                ToolProfileArg::Name(word) => {
                    let parsed = zeron_proto::ZeronToolProfile::parse(word)
                        .ok_or_else(|| anyhow::anyhow!(
                            "`{word}` is not a Crosspond tool profile: use `default` or `full`"
                        ))?;
                    profile_params.insert("profile".into(), json!(parsed.as_str()));
                }
                ToolProfileArg::Profile(profile) => {
                    profile.validate().map_err(|error| anyhow::anyhow!(error))?;
                    profile_params
                        .insert("profile".into(), json!(profile.profile.as_str()));
                    profile_params.insert(
                        "categories".into(),
                        json!(profile.categories.iter().map(|c| c.as_str()).collect::<Vec<_>>()),
                    );
                }
            }
        }
        if let Some(categories) = args.tool_categories.as_ref() {
            if matches!(args.tool_profile, Some(ToolProfileArg::Profile(_))) {
                anyhow::bail!(
                    "toolProfile (object) and toolCategories say the same thing: use one"
                );
            }
            let mut words = Vec::new();
            for word in categories {
                let parsed = zeron_proto::ZeronToolCategory::parse(word).ok_or_else(|| {
                    anyhow::anyhow!(
                        "`{word}` is not a Crosspond tool category: use plugins, templates or themes"
                    )
                })?;
                words.push(parsed.as_str().to_owned());
            }
            profile_params.insert("categories".into(), json!(words));
        }
        let edits_profile = !profile_params.is_empty();
        if args.skills.is_none() && args.mcp_servers.is_none() && !edits_profile {
            return Ok(json!({
                "bot": current,
                "note": if include_available {
                    "Nothing changed: say what the bot holds now, and that `skills.available` is what this device could give it and `mcpServers.available` what it could attach. A bot with no attached server has no external MCP tools at all."
                } else {
                    "Nothing changed: say what the bot holds now. The device-wide `available` lists were left out (includeAvailable: false); pass includeAvailable: true when the person asks what this device could offer it."
                },
            }));
        }
        if let Some(skills) = args.skills.as_ref() {
            self.call_bot_set(methods::SET_BOT_SKILLS, &bot_id, "skills", json!(skills))
                .await?;
        }
        if let Some(servers) = args.mcp_servers.as_ref() {
            self.call_bot_set(
                methods::SET_BOT_MCP_SERVERS,
                &bot_id,
                "mcpServers",
                json!(servers),
            )
            .await?;
        }
        if edits_profile {
            let mut params = json!({ "botId": bot_id });
            for (key, value) in profile_params {
                params[key] = value;
            }
            self.zeron
                .call_rpc(methods::SET_BOT_TOOL_PROFILE, params)
                .await
                .map_err(|error| match error {
                    zeron_rpc::RpcError::UnknownMethod(_) => anyhow::anyhow!(
                        "This device's running Crosspond is too old to filter a bot's Crosspond tools: update Crosspond and restart it"
                    ),
                    other => anyhow::anyhow!("{other}"),
                })?;
        }
        let updated = self
            .zeron
            .call(methods::BOT_SETTINGS, json!({ "bot": bot_id }))
            .await?;
        Ok(json!({
            "bot": updated,
            "previous": {
                "skills": current["skills"],
                "mcpServers": current["mcpServers"],
                "toolProfile": current["toolProfile"],
            },
            "note": "Applied to the bot: its next turn — and every thread it starts — holds exactly these. A turn already running keeps what it started with. A toolProfile change makes a frozen tool list stale on the next run, so the next turn gets the new surface. Check `skills.missing`, `skills.shadowed` and `mcpServers.effective` before telling the person it is on: an attached skill the library does not hold here, or a server that is off or still signing in, is not what the bot actually gets.",
        }))
    }

    /// `list_shared_skills`: read-only, and not only the settings bot's, so a
    /// bot can see the library it is attached to.
    pub(super) async fn list_shared_skills(&self) -> anyhow::Result<Value> {
        let listing = self
            .zeron
            .call_rpc(methods::LIST_SHARED_SKILLS, json!({}))
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to share skills: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "root": listing["root"],
            "skills": listing["skills"],
            "note": "These are this device's shared skill definitions. Attaching one to a bot with configure_bot_capabilities is what makes it use it; a skill nobody attaches changes nothing. A skill is a folder with a SKILL.md — add one with ordinary file tools in that folder.",
        }))
    }

    /// One set write, with the ids echoed back so a refusal names what was said.
    async fn call_bot_set(
        &self,
        method: &str,
        bot_id: &str,
        key: &str,
        ids: Value,
    ) -> anyhow::Result<Value> {
        self.zeron
            .call_rpc(method, json!({ "botId": bot_id, key: ids }))
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to attach a bot's skills and MCP servers: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })
    }

    /// Rename a bot's row. The engine keeps the id and the home: the name is
    /// what the person calls it, and what the sidebar and messages show.
    pub(super) async fn rename_bot(&self, args: RenameBotArgs) -> anyhow::Result<Value> {
        let name = args.name.trim();
        anyhow::ensure!(!name.is_empty(), "a bot needs a name");
        let current = self
            .zeron
            .call(methods::BOT_SETTINGS, json!({ "bot": args.bot }))
            .await?;
        let bot_id = current["id"]
            .as_str()
            .ok_or_else(|| anyhow!("BotSettings answered without an id"))?
            .to_string();
        let renamed = self
            .zeron
            .call_rpc(
                methods::RENAME_BOT,
                json!({ "botId": bot_id, "name": name }),
            )
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to rename bots: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "bot": renamed,
            "previous": current,
            "note": "Renamed. Its id, its conversation and its home folder are unchanged.",
        }))
    }

    /// Delete a bot's row. Its conversation and its home folder stay; the
    /// settings bot itself cannot be deleted (the engine refuses it).
    pub(super) async fn delete_bot(&self, args: DeleteBotArgs) -> anyhow::Result<Value> {
        let bot = args.bot.trim();
        anyhow::ensure!(!bot.is_empty(), "name the bot to delete");
        let settings = self
            .zeron
            .call(methods::BOT_SETTINGS, json!({ "bot": bot }))
            .await?;
        anyhow::ensure!(
            settings["settings"] != json!(true),
            "the settings bot cannot be deleted: it is the one bot Crosspond makes for you, and the way every other bot is made"
        );
        let deleted = self
            .zeron
            .call_rpc(methods::DELETE_BOT, json!({ "botId": settings["id"] }))
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to delete bots: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "deleted": deleted["deleted"],
            "bot": { "id": settings["id"], "name": settings["name"] },
            "kept": "Its conversation and its home folder on disk stay; only its place in the sidebar is gone.",
        }))
    }
}

/// Subbots and the roles they fill (ADR 0046, issues #239/#241/#306): the same
/// settings surface and the same gates as making a bot. These tools only say
/// what they do — the engine owns the id rules, the home, the capability
/// ceiling and the refusals, and the settings bot's `create-subbot` skill
/// carries the discipline (what a subbot is for, when a role needs one).
impl Tools {
    /// `create_subbot`: a new identity a bot's threads may run as, made from
    /// the settings conversation. The id is minted here, as the app mints one:
    /// the engine refuses a taken id by name rather than inventing another.
    pub(super) async fn create_subbot(&self, args: CreateSubbotArgs) -> anyhow::Result<Value> {
        let name = args.name.trim();
        anyhow::ensure!(!name.is_empty(), "a subbot needs a name");
        self.refuse_taken_name(name, None).await?;
        let scope = match args.scope.as_deref().map(str::trim) {
            None | Some("") | Some("own") => "own",
            Some("shared") => "shared",
            Some(other) => anyhow::bail!(
                "a subbot's scope is `own` (one bot's, the default) or `shared` (every bot may \
                 bind it), not `{other}`"
            ),
        };
        let mut params = json!({
            "subbotId": uuid::Uuid::new_v4().to_string(),
            "name": name,
            "scope": scope,
        });
        if let Some(description) = args
            .description
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            params["description"] = json!(description);
        }
        if scope == "own" {
            let owner = args.owner.as_deref().map(str::trim).unwrap_or_default();
            anyhow::ensure!(
                !owner.is_empty(),
                "a bot's own subbot names the bot it answers for (`owner`): list_bots gives the ids"
            );
            params["ownerBotId"] = json!(self.resolve_bot_id(owner).await?);
        }
        if let Some(model) = subbot_model(args.harness, args.model, args.reasoning)? {
            params["model"] = model;
        }
        if let Some(memory) = subbot_memory(args.memory.as_deref())? {
            params["memory"] = json!(memory);
        }
        if let Some(skills) = args.skills {
            params["skills"] = json!(skills);
        }
        if let Some(servers) = args.mcp_servers {
            params["mcpServers"] = json!(servers);
        }
        if let Some(read_only) = args.read_only {
            params["readOnly"] = json!(read_only);
        }
        let made = self.subbot_call(methods::CREATE_SUBBOT, params).await?;
        Ok(json!({
            "subbot": made,
            "note": "Made. Give it to a workflow role with set_role_binding when a template needs that \
                     role, or name it when a thread starts as it.",
        }))
    }

    /// `configure_subbot`: every field named is applied, every field left out is
    /// left alone — the same rule the settings page keeps.
    pub(super) async fn configure_subbot(
        &self,
        args: ConfigureSubbotArgs,
    ) -> anyhow::Result<Value> {
        // The legacy `worker` name is the bot itself (issue #639), not a
        // subbot: its thread model is the bot's `threads` setting
        // (`SetBotThreads`). Keep old callers working by routing the model
        // there, and refuse anything a subbot owns — including read-only,
        // which is a capability of a named subbot only.
        let raw = args.subbot.trim();
        if raw.eq_ignore_ascii_case(zeron_proto::WORKER_NAME)
            || raw.ends_with(zeron_proto::WORKER_ID_SEPARATOR)
        {
            if args.read_only.is_some() {
                anyhow::bail!(
                    "readOnly is a capability of a named subbot, not the bot's own threads: \
                     name the subbot whose read-only flag you mean"
                );
            }
            if args.name.is_some()
                || args.description.is_some()
                || args.clear_description
                || args.memory.is_some()
                || args.skills.is_some()
                || args.mcp_servers.is_some()
            {
                anyhow::bail!(
                    "`{raw}` is the legacy alias for the bot itself; name, description, memory, \
                     skills and MCP servers belong to the bot or a named subbot, not a worker"
                );
            }
            let bot = match args.bot.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
                Some(bot) => self.resolve_bot_id(bot).await?,
                None => {
                    if let Some(id) = raw
                        .strip_suffix(zeron_proto::WORKER_ID_SEPARATOR)
                        .filter(|id| !id.is_empty())
                    {
                        self.resolve_bot_id(id).await?
                    } else {
                        self.zeron
                            .origin()
                            .bot_id
                            .clone()
                            .filter(|id| !id.is_empty())
                            .unwrap_or_else(|| zeron_proto::SETTINGS_BOT_ID.to_string())
                    }
                }
            };
            let mut params = json!({ "botId": bot });
            let sets_model =
                args.harness.is_some() || args.model.is_some() || args.reasoning.is_some();
            if args.inherit_model.unwrap_or(false) {
                anyhow::ensure!(
                    !sets_model,
                    "inheritModel and harness/model/reasoning say two things: ask for the bot's \
                     own model, or name a threads model, not both"
                );
                params["clearModel"] = json!(true);
            } else if sets_model {
                let Some(harness) = args.harness else {
                    anyhow::bail!(
                        "a threads model names the harness it runs (list_models); leave harness, \
                         model and reasoning all out to keep the one it has"
                    );
                };
                params["model"] = json!({
                    "harness": harness,
                    "model": args.model,
                    "reasoning": args.reasoning,
                });
            }
            anyhow::ensure!(
                params.as_object().is_some_and(|fields| fields.len() > 1),
                "nothing to change: name a threads model (harness/model/reasoning or \
                 inheritModel)"
            );
            let saved = self
                .zeron
                .call_rpc(methods::SET_BOT_THREADS, params)
                .await
                .map_err(|error| match error {
                    zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                        "This device's running Crosspond is too old for a bot's threads setting: \
                         update Crosspond and restart it"
                    ),
                    other => anyhow!("{other}"),
                })?;
            return Ok(json!({
                "bot": saved,
                "note": "Saved on the bot's threads setting. A running thread keeps what it started \
                         with; the next thread that runs as the bot itself uses this.",
            }));
        }
        let id = self
            .resolve_subbot_id(args.subbot.trim(), args.bot.as_deref())
            .await?;
        let mut params = json!({ "subbotId": id });
        if let Some(name) = args.name.as_deref().map(str::trim) {
            anyhow::ensure!(!name.is_empty(), "a name cannot be empty: omit it to leave the name alone");
            // The row being renamed may keep the name it has, case and all.
            self.refuse_taken_name(name, Some(&id)).await?;
            params["name"] = json!(name);
        }
        if args.clear_description && args.description.is_some() {
            anyhow::bail!(
                "description and clearDescription say two things: write a description, or take \
                 it away, not both"
            );
        }
        if args.clear_description {
            params["clearDescription"] = json!(true);
        } else if let Some(description) = args
            .description
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            params["description"] = json!(description);
        }
        if args.inherit_model.unwrap_or(false) {
            anyhow::ensure!(
                args.harness.is_none() && args.model.is_none() && args.reasoning.is_none(),
                "inheritModel and harness/model/reasoning say two things: ask for the bot's own \
                 model, or name the subbot's own, not both"
            );
            params["model"] = json!({ "inheritParent": true });
        } else if let Some(model) = subbot_model(args.harness, args.model, args.reasoning)? {
            params["model"] = model;
        }
        if let Some(memory) = subbot_memory(args.memory.as_deref())? {
            params["memory"] = json!(memory);
        }
        if let Some(skills) = args.skills {
            params["skills"] = json!(skills);
        }
        if let Some(servers) = args.mcp_servers {
            params["mcpServers"] = json!(servers);
        }
        if let Some(read_only) = args.read_only {
            params["readOnly"] = json!(read_only);
        }
        anyhow::ensure!(
            params.as_object().is_some_and(|fields| fields.len() > 1),
            "nothing to change: name at least one field (name, description, \
             harness/model/reasoning, inheritModel, memory, skills, mcpServers or readOnly)"
        );
        let saved = self.subbot_call(methods::CONFIGURE_SUBBOT, params).await?;
        Ok(json!({
            "subbot": saved,
            "note": "Saved. A running thread keeps the identity it started with; the next one runs \
                     this. Its skills and servers are clamped to the bot's at run time, and \
                     readOnly narrows further.",
        }))
    }

    /// `set_role_binding`: which subbot fills one workflow role, and what it
    /// runs — for the account, or for one bot on top of it (ADR 0046 §5,
    /// issues #241, #310, #365, #387 and #608). A role is one word the template
    /// names a stage by; the account's row is the seed copied onto new bots at
    /// birth, and a bot's row is that bot's own binding (issue #641).
    ///
    /// Naming no change field at all is a read (issue #608): it calls
    /// `ListRoleBindings` and changes nothing, never a silent clear. Clearing is
    /// explicit: `clearSubbot` / `clearModel`, or naming the bot's `worker` as
    /// the identity.
    pub(super) async fn set_role_binding(&self, args: SetRoleBindingArgs) -> anyhow::Result<Value> {
        let role = args.role.trim();
        anyhow::ensure!(!role.is_empty(), "name the role to fill, one word like `reviewer`");
        let named_subbot = args
            .subbot
            .as_deref()
            .map(str::trim)
            .filter(|named| !named.is_empty());
        // Naming a bot's `worker` is the person saying "nobody in particular",
        // which the engine writes as no identity at all — and it refuses a worker
        // as a subbot to bind, so it is normalized here to an explicit clear.
        let subbot_was_worker = named_subbot.is_some_and(|named| {
            named.eq_ignore_ascii_case(zeron_proto::WORKER_NAME)
                || named.ends_with(zeron_proto::WORKER_ID_SEPARATOR)
        });
        let sets_model =
            args.harness.is_some() || args.model.is_some() || args.reasoning.is_some();
        if named_subbot.is_some() && args.clear_subbot && !subbot_was_worker {
            anyhow::bail!(
                "subbot and clearSubbot say two things: name the subbot, or take the identity \
                 away, not both"
            );
        }
        if sets_model && args.clear_model {
            anyhow::bail!(
                "harness/model/reasoning and clearModel say two things: name the model, or take \
                 it away, not both"
            );
        }
        if args.harness.is_none() && (args.model.is_some() || args.reasoning.is_some()) {
            anyhow::bail!("a role's model needs the agent it runs on: name `harness` with it");
        }
        let scope = match args.bot.as_deref().map(str::trim).filter(|bot| !bot.is_empty()) {
            Some(bot) => Some(self.resolve_bot_id(bot).await?),
            None => None,
        };
        let writes_identity = named_subbot.is_some() || args.clear_subbot;
        let writes_model = sets_model || args.clear_model;
        if !writes_identity && !writes_model {
            let mut params = json!({});
            if let Some(bot) = scope.as_deref() {
                params["bot"] = json!(bot);
            }
            let listed = self
                .zeron
                .call_rpc(methods::LIST_ROLE_BINDINGS, params)
                .await
                .map_err(|error| match error {
                    zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                        "This device's running Crosspond is too old to read workflow role \
                         bindings: update Crosspond and restart it"
                    ),
                    other => anyhow!("{other}"),
                })?;
            return Ok(json!({
                "roles": listed["roles"],
                "note": "Nothing changed: no subbot, model or clear flag was named, so the role \
                         is as it was. Use clearSubbot or clearModel to take a fact away.",
            }));
        }
        let subbot = match named_subbot {
            Some(named) if !subbot_was_worker => {
                Some(self.resolve_subbot_id(named, None).await?)
            }
            _ => None,
        };
        let mut params = json!({ "role": role });
        if let Some(bot) = scope.as_deref() {
            params["bot"] = json!(bot);
        }
        if let Some(subbot) = subbot {
            params["subbot"] = json!(subbot);
        } else if subbot_was_worker || args.clear_subbot {
            params["clearSubbot"] = json!(true);
        }
        if args.clear_model {
            params["clearModel"] = json!(true);
        }
        if let Some(harness) = args.harness {
            let mut binding = serde_json::Map::new();
            binding.insert("harness".into(), json!(harness));
            if let Some(model) = args.model.as_ref() {
                binding.insert("model".into(), json!(model));
            }
            if let Some(reasoning) = args.reasoning.as_ref() {
                binding.insert("reasoning".into(), json!(reasoning));
            }
            params["model"] = Value::Object(binding);
        }
        let saved = self.subbot_call(methods::SET_ROLE_BINDING, params).await?;
        Ok(json!({
            "roles": saved["roles"],
            "note": if scope.is_some() {
                "Set. Only this bot's workflows run that on the role — every other bot keeps \
                 its own binding or thread model."
            } else {
                "Set. This is the account-level seed copied onto new bots at birth; existing \
                 bots are untouched. Naming no subbot leaves the role to each bot itself."
            },
        }))
    }

    /// `list_role_bindings {bot?}`: the account-level role seeds, or
    /// one bot's own binding and what a run resolves to (issues #608 and #641).
    /// Read-only: the safe way to answer "who fills `implementer`?" without
    /// risking a write.
    pub(super) async fn list_role_bindings(
        &self,
        args: ListRoleBindingsArgs,
    ) -> anyhow::Result<Value> {
        let mut params = json!({});
        if let Some(bot) = args.bot.as_deref().map(str::trim).filter(|bot| !bot.is_empty()) {
            params["bot"] = json!(self.resolve_bot_id(bot).await?);
        }
        let listed = self
            .zeron
            .call_rpc(methods::LIST_ROLE_BINDINGS, params)
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to read workflow role bindings: \
                     update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "roles": listed["roles"],
            "note": "Read-only. Without `bot` these are the account-level seeds copied onto new bots at birth; with `bot` each role also says that bot's own binding and what a run resolves to. Omitted fields mean inherited, not cleared.",
        }))
    }

    /// `list_subbots`: the identities this profile has, or the ones one bot may
    /// use (its `worker` first). `bot` omitted is the calling bot, so any bot's
    /// own conversation reads what it can run (issue #443); the settings bot
    /// names bots, and naming none reads the profile's rows.
    pub(super) async fn list_subbots(&self, args: ListSubbotsArgs) -> anyhow::Result<Value> {
        let mut params = json!({});
        if let Some(bot) = args.bot.as_deref().map(str::trim).filter(|bot| !bot.is_empty()) {
            params["botId"] = json!(self.resolve_bot_id(bot).await?);
        } else if let Some(caller) = self
            .zeron
            .origin()
            .bot_id
            .as_deref()
            .filter(|id| !id.is_empty() && *id != zeron_proto::SETTINGS_BOT_ID)
        {
            params["botId"] = json!(caller);
        }
        let listed = self.subbot_call(methods::LIST_SUBBOTS, params).await?;
        Ok(json!({
            "subbots": listed["subbots"],
            "note": "These are the named subbots a bot may run (its own and shared); a bot has no \
                     synthetic worker row (issue #639). A retired subbot stays listed so old threads \
                     still name it.",
        }))
    }

    /// `get_subbot {subbot, bot?}`: one subbot's current row without the whole
    /// list (issue #609). The lookup runs against the listing the caller may
    /// read — its own bot's, the named bot's, or Settings' profile — and returns
    /// just that row.
    pub(super) async fn get_subbot(&self, args: GetSubbotArgs) -> anyhow::Result<Value> {
        let named = args.subbot.trim();
        anyhow::ensure!(
            !named.is_empty(),
            "name the subbot: its id or unique name"
        );
        anyhow::ensure!(
            !(named.eq_ignore_ascii_case(zeron_proto::WORKER_NAME)
                || named.ends_with(zeron_proto::WORKER_ID_SEPARATOR)),
            "`{named}` is the legacy alias for the bot itself, not a subbot: its threads model lives on the bot row (read_bot_settings shows it); read-only is a capability of a named subbot"
        );
        let mut params = json!({});
        let mut scoped_bot = None;
        if let Some(bot) = args.bot.as_deref().map(str::trim).filter(|bot| !bot.is_empty()) {
            let id = self.resolve_bot_id(bot).await?;
            params["botId"] = json!(id);
            scoped_bot = Some(id);
        } else if let Some(caller) = self
            .zeron
            .origin()
            .bot_id
            .as_deref()
            .filter(|id| !id.is_empty() && *id != zeron_proto::SETTINGS_BOT_ID)
        {
            params["botId"] = json!(caller);
            scoped_bot = Some(caller.to_string());
        }

        let listed = self.subbot_call(methods::LIST_SUBBOTS, params).await?;
        let rows = listed["subbots"].as_array().cloned().unwrap_or_default();
        let row = find_subbot_row(&rows, named, scoped_bot.as_deref())?;
        Ok(json!({
            "subbot": row,
            "note": "One subbot's current row: model, memory policy, skills, MCP servers, readOnly and whether it is retired. Its skills and servers are clamped to the bot's at run time.",
        }))
    }

    /// `list_bot_models`: every bot's model binding in one light read (issue
    /// #611): id, name, archived, device, backend and whether its model is
    /// pinned. It carries no skill library or MCP server snapshot.
    pub(super) async fn list_bot_models(&self) -> anyhow::Result<Value> {
        let listed = self
            .zeron
            .call_rpc(methods::LIST_BOTS, json!({ "includeBackend": true }))
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to list bot models: update \
                     Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "bots": listed["bots"],
            "note": "Light read: each bot's backend and `pinned` (whether it pins its own model). A bot with pinned:false lets its harness choose; the shared bot default (read_bot_model_default) is copied only at a new bot's creation.",
        }))
    }

    /// `read_bot_settings`: one bot's configuration without the device-wide
    /// skill and MCP server listings by default (issues #611, #612): binding,
    /// projects, thread limits, send mode and archive state. Read-only; thread
    /// limits, send mode and archive remain the person's to change.
    pub(super) async fn read_bot_settings(
        &self,
        args: ReadBotSettingsArgs,
    ) -> anyhow::Result<Value> {
        let include_available = args.include_available.unwrap_or(false);
        let bot = self
            .zeron
            .call_rpc(
                methods::BOT_SETTINGS,
                json!({ "bot": args.bot, "includeAvailable": include_available }),
            )
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to read bot settings: update \
                     Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "bot": bot,
            "note": "Read-only. Thread limits, send mode, archiving and `developmentWorkflow` are the person's settings: a bot cannot raise its own limits, choose how its turns are driven, archive itself or turn its development workflow on or off — change them only in Crosspond's Settings. Limits resolve the bot's own overrides → this device's defaults → built-in defaults; send mode resolves the bot's choice → this device's → steer. `toolProfile` shows which optional plugin/template/theme categories the bot is offered; change it with configure_bot_capabilities. `developmentWorkflow` says whether the bot offers the built-in `development` workflow (true by default).",
        }))
    }

    /// `link_bot_project {bot, project, role?}`: link an existing project to a
    /// bot from the settings bot's conversation (issue #610). The engine pins
    /// the caller to Settings; this widens where the bot's threads may run.
    pub(super) async fn link_bot_project(&self, args: LinkBotProjectArgs) -> anyhow::Result<Value> {
        let bot = args.bot.trim();
        anyhow::ensure!(!bot.is_empty(), "name the bot to link: its id or exact name");
        let project = args.project.trim();
        anyhow::ensure!(!project.is_empty(), "name the project to link: its id or exact name");
        let bot_id = self.resolve_bot_id(bot).await?;
        let mut params = json!({ "botId": bot_id, "project": project });
        if let Some(role) = args.role.as_ref() {
            params["role"] = json!(role);
        }
        let linked = self
            .zeron
            .call_rpc(methods::LINK_BOT_PROJECT, params)
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to link a bot's projects: update \
                     Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "bot": linked,
            "note": "Linked. Only the settings bot's conversation may link projects to an existing bot — the person's judgement, because it widens where the bot's threads work. Threads already running keep their folder.",
        }))
    }

    /// `unlink_bot_project {bot, project}`: remove a project link from an
    /// existing bot from the settings bot's conversation (issue #610).
    pub(super) async fn unlink_bot_project(
        &self,
        args: UnlinkBotProjectArgs,
    ) -> anyhow::Result<Value> {
        let bot = args.bot.trim();
        anyhow::ensure!(!bot.is_empty(), "name the bot to unlink: its id or exact name");
        let project = args.project.trim();
        anyhow::ensure!(!project.is_empty(), "name the project to unlink: its id or exact name");
        let bot_id = self.resolve_bot_id(bot).await?;
        let unlinked = self
            .zeron
            .call_rpc(
                methods::UNLINK_BOT_PROJECT,
                json!({ "botId": bot_id, "project": project }),
            )
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to unlink a bot's projects: \
                     update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "bot": unlinked,
            "note": "Unlinked. Threads already running in that project keep their folder and recorded workspace; only new threads lose the choice.",
        }))
    }

    /// The subbot rows this profile has, and a refusal that says what to do
    /// when the engine is too old to have them.
    async fn list_subbot_rows(&self) -> anyhow::Result<Vec<Value>> {
        let listed = self.subbot_call(methods::LIST_SUBBOTS, json!({})).await?;
        Ok(listed["subbots"].as_array().cloned().unwrap_or_default())
    }

    /// Refuse a name another row already answers to, with the row that does.
    /// The engine allows two rows to share a name; a person does not, and names
    /// are how this surface is spoken to. `except` is the row being renamed,
    /// which may keep the name it has.
    async fn refuse_taken_name(&self, name: &str, except: Option<&str>) -> anyhow::Result<()> {
        let rows = self.list_subbot_rows().await?;
        let Some(taken) = rows.iter().find(|row| {
            row["id"].as_str() != except
                && row["name"]
                    .as_str()
                    .is_some_and(|taken| taken.trim().eq_ignore_ascii_case(name))
        }) else {
            return Ok(());
        };
        anyhow::bail!(
            "a subbot named {} already exists ({}): configure that one, or pick a name that says \
             how it differs",
            taken["name"].as_str().unwrap_or(name),
            taken["id"].as_str().unwrap_or_default()
        )
    }

    /// One subbot-surface call, with the old-engine error in the words a person
    /// can act on.
    async fn subbot_call(
        &self,
        method: &str,
        params: Value,
    ) -> anyhow::Result<Value> {
        self.zeron.call_rpc(method, params).await.map_err(|error| match error {
            zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                "This device's running Crosspond is too old for subbot tools: update Crosspond and restart it"
            ),
            other => anyhow!("{other}"),
        })
    }

    /// A bot's row from its id or its exact name, refused by name when it fits
    /// none or several.
    async fn resolve_bot_id(&self, named: &str) -> anyhow::Result<String> {
        let named = named.trim();
        anyhow::ensure!(!named.is_empty(), "name the bot: its id, or its exact name");
        let listed = self
            .zeron
            .call_rpc(methods::LIST_BOTS, json!({}))
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old to list bots: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        let bots = listed["bots"].as_array().cloned().unwrap_or_default();
        if bots.iter().any(|bot| bot["id"] == json!(named)) {
            return Ok(named.to_string());
        }
        let fits: Vec<&Value> = bots
            .iter()
            .filter(|bot| {
                bot["name"]
                    .as_str()
                    .is_some_and(|name| name.trim().eq_ignore_ascii_case(named))
            })
            .collect();
        match fits.as_slice() {
            [bot] => Ok(bot["id"].as_str().unwrap_or_default().to_string()),
            [] => anyhow::bail!("no such bot: {named} (list_bots gives the ids)"),
            several => anyhow::bail!(
                "several bots are named {named}: name one by id ({})",
                several
                    .iter()
                    .filter_map(|bot| bot["id"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    /// A subbot's id from what the person called it: its id or unique name.
    /// The legacy `worker` alias is the bot itself (issue #639), handled by
    /// callers before a named lookup.
    async fn resolve_subbot_id(
        &self,
        named: &str,
        bot: Option<&str>,
    ) -> anyhow::Result<String> {
        anyhow::ensure!(!named.is_empty(), "name the subbot: its id, its name, or `<bot>:worker`");
        if named.contains(zeron_proto::WORKER_ID_SEPARATOR) {
            return Ok(named.to_string());
        }
        if named.eq_ignore_ascii_case(zeron_proto::WORKER_NAME) {
            let bot = bot.map(str::trim).filter(|bot| !bot.is_empty());
            let Some(bot) = bot else {
                // The settings bot's own worker, which is what a bare `worker`
                // means to the engine from this surface.
                return Ok(named.to_string());
            };
            return Ok(format!("{}{}", self.resolve_bot_id(bot).await?, zeron_proto::WORKER_ID_SEPARATOR));
        }
        let rows = self.list_subbot_rows().await?;
        if rows.iter().any(|row| row["id"] == json!(named)) {
            return Ok(named.to_string());
        }
        let fits: Vec<&Value> = rows
            .iter()
            .filter(|row| {
                row["name"]
                    .as_str()
                    .is_some_and(|name| name.trim().eq_ignore_ascii_case(named))
            })
            .collect();
        match fits.as_slice() {
            [row] => Ok(row["id"].as_str().unwrap_or_default().to_string()),
            [] => anyhow::bail!("no such subbot: {named} (list_subbots gives the ids)"),
            several => anyhow::bail!(
                "several subbots are named {named}: name one by id ({})",
                several
                    .iter()
                    .filter_map(|row| row["id"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

/// One subbot row from a listing, by exact id, unique name, `<bot>:worker`, or
/// `worker` qualified by `bot`. Ambiguity is refused, never guessed.
fn find_subbot_row(
    rows: &[Value],
    named: &str,
    bot_id: Option<&str>,
) -> anyhow::Result<Value> {
    if named.contains(zeron_proto::WORKER_ID_SEPARATOR) {
        if let Some(row) = rows.iter().find(|row| row["id"] == json!(named)) {
            return Ok(row.clone());
        }
    } else if named.eq_ignore_ascii_case(zeron_proto::WORKER_NAME) {
        if let Some(bot) = bot_id {
            let target = format!("{bot}{}", zeron_proto::WORKER_ID_SEPARATOR);
            if let Some(row) = rows.iter().find(|row| row["id"] == json!(target)) {
                return Ok(row.clone());
            }
        }
        if let Some(row) = rows.iter().find(|row| {
            row["id"]
                .as_str()
                .is_some_and(|id| id.ends_with(zeron_proto::WORKER_ID_SEPARATOR))
        }) {
            return Ok(row.clone());
        }
    } else {
        if let Some(row) = rows.iter().find(|row| row["id"] == json!(named)) {
            return Ok(row.clone());
        }
        let fits: Vec<&Value> = rows
            .iter()
            .filter(|row| {
                row["name"]
                    .as_str()
                    .is_some_and(|name| name.trim().eq_ignore_ascii_case(named))
            })
            .collect();
        match fits.as_slice() {
            [row] => return Ok((*row).clone()),
            several if several.len() > 1 => anyhow::bail!(
                "several subbots are named {named}: name one by id ({})",
                several
                    .iter()
                    .filter_map(|row| row["id"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            _ => {}
        }
    }
    anyhow::bail!(
        "no such subbot: {named} (list_subbots gives the ids; pass `bot` to name whose `worker` it is)"
    )
}

/// A subbot's model as the engine reads one: `inherit` when nothing is named,
/// otherwise a binding — which needs the harness, so a model or effort alone is
/// refused here rather than half-written.
fn subbot_model(
    harness: Option<zeron_proto::HarnessId>,
    model: Option<String>,
    reasoning: Option<zeron_proto::ReasoningLevel>,
) -> anyhow::Result<Option<Value>> {
    let Some(harness) = harness else {
        anyhow::ensure!(
            model.is_none() && reasoning.is_none(),
            "a subbot's own model names the harness it runs (list_models); leave harness, model \
             and reasoning all out to run the bot's own"
        );
        return Ok(None);
    };
    Ok(Some(json!({
        "inheritParent": false,
        "binding": { "harness": harness, "model": model, "reasoning": reasoning },
    })))
}

/// A subbot's memory policy, in the three words the engine uses.
fn subbot_memory(memory: Option<&str>) -> anyhow::Result<Option<String>> {
    match memory.map(str::trim) {
        None | Some("") => Ok(None),
        Some("inherit" | "own" | "off") => Ok(memory.map(|memory| memory.trim().to_string())),
        Some(other) => anyhow::bail!(
            "a subbot's memory is `off` (none, the default), `inherit` (the bot's own) or \
             `own` (its own files), not `{other}`"
        ),
    }
}


/// Preset recipes (issue #640): list, make, edit, duplicate and apply a recipe.
/// Applying one declares only what the preset names; the preview tool shows the
/// difference and changes nothing, so call it first and show the person.
impl Tools {
    pub(super) async fn list_presets(&self) -> anyhow::Result<Value> {
        let listed = self
            .zeron
            .call_rpc(methods::LIST_PRESETS, json!({}))
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old for presets: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "presets": listed["presets"],
            "note": "Read-only. The Default preset is the recipe every new bot is born from and is edited in place; any other preset is applied to a bot, and creating a bot with no preset named uses Default. Applying a preset overwrites only the items it declares.",
        }))
    }

    pub(super) async fn create_preset(&self, args: CreatePresetArgs) -> anyhow::Result<Value> {
        let mut params = json!({
            "name": args.name,
            "description": args.description,
            "roles": args.roles,
        });
        if let Some(backend) = args.backend {
            params["backend"] = json!(backend);
        }
        if let Some(threads) = args.threads {
            params["threads"] = json!(threads);
        }
        if let Some(tool_profile) = args.tool_profile {
            params["toolProfile"] = json!(tool_profile);
        }
        let made = self
            .zeron
            .call_rpc(methods::CREATE_PRESET, params)
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old for presets: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "preset": made,
            "note": "Made. A preset declares only the items you gave it; applying it later leaves every undeclared item alone.",
        }))
    }

    pub(super) async fn configure_preset(
        &self,
        args: ConfigurePresetArgs,
    ) -> anyhow::Result<Value> {
        let mut params = json!({ "presetId": args.preset });
        if let Some(name) = args.name {
            params["name"] = json!(name);
        }
        if args.clear_description {
            params["clearDescription"] = json!(true);
        } else if let Some(description) = args.description {
            params["description"] = json!(description);
        }
        if args.clear_backend {
            params["clearBackend"] = json!(true);
        } else if let Some(backend) = args.backend {
            params["backend"] = json!(backend);
        }
        if args.clear_threads {
            params["clearThreads"] = json!(true);
        } else if let Some(threads) = args.threads {
            params["threads"] = json!(threads);
        }
        if args.clear_tool_profile {
            params["clearToolProfile"] = json!(true);
        } else if let Some(tool_profile) = args.tool_profile {
            params["toolProfile"] = json!(tool_profile);
        }
        if let Some(roles) = args.roles {
            params["roles"] = json!(roles);
        }
        let saved = self
            .zeron
            .call_rpc(methods::UPDATE_PRESET, params)
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old for presets: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "preset": saved,
            "note": "Saved. Only the fields named changed; clear flags undeclare an item so applying the preset leaves it alone.",
        }))
    }

    pub(super) async fn duplicate_preset(
        &self,
        args: DuplicatePresetArgs,
    ) -> anyhow::Result<Value> {
        let mut params = json!({ "presetId": args.preset });
        if let Some(name) = args.name {
            params["name"] = json!(name);
        }
        let copy = self
            .zeron
            .call_rpc(methods::DUPLICATE_PRESET, params)
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old for presets: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "preset": copy,
            "note": "Copied as an editable preset. Edit the copy with configure_preset; the source is unchanged.",
        }))
    }

    pub(super) async fn delete_preset(&self, args: DeletePresetArgs) -> anyhow::Result<Value> {
        let deleted = self
            .zeron
            .call_rpc(
                methods::DELETE_PRESET,
                json!({ "presetId": args.preset }),
            )
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old for presets: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "deleted": deleted["deleted"],
            "presetId": deleted["presetId"],
            "note": "Deleted. Bots already configured by it keep what they got; presets copy values, they are not live links.",
        }))
    }

    pub(super) async fn preview_preset_apply(
        &self,
        args: PreviewPresetApplyArgs,
    ) -> anyhow::Result<Value> {
        let bot = self.resolve_bot_id(args.bot.trim()).await?;
        let preview = self
            .zeron
            .call_rpc(
                methods::PREVIEW_PRESET_APPLY,
                json!({ "presetId": args.preset, "botId": bot }),
            )
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old for presets: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "preview": preview,
            "changes": preview["changes"],
            "hasChanges": preview["hasChanges"],
            "note": "Preview only: nothing was written. Show the difference the person is about to apply, then call apply_preset only if they agree.",
        }))
    }

    pub(super) async fn apply_preset(&self, args: ApplyPresetArgs) -> anyhow::Result<Value> {
        let bot = self.resolve_bot_id(args.bot.trim()).await?;
        let applied = self
            .zeron
            .call_rpc(
                methods::APPLY_PRESET,
                json!({ "presetId": args.preset, "botId": bot }),
            )
            .await
            .map_err(|error| match error {
                zeron_rpc::RpcError::UnknownMethod(_) => anyhow!(
                    "This device's running Crosspond is too old for presets: update Crosspond and restart it"
                ),
                other => anyhow!("{other}"),
            })?;
        Ok(json!({
            "bot": applied["bot"],
            "changes": applied["changes"],
            "hasChanges": applied["hasChanges"],
            "note": "Applied. Only the items the preset declares changed; every undeclared item and every role it did not name stayed as it was. Its next turn uses the new values.",
        }))
    }
}
