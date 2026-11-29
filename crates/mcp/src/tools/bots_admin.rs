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
pub(super) const CONFIGURE_BOT_MODEL: &str = "configure_bot_model";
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
                "note": "Nothing changed: say the current binding in the person's words (a binding with no model runs the harness's default).",
            }));
        };
        // A model the person cleared goes back to the harness default, which is
        // `model: null` rather than `model: ""` (the engine refuses neither, but
        // an empty string reads as a pinned model that is not one).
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
