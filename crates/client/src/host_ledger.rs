//! Typed wrappers over the **device-local** bot ledgers a host keeps (bot
//! threads, tasks, automations, reply expectations, workflow runs) plus the
//! two bot-writing calls the app makes on a conversation (open it, mention
//! bots in a chat).
//!
//! These are host RPCs, not registry state: the rows live on the engine that
//! runs the bot (`{data}/bot-threads.json` and friends) and are never synced
//! as workspace rows. So the app reads them *when it needs them* — when a bot
//! conversation opens, when the app comes to the foreground, after a mutation,
//! and when the observed chat revision moves — and there is no realtime ledger
//! stream in this MVP (see `docs/adr/0030-mobile-reads-bots-from-the-registry-and-their-ledgers-from-the-host.md`).
//!
//! Shapes: the parameter names and the response rows are exactly
//! `zeron_rpc::methods`' (WORDS ARE the contract — the host refuses by name
//! what it cannot parse). The rows here are the MVP subset of each proto row,
//! decoded leniently: wire ids and statuses stay strings so a newer host's
//! values never fail to cross, and unknown fields are ignored.
//!
//! Failures keep the three cases apart (`OpenBotConversation` on a phone can
//! tell a sleeping host from an engine too old for the call from a call the
//! host refused): [`ClientError::HostUnavailable`] (unreachable/timeout),
//! [`ClientError::Unsupported`] (the host has no such method) and
//! [`ClientError::InvalidArgument`] (the host parsed the call and refused
//! it). A response this build cannot decode is [`ClientError::HostError`].

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeron_proto::bot_mention::{Mention, Unresolved};
use zeron_proto::task::TaskIssue;

use crate::client::Backend;
use crate::error::Result;
use crate::rpc::methods;
use crate::{Client, ClientError};

// ── rows ──────────────────────────────────────────────────────────────────

/// `OpenBotConversation {botId}`'s answer: the bot's one persistent
/// conversation, made on first open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConversation {
    pub chat_id: String,
    /// This call made it (rather than finding it already there).
    #[serde(default)]
    pub created: bool,
}

/// One thread a bot started (`ListBotThreads`), the MVP fields a list draws.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotThreadSummary {
    pub thread_id: String,
    pub bot_id: String,
    /// The bot's conversation, where the result turn lands.
    pub parent_chat_id: String,
    /// The turn of that conversation that started it.
    #[serde(default)]
    pub parent_turn_id: String,
    /// Where the transcript draws this thread's chip, when that is not the
    /// parent turn above (issue #352). Absent reads as the spawn's own place.
    #[serde(default)]
    pub chip_chat_id: Option<String>,
    #[serde(default)]
    pub chip_turn_id: Option<String>,
    /// The child chat — the thread itself.
    pub child_chat_id: String,
    pub device_id: String,
    pub title: String,
    #[serde(default)]
    pub brief: String,
    /// Wire harness id (`claude-code`).
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// Wire effort (`xhigh`), when the thread was given its own.
    #[serde(default)]
    pub reasoning: Option<String>,
    /// The linked project it worked in; `None` = the bot's home.
    #[serde(default)]
    pub workspace: Option<BotThreadWorkspaceRow>,
    /// The subbot this thread runs as, when one more specific than the bot's
    /// default worker was named at birth.
    #[serde(default)]
    pub subbot_id: Option<String>,
    /// Wire status: `queued`, `running`, `awaitingInput`, `completed`,
    /// `failed`, `cancelled`.
    pub status: String,
    /// The message id of the turn the child was started with.
    #[serde(default)]
    pub message_id: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub settled_at: Option<DateTime<Utc>>,
    /// The turn queued for the result, once it was.
    #[serde(default)]
    pub result_turn_id: Option<String>,
}

/// The checkout a bot thread ran in, as the row recorded it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotThreadWorkspaceRow {
    pub space_id: String,
    pub name: String,
    #[serde(default)]
    pub path: Option<String>,
}

/// One unit of work (`ListTasks`), the MVP fields a sidepane draws.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSummary {
    pub task_id: String,
    pub bot_id: String,
    /// The bot's conversation the task belongs to.
    pub parent_chat_id: String,
    #[serde(default)]
    pub parent_turn_id: Option<String>,
    pub title: String,
    /// Wire status: `open`, `inProgress`, `waitingUser`, `done`, `cancelled`.
    pub status: String,
    /// Still owed (the engine's own reading of the status).
    #[serde(default)]
    pub open: bool,
    /// The bundled workflow it walks (`development`), when one is attached.
    #[serde(default)]
    pub workflow: Option<String>,
    /// The stage its run is in, when a workflow is attached.
    #[serde(default)]
    pub stage: Option<String>,
    /// The GitHub issue linked to the task (issue #861), when one is.
    #[serde(default)]
    pub issue: Option<TaskIssue>,
    #[serde(default)]
    pub threads: Vec<TaskThreadRow>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub closed_at: Option<DateTime<Utc>>,
}

