//! A bot handing work to a thread of its own: `create_thread`, and
//! `bot_thread_status`.
//!
//! A bot is a persistent identity with one conversation ([`crate::tools`]'
//! `create_chat` makes *chats*; this makes the bot's *work*). The thread is an
//! ordinary chat on the bot's device carrying the bot's id — it inherits the
//! bot's `MEMORY.md` and workspace, never its `BOTS.md` coordination rules
//! (ADR 0004) — and its result comes back as a `[result for …]` turn in the
//! bot's conversation, which is what lets the bot answer its person in its own
//! voice (ADR 0006).
//!
//! Nothing here is the engine's: the tool asks (`SpawnBotThread`), the engine
//! writes the row, sends the brief and queues the result. That division is why
//! the brief discipline can be a prompt rather than a parser, and why a
//! tampered tool cannot widen a child's access: the child is configured from
//! the bot's row, not from these arguments.

use serde::Deserialize;
use serde_json::{Value, json};
use zeron_rpc::methods;

use super::Tools;

pub(super) const CREATE_THREAD: &str = "create_thread";
pub(super) const BOT_THREAD_STATUS: &str = "bot_thread_status";
pub(super) const MODEL_ENTRIES: &str = "model_entries";
pub(super) const REGISTER_MODEL: &str = "register_model";
pub(super) const NEW_BOT_CONVERSATION: &str = "new_bot_conversation";

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct NewBotConversationArgs {
    /// What the new conversation is called in the person's sidebar. Omitted,
    /// it takes the engine's placeholder (`Ada 2`) and the first turn's prompt
    /// names it like any other chat's.
    title: Option<String>,
    /// A name to give the new chat, so a retried call returns that chat rather
    /// than making a second one. Omitted, every call is a new conversation —
    /// which is what the control means.
    chat_id: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct CreateThreadArgs {
    brief: String,
    title: Option<String>,
    /// One of the bot's linked projects (id, unique id prefix, or its name):
    /// the thread then runs in that checkout instead of the bot's home. The
    /// engine refuses a project the bot is not linked to, by name.
    project: Option<String>,
    /// An existing worktree of that project to work in, instead of cutting a
    /// fresh `zeron/<name>` one (issue #357): the `cwd` a chat on the same
    /// work reported (`get_chat`), so a follow-up continues on the branch that
    /// exists rather than in a second checkout. The engine verifies it against
    /// the repository's own worktree list and refuses by name.
    worktree: Option<String>,
    /// One of the account's other computers (`list_devices`), when the work has
    /// to run there (issue #90): the thread is hosted by that device, so its
    /// engine runs the brief and its worktree is made there, while the result
    /// still comes back to this conversation. Omitted is this device. The
    /// engine refuses a device that is unknown, Cloud, a phone or offline, by
    /// name — never a silent wait for it to come back.
    device: Option<String>,
    /// The identity the thread runs as (ADR 0046): one of the bot's subbots —
    /// its own, a shared one, or its implicit `worker` — by id, a unique id
    /// prefix, or its name. Omitted is the `worker`, which is what a thread
    /// always was. The engine refuses a subbot this bot may not use, a retired
    /// one, and one whose home is on another device, each by name; a subbot's
    /// own model configuration decides what the thread runs (ADR 0046).
    subbot: Option<String>,
    /// Not offered in the schema and not used: a thread runs the subbot it is
    /// started as, so its model is that subbot's configuration (ADR 0054).
    /// Kept here so a caller that still names one reaches the engine's refusal
    /// by name — with where the choice now lives — instead of being dropped by
    /// serde.
    model: Option<String>,
}

#[derive(Deserialize, Default)]
pub(super) struct BotThreadStatusArgs {
    thread: Option<String>,
}

#[derive(Deserialize, Default)]
pub(super) struct RegisterModelArgs {
    /// The name of the entry in the device's model catalog (`implementation`,
    /// `review`). Registering a label that already exists retunes that entry.
    label: String,
    /// The agent it runs on (`list_harnesses`). Required unless `remove`.
    harness: Option<zeron_proto::HarnessId>,
    /// The model as that agent declares it (`list_models`); omitted means the
    /// agent's own default.
    model: Option<String>,
    reasoning: Option<zeron_proto::ReasoningLevel>,
    /// Whose arrangement this is: omitted is a shared preset every bot may name;
    /// a bot may only name itself — the settings bot, which arranges every
    /// bot's models as the app does, names any (ADR 0022).
    bot_id: Option<String>,
    /// Delete the entry instead of writing one.
    #[serde(default)]
    remove: bool,
}

impl Tools {
    /// The threads this bot started, newest last, as the engine holds them.
    ///
    /// The engine derives whose threads these are from the connection this
    /// call arrives on (its agent gate pins an agent to the bot whose
    /// conversation it runs in), so nothing here names a bot: a caller cannot
    /// read another bot's work by asking for it.
    async fn threads(&self) -> anyhow::Result<Vec<Value>> {
        let reply = self
            .zeron
            .call(methods::LIST_BOT_THREADS, json!({}))
            .await?;
        Ok(reply["threads"].as_array().cloned().unwrap_or_default())
    }

    pub(super) async fn create_thread(&self, args: CreateThreadArgs) -> anyhow::Result<Value> {
        let brief = args.brief.trim();
        anyhow::ensure!(!brief.is_empty(), "a thread needs a brief");
        // No `botId`: the engine takes the bot from the calling conversation
        // (and refuses a chat that is not one), so the thread is always this
        // bot's, with this bot's binding.
        let thread = self
            .zeron
            .call(
                methods::SPAWN_BOT_THREAD,
                json!({
                    "brief": brief,
                    "title": args.title,
                    "project": args.project,
                    "worktree": args.worktree,
                    "device": args.device,
                    "subbot": args.subbot,
                    "model": args.model,
                }),
            )
            .await?;
        Ok(json!({
            "thread": thread,
            "note": "Started in the background. Its result comes back to this conversation as a `[result for …]` turn, so end your turn when you have nothing else to do — don't poll. A follow-up on this thread is `send_message` to it: it reopens the thread and its answer comes back here the same way.",
        }))
    }

    /// The device's model catalog: the entries a subbot's model configuration
    /// picks from (ADR 0046). Shared presets and this bot's own.
    pub(super) async fn model_entries(&self) -> anyhow::Result<Value> {
        let reply = self
            .zeron
            .call(methods::LIST_MODEL_REGISTRY, json!({}))
            .await?;
        Ok(json!({
            "entries": reply["entries"],
            "note": "The catalog a subbot's model configuration picks from (set a subbot's model with the subbot tools). It does not name what a thread runs: a thread runs the subbot it was started as.",
        }))
    }

    /// Register (or retune) a model catalog entry, or remove one.
    pub(super) async fn register_model(&self, args: RegisterModelArgs) -> anyhow::Result<Value> {
        let label = args.label.trim();
        anyhow::ensure!(!label.is_empty(), "a model entry needs a label");
        if args.remove {
            let entry = self
                .zeron
                .call(
                    methods::DELETE_MODEL_REGISTRY_ENTRY,
                    json!({ "entry": label, "botId": args.bot_id }),
                )
                .await?;
            return Ok(json!({ "removed": entry }));
        }
        let harness = args
            .harness
            .ok_or_else(|| anyhow::anyhow!("a model entry needs a harness (see list_harnesses)"))?;
        let mut entry = json!({
            "label": label,
            "harness": harness,
            "model": args.model,
            "reasoning": args.reasoning,
        });
        // Shared when absent: no `botId` at all, rather than a null the engine
        // would have to read two ways.
        if let Some(bot) = args.bot_id.as_deref().filter(|bot| !bot.trim().is_empty()) {
            entry["botId"] = json!(bot.trim());
        }
        let entry = self
            .zeron
            .call(methods::SET_MODEL_REGISTRY_ENTRY, json!({ "entry": entry }))
            .await?;
        Ok(json!({ "entry": entry }))
    }

    /// Open one more conversation of your own: a top-level chat the person
    /// talks to you in, as itself — the bot's own `NewBotChat` (issue #455).
    ///
    /// No `botId` travels: the engine takes the bot from the conversation that
    /// is calling, so this can never open a chat as another bot, and a chat
    /// that is not your own conversation is refused by name. The engine also
    /// bounds it (issue #425): you may hold at most a small number of
    /// conversations at once and open a few for yourself in a day, and past
    /// either you are told the number and the reason rather than quietly
    /// trimmed. A person's own `+` is neither counted nor bounded.
    pub(super) async fn new_bot_conversation(
        &self,
        args: NewBotConversationArgs,
    ) -> anyhow::Result<Value> {
        let title = args
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty());
        let chat_id = args
            .chat_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let answer = self
            .zeron
            .call(
                methods::NEW_BOT_CONVERSATION,
                json!({ "title": title, "chatId": chat_id }),
            )
            .await?;
        Ok(json!({
            "chatId": answer["chatId"],
            "created": answer["created"],
            "note": "A top-level conversation of your own, listed beside your other chats — not a thread (work to hand off is `create_thread`, and its result comes back to the chat that started it), and not where your threads report back. The person talks to you there as they do anywhere. The engine bounds how many you hold and how many you open for yourself in a day. Say which chat you opened and why — this is a new place for the person to read.",
        }))
    }

    /// What this bot's threads are doing: the strip a conversation shows, and
    /// what has come back. The bot does not need it to get results (they wake
    /// it), only to answer a person asking what is running.
    pub(super) async fn bot_thread_status(
        &self,
        args: BotThreadStatusArgs,
    ) -> anyhow::Result<Value> {
        let mut threads = self.threads().await?;
        if let Some(id) = args.thread.as_deref() {
            threads.retain(|thread| {
                thread["threadId"].as_str() == Some(id)
                    || thread["childChatId"].as_str() == Some(id)
            });
            anyhow::ensure!(!threads.is_empty(), "no thread {id:?} of this bot");
        }
        let settled = |status: &str| {
            matches!(status, "completed" | "failed" | "cancelled")
        };
        Ok(json!({
            "threads": threads.iter().map(|thread| json!({
                "threadId": thread["threadId"],
                "chatId": thread["childChatId"],
                "title": thread["title"],
                "status": thread["status"],
                "open": !thread["status"].as_str().is_some_and(settled),
                "startedAt": thread["createdAt"],
                "settledAt": thread["settledAt"],
                "reported": thread["resultTurnId"].is_string(),
            })).collect::<Vec<_>>()
        }))
    }
}
