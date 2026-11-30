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
//! The skills the settings bot ships with (`create-bot`, `configure-model`,
//! `delete-bot`, under its home's `.agents/skills/`) are where the *discipline*
//! lives — make a first version and say what you assumed, never guess a model
//! id, confirm a delete in the person's words. These descriptions only say what
//! the tool does.

use anyhow::anyhow;
use serde::Deserialize;
use serde_json::{Value, json};
use zeron_rpc::methods;

use super::Tools;

pub(super) const CREATE_BOT: &str = "create_bot";
pub(super) const READ_BOT_MODEL_DEFAULT: &str = "read_bot_model_default";
pub(super) const CONFIGURE_BOT_MODEL: &str = "configure_bot_model";
pub(super) const CONFIGURE_BOT_CAPABILITIES: &str = "configure_bot_capabilities";
pub(super) const LIST_SHARED_SKILLS: &str = "list_shared_skills";
pub(super) const RENAME_BOT: &str = "rename_bot";
pub(super) const DELETE_BOT: &str = "delete_bot";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CreateBotArgs {
    name: String,
    /// What the bot is for, in the person's words: the engine writes it as the
    /// new bot's `BOTS.md`, so it decides how that bot behaves.
    purpose: Option<String>,
    harness: zeron_proto::HarnessId,
    model: Option<String>,
    reasoning: Option<zeron_proto::ReasoningLevel>,
    /// Project ids (`list_projects`) the bot's threads may work in.
    #[serde(default)]
    projects: Vec<String>,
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

impl Tools {
    pub(super) async fn create_bot(&self, args: CreateBotArgs) -> anyhow::Result<Value> {
        let name = args.name.trim();
        anyhow::ensure!(!name.is_empty(), "a bot needs a name");
        let created = self
            .zeron
            .call_rpc(
                methods::NEW_BOT,
                json!({
                    "name": name,
                    "purpose": args.purpose,
                    "harness": args.harness,
                    "model": args.model,
                    "reasoning": args.reasoning,
                    "projects": args.projects,
                }),
            )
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

    /// Read the device's shared bot default: what an unpinned bot's own turns
    /// run before the harness's own default. Read-only, and answered even when
    /// none is set, so Settings can say which of the two cases it is.
    pub(super) async fn read_bot_model_default(&self) -> anyhow::Result<Value> {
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
            "A bot that pins no model runs this binding on every turn, with no restart and nothing written into the bot. A bot that pinned its own model keeps it."
        };
        Ok(json!({
            "set": set,
            "default": default,
            "note": note,
        }))
    }

    /// Read a bot's binding, or change it. The engine refuses a model or effort
    /// level the harness does not declare (native parity: never guessed, never
    /// swapped), and applies a change to the bot's conversation at once.
    pub(super) async fn configure_bot_model(
        &self,
        args: ConfigureBotModelArgs,
    ) -> anyhow::Result<Value> {
        let current = self
            .zeron
            .call(
                methods::BOT_SETTINGS,
                json!({ "bot": args.bot }),
            )
            .await?;
        let Some(harness) = args.harness else {
            return Ok(json!({
                "bot": current,
                "note": "Nothing changed: say the current binding in the person's words (a binding with no model runs the device's shared bot default — see read_bot_model_default — and only then the harness's own default).",
            }));
        };
        // A model the person cleared goes back to no model pinned, which is
        // `model: null` rather than `model: ""` (the engine refuses neither,
        // but an empty string reads as a pinned model that is not one). An
        // unpinned bot runs the shared bot default, then the harness's own.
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
        let current = self
            .zeron
            .call(methods::BOT_SETTINGS, json!({ "bot": args.bot }))
            .await?;
        let bot_id = current["id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("BotSettings answered without an id"))?
            .to_string();
        if args.skills.is_none() && args.mcp_servers.is_none() {
            return Ok(json!({
                "bot": current,
                "note": "Nothing changed: say what the bot holds now, and that `skills.available` is what this device could give it and `mcpServers.available` what it could attach. A bot with no attached server has no external MCP tools at all.",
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
        let updated = self
            .zeron
            .call(methods::BOT_SETTINGS, json!({ "bot": bot_id }))
            .await?;
        Ok(json!({
            "bot": updated,
            "previous": {
                "skills": current["skills"],
                "mcpServers": current["mcpServers"],
            },
            "note": "Applied to the bot: its next turn — and every thread it starts — holds exactly these. A turn already running keeps what it started with. Check `skills.missing`, `skills.shadowed` and `mcpServers.effective` before telling the person it is on: an attached skill the library does not hold here, or a server that is off or still signing in, is not what the bot actually gets.",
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