/// One thread a task holds: the ledger row and the chat that is it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskThreadRow {
    pub thread_id: String,
    pub chat_id: String,
    pub added_at: DateTime<Utc>,
}

/// One standing wiring (`ListAutomations`/`SetAutomationPaused`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationSummary {
    pub id: String,
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    /// The trigger in one line ("every day 7:00 (Asia/Tokyo)").
    #[serde(default)]
    pub trigger_text: Option<String>,
    /// Wire status: `active`, `paused`, `held` (the person is away),
    /// `blocked` (a restart's settle has not resolved).
    #[serde(default)]
    pub status: Option<String>,
    /// The device whose engine fires it.
    pub device_id: String,
    /// Paused by the person: kept, and firing nothing.
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub next_due_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_fired_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_success_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One execution of an automation (`ListAutomationRuns`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRunSummary {
    pub id: String,
    pub automation_id: String,
    pub bot_id: String,
    /// The bot's conversation the run belongs to.
    pub chat_id: String,
    /// Wire status: `pending`, `running`, `completed`, `failed`, `closed`,
    /// `skipped`.
    pub status: String,
    /// Why it fired, as facts (the slot, the events, what a catch-up covers).
    pub reason: String,
    #[serde(default)]
    pub due_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub thread_chat_id: Option<String>,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub delivered: bool,
    /// A one-line outcome.
    #[serde(default)]
    pub result: Option<String>,
}

/// A durable wait one conversation holds (`ListReplyExpectations`): a question
/// it asked another bot and has no answer to yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyExpectationSummary {
    pub id: String,
    pub sender_bot_id: String,
    pub sender_chat_id: String,
    pub recipient_bot_id: String,
    pub recipient_chat_id: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub body: String,
    /// Wire status: `pending`, `answered`, `declined`, `cancelled`,
    /// `undeliverable` (the host emits `pending`; `open` is only a parse alias).
    pub status: String,
    pub check_at: DateTime<Utc>,
    #[serde(default)]
    pub closing: Option<ReplyExpectationClosingRow>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// How a wait ended, once it did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyExpectationClosingRow {
    /// Wire resolution: `answered`, `declined`, `cancelled`, `undeliverable`.
    pub resolution: String,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub reply_turn_id: Option<String>,
    pub at: DateTime<Utc>,
}

/// One workflow run (`ListWorkflowRuns`): the stage a task is in and the loops
/// it crossed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunSummary {
    pub id: String,
    pub task_id: String,
    #[serde(default)]
    pub chat_id: Option<String>,
    /// The bundled workflow's id (`development`).
    pub workflow: String,
    pub stage: String,
    #[serde(default)]
    pub criteria: Vec<String>,
    /// Loop edge → traversals so far (monotonic).
    #[serde(default)]
    pub loops: BTreeMap<String, u32>,
    /// The engine's reading: this stage ends the workflow.
    #[serde(default)]
    pub finished: bool,
    /// One line the view adds ("review-fix 1/3").
    #[serde(default)]
    pub summary: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl WorkflowRunSummary {
    /// Still walking (not at a terminal stage).
    pub fn is_active(&self) -> bool {
        !self.finished
    }
}

/// What `MentionBots` came to: one turn per named bot, and the handles that
/// reached none (each with why, so nothing is silently dropped).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MentionBotsResult {
    #[serde(default)]
    pub mentions: Vec<Mention>,
    #[serde(default)]
    pub unresolved: Vec<Unresolved>,
}

// ── methods ───────────────────────────────────────────────────────────────

/// `ListTasks`: only the tasks still owed (open, in progress, waiting).
fn tasks_params(bot_id: Option<&str>, chat_id: Option<&str>, open: Option<bool>) -> Value {
    let mut params = serde_json::Map::new();
    if let Some(bot_id) = bot_id.filter(|id| !id.is_empty()) {
        params.insert("botId".into(), json!(bot_id));
    }
    if let Some(chat_id) = chat_id.filter(|id| !id.is_empty()) {
        params.insert("chatId".into(), json!(chat_id));
    }
    if let Some(open) = open {
        params.insert("open".into(), json!(open));
    }
    Value::Object(params)
}

fn scope_params(bot_id: Option<&str>, chat_id: Option<&str>) -> Value {
    tasks_params(bot_id, chat_id, None)
}

fn decode<T: DeserializeOwned>(method: &str, value: Value) -> Result<T> {
    serde_json::from_value(value)
        .map_err(|err| ClientError::HostError(format!("{method} answered unreadably: {err}")))
}

/// A list answer (`{ "<key>": [...] }`) decoded into typed rows.
fn decode_list<T: DeserializeOwned>(method: &str, key: &str, value: Value) -> Result<Vec<T>> {
    let Some(list) = value.get(key) else {
        return Err(ClientError::HostError(format!(
            "{method} answered without `{key}`"
        )));
    };
    decode(method, list.clone())
}

/// The host-ledger methods the demo host answers with fixture rows.
fn demo_bot_ledger_method(method: &str) -> bool {
    use zeron_rpc::methods as m;
    matches!(
        method,
        m::OPEN_BOT_CONVERSATION
            | m::NEW_BOT_CHAT
            | m::LIST_BOT_THREADS
            | m::LIST_TASKS
            | m::LIST_AUTOMATIONS
            | m::SET_AUTOMATION_PAUSED
            | m::LIST_WORKFLOW_RUNS
            | m::LIST_REPLY_EXPECTATIONS
    )
}

impl Client {
    /// One unary host call. The demo host answers the bot-ledger methods with
    /// its fixture rows (and `NewBotChat` / `OpenBotConversation`), so the same
    /// typed calls work offline; other host methods keep the demo's `None`
    /// (empty ledger / unsupported), and a live host goes through its relay.
    async fn host_call(
        &self,
        device_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Option<Value>> {
        match self.inner.backend() {
            Backend::Demo(_) if demo_bot_ledger_method(method) => self
                .inner
                .host_rpc(device_id, method, params)
                .await
                .map(Some),
            Backend::Demo(_) => Ok(None),
            Backend::Live(live) => live.relay.call(device_id, method, params).await.map(Some),
        }
    }

    /// `OpenBotConversation {botId}` → the bot's one persistent conversation,
    /// made on first open.
    pub async fn open_bot_conversation(
        &self,
        device_id: &str,
        bot_id: &str,
    ) -> Result<BotConversation> {
        let Some(value) = self
            .host_call(
                device_id,
                methods::OPEN_BOT_CONVERSATION,
                json!({ "botId": bot_id }),
            )
            .await?
        else {
            return Err(ClientError::Unsupported(format!(
                "no bot ledger in Demo mode (open {bot_id})"
            )));
        };
        decode(methods::OPEN_BOT_CONVERSATION, value)
    }

    /// `NewBotChat {botId, title?, chatId?}` → one more user-facing
    /// conversation of the bot (issue #180), made on the device that runs it.
    /// The bot's main conversation stays where it is
    /// (`Bot::conversation_chat_id`); this is another chat of the same bot,
    /// with its own transcript, session and turn order.
    ///
    /// The row and id are minted locally **before** the host call (issue
    /// #1126): pressing `+` opens the chat with its composer at once, without
    /// waiting for the host connection or `NewBotChat`'s round trip. The host
    /// call carries the same named `chatId` in the background; the row
    /// converges with the host's created copy when registry sync lands. A bot
    /// already known here as archived is refused before any row is written;
    /// anything the phone could not know (a bot row not synced yet) is filled
    /// by the host when the named chat reaches it.
    pub async fn new_bot_conversation(
        &self,
        device_id: &str,
        bot_id: &str,
        title: Option<&str>,
    ) -> Result<BotConversation> {
        let (state, _) = self.inner.workspace.state();
        let bot = state.bots.iter().find(|bot| bot.id == bot_id);
        if bot.is_some_and(|bot| bot.archived_at.is_some()) {
            return Err(ClientError::InvalidArgument(format!(
                "bot {bot_id} is archived: it takes no more chats"
            )));
        }
        let chat_id = crate::new_id();
        let now = Utc::now();
        let explicit_title = title
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned);
        // The same number the engine gives a bot's next chat: one past the
        // highest its chats carry, counting the main conversation first. A
        // bot row not synced here yet leaves the placeholder to the host.
        let number = match (explicit_title.as_ref(), bot) {
            (None, Some(bot)) => {
                let mut chats: Vec<&zeron_proto::Chat> = state
                    .chats
                    .iter()
                    .filter(|chat| chat.is_bot_user_chat_of(bot))
                    .collect();
                let conversation = bot.conversation_chat_id.as_deref();
                chats.sort_by(|a, b| {
                    (conversation != Some(a.id.as_str()))
                        .cmp(&(conversation != Some(b.id.as_str())))
                        .then_with(|| a.created_at.cmp(&b.created_at))
                        .then_with(|| a.id.cmp(&b.id))
                });
                let highest = chats
                    .iter()
                    .enumerate()
                    .map(|(place, chat)| chat.bot_chat_number.unwrap_or(place as u32 + 1))
                    .max()
                    .unwrap_or(0);
                Some(highest + 1)
            }
            _ => None,
        };
        let title = explicit_title.clone().or_else(|| {
            bot.zip(number)
                .map(|(bot, number)| format!("{} {number}", bot.name))
        });
        let chat = zeron_proto::Chat {
            id: chat_id.clone(),
            device_id: bot
                .map(|bot| bot.device_id.clone())
                .unwrap_or_else(|| device_id.to_owned()),
            title,
            summary: None,
            archived: false,
            cwd: Some(zeron_proto::projectless::bot_home_cwd(bot_id)),
            branch: None,
            checkout_id: None,
            source_context: None,
            config: bot.map(|bot| zeron_proto::ChatConfig {
                harness: bot.backend.harness,
                model: bot.backend.model.clone(),
                reasoning: bot.backend.reasoning,
                model_options: Default::default(),
                sandbox: zeron_proto::SandboxLevel::WorkspaceWrite,
                access: Default::default(),
                plan: false,
            }),
            last_message_preview: None,
            last_message_at: None,
            created_at: now,
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id: None,
            last_seen_at: None,
            unread_count: 0,
            unread_from: None,
            room_gen: Some(2),
            parent_chat_id: None,
            child_kind: None,
            sleep: None,
            bot_id: Some(bot_id.to_owned()),
            bot_chat_kind: Some(zeron_proto::BotChatKind::Chat),
            subbot_id: None,
            title_auto: Some(true),
            bot_chat_number: number,
            created_by_chat_id: None,
        };
        self.inner.registry_write(|doc| doc.upsert_chat(&chat))?;
        // The host creates the same named chat behind the open screen; a
        // slow or missing connection must not hold `+` up (issue #1126).
        let client = self.clone();
        let cancel = self.inner.cancel.clone();
        let host_device = device_id.to_owned();
        let host_bot = bot_id.to_owned();
        let host_chat = chat_id.clone();
        let host_title = explicit_title;
        crate::runtime::shared().spawn(async move {
            let finish = client.finish_new_bot_conversation(
                &host_device,
                &host_bot,
                host_title.as_deref(),
                &host_chat,
            );
            tokio::select! {
                _ = cancel.cancelled() => {}
                result = finish => {
                    if let Err(err) = result {
                        tracing::warn!(
                            bot = %host_bot,
                            chat = %host_chat,
                            error = %err,
                            "NewBotChat failed after the local chat opened"
                        );
                    }
                }
            }
        });
        Ok(BotConversation {
            chat_id,
            created: true,
        })
    }

    /// The background half of [`Self::new_bot_conversation`]: create the
    /// locally minted chat on its host and hold the host's row if registry
    /// sync has not brought it yet (issue #963).
    async fn finish_new_bot_conversation(
        &self,
        device_id: &str,
        bot_id: &str,
        title: Option<&str>,
        chat_id: &str,
    ) -> Result<()> {
        let mut params = serde_json::Map::new();
        params.insert("botId".into(), json!(bot_id));
        params.insert("chatId".into(), json!(chat_id));
        if let Some(title) = title {
            params.insert("title".into(), json!(title));
        }
        let Some(value) = self
            .host_call(device_id, methods::NEW_BOT_CHAT, Value::Object(params))
            .await?
        else {
            return Err(ClientError::Unsupported(format!(
                "no bot ledger in Demo mode (new chat of {bot_id})"
            )));
        };
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            chat_id: String,
            /// The row the host just wrote. Older hosts answer only `chatId`;
            /// then the row arrives with registry sync as before.
            #[serde(default)]
            chat: Option<zeron_proto::Chat>,
        }
        let answer: Answer = decode(methods::NEW_BOT_CHAT, value)?;
        if answer.chat_id != chat_id {
            tracing::warn!(
                asked = %chat_id,
                got = %answer.chat_id,
                "host ignored the named NewBotChat id"
            );
            return Ok(());
        }
        // Hold the reply's copy now so `+` opens the chat at once instead of
        // waiting for the next registry frame (issue #963). The same row
        // converges when sync lands.
        if let Some(chat) = answer.chat.as_ref() {
            if self.inner.workspace.chat(&chat.id).is_none() {
                self.inner.registry_write(|doc| doc.upsert_chat(chat))?;
            }
        }
        Ok(())
    }

    /// `ListBotThreads {botId? | chatId?}` → the threads a bot started.
    pub async fn list_bot_threads(
        &self,
        device_id: &str,
        bot_id: Option<&str>,
        chat_id: Option<&str>,
    ) -> Result<Vec<BotThreadSummary>> {
        let Some(value) = self
            .host_call(
                device_id,
                methods::LIST_BOT_THREADS,
                scope_params(bot_id, chat_id),
            )
            .await?
        else {
            return Ok(Vec::new());
        };
        decode_list(methods::LIST_BOT_THREADS, "threads", value)
    }

    /// `ListTasks {botId?, chatId?, open?}` → a bot's units of work, newest
    /// first.
    pub async fn list_tasks(
        &self,
        device_id: &str,
        bot_id: Option<&str>,
        chat_id: Option<&str>,
        open: Option<bool>,
    ) -> Result<Vec<TaskSummary>> {
        let Some(value) = self
            .host_call(
                device_id,
                methods::LIST_TASKS,
                tasks_params(bot_id, chat_id, open),
            )
            .await?
        else {
            return Ok(Vec::new());
        };
        decode_list(methods::LIST_TASKS, "tasks", value)
    }

    /// `ListAutomations {botId?, chatId?}` → a bot's standing wirings.
    pub async fn list_automations(
        &self,
        device_id: &str,
        bot_id: Option<&str>,
        chat_id: Option<&str>,
    ) -> Result<Vec<AutomationSummary>> {
        let Some(value) = self
            .host_call(
                device_id,
                methods::LIST_AUTOMATIONS,
                scope_params(bot_id, chat_id),
            )
            .await?
        else {
            return Ok(Vec::new());
        };
        decode_list(methods::LIST_AUTOMATIONS, "automations", value)
    }

    /// `SetAutomationPaused {automationId, paused}` → the row as it now is.
    pub async fn set_automation_paused(
        &self,
        device_id: &str,
        automation_id: &str,
        paused: bool,
    ) -> Result<AutomationSummary> {
        let Some(value) = self
            .host_call(
                device_id,
                methods::SET_AUTOMATION_PAUSED,
                json!({ "automationId": automation_id, "paused": paused }),
            )
            .await?
        else {
            return Err(ClientError::Unsupported(format!(
                "no bot ledger in Demo mode (pause {automation_id})"
            )));
        };
        decode(methods::SET_AUTOMATION_PAUSED, value)
    }

    /// `DeleteAutomation {automationId}` → the id that went (its runs stay).
    pub async fn delete_automation(
        &self,
        device_id: &str,
        automation_id: &str,
    ) -> Result<String> {
        let Some(value) = self
            .host_call(
                device_id,
                methods::DELETE_AUTOMATION,
                json!({ "automationId": automation_id }),
            )
            .await?
        else {
            return Err(ClientError::Unsupported(format!(
                "no bot ledger in Demo mode (delete {automation_id})"
            )));
        };
        #[derive(Deserialize)]
        struct Deleted {
            deleted: String,
        }
        Ok(decode::<Deleted>(methods::DELETE_AUTOMATION, value)?.deleted)
    }

    /// `ListAutomationRuns {automationId, limit?}` → what actually happened,
    /// newest first.
    pub async fn list_automation_runs(
        &self,
        device_id: &str,
        automation_id: &str,
        limit: Option<u32>,
    ) -> Result<Vec<AutomationRunSummary>> {
        let mut params = serde_json::Map::new();
        params.insert("automationId".into(), json!(automation_id));
        if let Some(limit) = limit {
            params.insert("limit".into(), json!(limit));
        }
        let Some(value) = self
            .host_call(
                device_id,
                methods::LIST_AUTOMATION_RUNS,
                Value::Object(params),
            )
            .await?
        else {
            return Ok(Vec::new());
        };
        decode_list(methods::LIST_AUTOMATION_RUNS, "runs", value)
    }

    /// `ListReplyExpectations {chatId?, includeClosed?, limit?}` → the durable
    /// waits a conversation is holding.
    pub async fn list_reply_expectations(
        &self,
        device_id: &str,
        chat_id: Option<&str>,
        include_closed: Option<bool>,
        limit: Option<u32>,
    ) -> Result<Vec<ReplyExpectationSummary>> {
        let mut params = serde_json::Map::new();
        if let Some(chat_id) = chat_id.filter(|id| !id.is_empty()) {
            params.insert("chatId".into(), json!(chat_id));
        }
        if let Some(include_closed) = include_closed {
            params.insert("includeClosed".into(), json!(include_closed));
        }
        if let Some(limit) = limit {
            params.insert("limit".into(), json!(limit));
        }
        let Some(value) = self
            .host_call(
                device_id,
                methods::LIST_REPLY_EXPECTATIONS,
                Value::Object(params),
            )
            .await?
        else {
            return Ok(Vec::new());
        };
        decode_list(methods::LIST_REPLY_EXPECTATIONS, "expectations", value)
    }

    /// `ListWorkflowRuns {chatId?, active?}` → every run, newest first.
    pub async fn list_workflow_runs(
        &self,
        device_id: &str,
        chat_id: Option<&str>,
        active: Option<bool>,
    ) -> Result<Vec<WorkflowRunSummary>> {
        let mut params = serde_json::Map::new();
        if let Some(chat_id) = chat_id.filter(|id| !id.is_empty()) {
            params.insert("chatId".into(), json!(chat_id));
        }
        if let Some(active) = active {
            params.insert("active".into(), json!(active));
        }
        let Some(value) = self
            .host_call(
                device_id,
                methods::LIST_WORKFLOW_RUNS,
                Value::Object(params),
            )
            .await?
        else {
            return Ok(Vec::new());
        };
        decode_list(methods::LIST_WORKFLOW_RUNS, "runs", value)
    }

    /// `MentionBots {chatId, text, title?}` → one `[mention …]` turn per bot
    /// the message names, and every handle that reached none.
    pub async fn mention_bots(
        &self,
        device_id: &str,
        chat_id: &str,
        text: &str,
        title: Option<&str>,
    ) -> Result<MentionBotsResult> {
        let mut params = serde_json::Map::new();
        params.insert("chatId".into(), json!(chat_id));
        params.insert("text".into(), json!(text));
        if let Some(title) = title.filter(|t| !t.is_empty()) {
            params.insert("title".into(), json!(title));
        }
        let Some(value) = self
            .host_call(device_id, methods::MENTION_BOTS, Value::Object(params))
            .await?
        else {
            return Ok(MentionBotsResult::default());
        };
        decode(methods::MENTION_BOTS, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_params_use_the_documented_camel_case_names() {
        assert_eq!(
            tasks_params(Some("ada"), Some("chat-1"), Some(true)),
            json!({ "botId": "ada", "chatId": "chat-1", "open": true })
        );
        // Unset options are left out: the host defaults them (and an empty
        // string would name a bot that does not exist).
        assert_eq!(
            tasks_params(None, Some(""), None),
            json!({})
        );
        assert_eq!(
            tasks_params(Some("ada"), None, None),
            json!({ "botId": "ada" })
        );
    }

    #[test]
    fn automation_rows_decode_the_mvp_fields_and_ignore_the_rest() {
        let value = json!({
            "automations": [{
                "id": "auto-1", "botId": "ada", "name": "morning report",
                "prompt": "summarise the queue",
                "trigger": { "kind": "recurring", "cron": "0 7 * * *", "timezone": "Asia/Tokyo" },
                "deviceId": "mac", "paused": true, "keepRunning": false,
                "triggerText": "every day 7:00 (Asia/Tokyo)",
                "status": "paused",
                "nextDueAt": "2026-12-01T22:00:00Z",
                "lastFiredAt": null,
                "lastRun": { "id": "run-9" },
                "createdAt": "2026-11-01T00:00:00Z",
                "updatedAt": "2026-11-02T00:00:00Z"
            }],
            "now": "2026-11-30T00:00:00Z"
        });
        let rows: Vec<AutomationSummary> =
            decode_list(methods::LIST_AUTOMATIONS, "automations", value).unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.id, "auto-1");
        assert!(row.paused);
        assert_eq!(row.status.as_deref(), Some("paused"));
        assert_eq!(row.trigger_text.as_deref(), Some("every day 7:00 (Asia/Tokyo)"));
        assert_eq!(
            row.next_due_at,
            Some(
                DateTime::parse_from_rfc3339("2026-12-01T22:00:00Z")
                    .unwrap()
                    .with_timezone(&Utc)
            ),
            "a wire timestamp decodes (the row is due that slot)"
        );
        assert_eq!(row.last_fired_at, None);
    }

    #[test]
    fn thread_rows_decode_status_and_the_workspace_override() {
        let value = json!({
            "threads": [{
                "threadId": "thread-1", "botId": "ada",
                "parentChatId": "chat-ada", "parentTurnId": "turn-7",
                "chipChatId": "chat-ada", "chipTurnId": "turn-3",
                "childChatId": "chat-work", "deviceId": "mac",
                "title": "Fix the parser", "brief": "Fix the failing parser test.",
                "harness": "claude-code", "model": "opus-4", "reasoning": "xhigh",
                "workspace": { "spaceId": "pond", "name": "pond", "path": "/tmp/pond" },
                "subbotId": "sub-review", "status": "running", "messageId": "m-1",
                "createdAt": "2026-11-30T00:00:00Z",
                "updatedAt": "2026-11-30T00:01:00Z",
                "settledAt": null, "resultTurnId": null
            }]
        });
        let rows: Vec<BotThreadSummary> =
            decode_list(methods::LIST_BOT_THREADS, "threads", value).unwrap();
        let row = &rows[0];
        assert_eq!(row.child_chat_id, "chat-work");
        assert_eq!(row.parent_turn_id, "turn-7");
        assert_eq!(row.chip_chat_id.as_deref(), Some("chat-ada"));
        assert_eq!(row.chip_turn_id.as_deref(), Some("turn-3"));
        assert_eq!(row.reasoning.as_deref(), Some("xhigh"));
        assert_eq!(row.subbot_id.as_deref(), Some("sub-review"));
        assert_eq!(row.message_id, "m-1");
        assert_eq!(
            row.updated_at,
            Some(
                DateTime::parse_from_rfc3339("2026-11-30T00:01:00Z")
                    .unwrap()
                    .with_timezone(&Utc)
            )
        );
        assert_eq!(row.status, "running");
        assert_eq!(row.harness.as_deref(), Some("claude-code"));
        assert_eq!(
            row.workspace.as_ref().map(|w| w.space_id.as_str()),
            Some("pond")
        );
        assert!(row.result_turn_id.is_none());

        // An older host that does not send these fields still decodes: the
        // additive fields default rather than failing the whole list.
        let old = json!({
            "threads": [{
                "threadId": "thread-2", "botId": "ada",
                "parentChatId": "chat-ada", "parentTurnId": "turn-7",
                "childChatId": "chat-old", "deviceId": "mac",
                "title": "Old thread", "status": "completed",
                "createdAt": "2026-11-29T00:00:00Z",
                "futureField": "ignored"
            }]
        });
        let rows: Vec<BotThreadSummary> =
            decode_list(methods::LIST_BOT_THREADS, "threads", old).unwrap();
        let row = &rows[0];
        assert!(row.chip_chat_id.is_none());
        assert!(row.chip_turn_id.is_none());
        assert!(row.reasoning.is_none());
        assert!(row.subbot_id.is_none());
        assert_eq!(row.message_id, "");
        assert!(row.updated_at.is_none());
    }

    #[test]
    fn task_rows_carry_the_engine_view_flags() {
        let value = json!({
            "tasks": [{
                "taskId": "task-1", "botId": "ada", "parentChatId": "chat-ada",
                "title": "Fix the parser", "status": "inProgress",
                "open": true, "stage": "implement",
                "issue": { "url": "https://github.com/acme/crosspond/issues/861", "number": 861 },
                "criteria": ["the suite is green"],
                "threads": [{
                    "threadId": "thread-1", "chatId": "chat-work",
                    "addedAt": "2026-11-30T00:00:00Z"
                }],
                "run": { "id": "workflow-1", "stage": "implement" },
                "createdAt": "2026-11-30T00:00:00Z",
                "updatedAt": "2026-11-30T00:05:00Z"
            }]
        });
        let rows: Vec<TaskSummary> = decode_list(methods::LIST_TASKS, "tasks", value).unwrap();
        let row = &rows[0];
        assert!(row.open);
        assert_eq!(row.status, "inProgress");
        assert_eq!(row.stage.as_deref(), Some("implement"));
        assert_eq!(row.issue.as_ref().map(|issue| issue.number), Some(861));
        assert_eq!(row.threads[0].chat_id, "chat-work");
    }

    #[test]
    fn workflow_and_expectation_rows_decode_their_wire_status() {
        let value = json!({
            "runs": [{
                "id": "workflow-1", "taskId": "task-1", "chatId": "chat-work",
                "workflow": "development", "stage": "review",
                "criteria": ["the suite is green"], "loops": { "review-fix": 1 },
                "finished": false, "summary": "development · review",
                "createdAt": "2026-11-30T00:00:00Z",
                "updatedAt": "2026-11-30T00:05:00Z"
            }]
        });
        let runs: Vec<WorkflowRunSummary> =
            decode_list(methods::LIST_WORKFLOW_RUNS, "runs", value).unwrap();
        assert!(runs[0].is_active());
        assert_eq!(runs[0].loops.get("review-fix"), Some(&1));

        let value = json!({
            "expectations": [{
                "id": "reply-1", "senderBotId": "ada", "senderChatId": "chat-ada",
                "recipientBotId": "pond", "recipientChatId": "chat-pond",
                "messageTurnId": "turn-3", "subject": "the parser", "body": "...",
                "status": "declined", "checkAt": "2026-11-30T01:00:00Z",
                "closing": {
                    "resolution": "declined", "note": "not my area",
                    "at": "2026-11-30T00:30:00Z"
                },
                "createdAt": "2026-11-30T00:00:00Z",
                "updatedAt": "2026-11-30T00:30:00Z"
            }]
        });
        let rows: Vec<ReplyExpectationSummary> =
            decode_list(methods::LIST_REPLY_EXPECTATIONS, "expectations", value).unwrap();
        assert_eq!(rows[0].status, "declined");
        assert_eq!(
            rows[0].closing.as_ref().map(|c| c.resolution.as_str()),
            Some("declined")
        );

        // A wait still owed arrives as `pending` — the host never writes `open`
        // (`open` is only a parse alias), so an app switching on these docs must
        // match this word.
        let value = json!({
            "expectations": [{
                "id": "reply-2", "senderBotId": "ada", "senderChatId": "chat-ada",
                "recipientBotId": "pond", "recipientChatId": "chat-pond",
                "subject": "the parser", "status": "pending",
                "checkAt": "2026-11-30T01:00:00Z",
                "createdAt": "2026-11-30T00:00:00Z",
                "updatedAt": "2026-11-30T00:00:00Z"
            }]
        });
        let rows: Vec<ReplyExpectationSummary> =
            decode_list(methods::LIST_REPLY_EXPECTATIONS, "expectations", value).unwrap();
        assert_eq!(rows[0].status, "pending");
        assert!(rows[0].closing.is_none());
    }

    #[test]
    fn mention_answers_keep_the_handles_that_reached_nothing() {
        let value = json!({
            "mentions": [{ "typed": "ada", "botId": "ada", "name": "Ada" }],
            "unresolved": [
                { "typed": "nobody", "reason": "unknown" },
                { "typed": "twin", "reason": "ambiguous", "candidates": ["Twin A", "Twin B"] }
            ]
        });
        let result: MentionBotsResult = decode(methods::MENTION_BOTS, value).unwrap();
        assert_eq!(result.mentions[0].bot_id, "ada");
        assert_eq!(result.unresolved.len(), 2);
        let reasons: Vec<String> = result
            .unresolved
            .iter()
            .map(|u| u.describe())
            .collect();
        assert_eq!(reasons[0], "@nobody: no bot by that name");
        assert_eq!(
            reasons[1],
            "@twin: more than one bot by that name (Twin A, Twin B)"
        );
    }

    #[test]
    fn a_missing_list_key_is_a_host_error_not_a_silent_empty_list() {
        let err = decode_list::<TaskSummary>(methods::LIST_TASKS, "tasks", json!({}))
            .expect_err("no `tasks`");
        assert!(matches!(err, ClientError::HostError(_)), "{err:?}");
        let err = decode_list::<TaskSummary>(methods::LIST_TASKS, "tasks", json!({ "tasks": 3 }))
            .expect_err("wrong shape");
        assert!(matches!(err, ClientError::HostError(_)), "{err:?}");
    }

    #[test]
    fn deletes_read_the_id_back() {
        #[derive(Deserialize)]
        struct Deleted {
            deleted: String,
        }
        let deleted: Deleted =
            decode(methods::DELETE_AUTOMATION, json!({ "deleted": "auto-1" })).unwrap();
        assert_eq!(deleted.deleted, "auto-1");
    }

    #[test]
    fn demo_host_answers_only_the_bot_ledger_methods() {
        for method in [
            methods::OPEN_BOT_CONVERSATION,
            methods::NEW_BOT_CHAT,
            methods::LIST_BOT_THREADS,
            methods::LIST_TASKS,
            methods::LIST_AUTOMATIONS,
            methods::SET_AUTOMATION_PAUSED,
            methods::LIST_WORKFLOW_RUNS,
            methods::LIST_REPLY_EXPECTATIONS,
        ] {
            assert!(demo_bot_ledger_method(method), "{method} should reach the demo host");
        }
        for method in [
            methods::MENTION_BOTS,
            methods::LIST_AUTOMATION_RUNS,
            methods::DELETE_AUTOMATION,
        ] {
            assert!(!demo_bot_ledger_method(method), "{method} should keep the demo's None/empty");
        }
    }
}
