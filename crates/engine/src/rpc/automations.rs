//! A bot's automations on the IPC, and the event intake they fire from
//! (issues #31, ADR 0017).
//!
//! An automation is a bot's own standing wiring, so every call here is pinned
//! the way [`super::bot_threads`] pins threads: an agent caller works as **the
//! bot whose conversation is calling**, and the `botId` it sent is replaced
//! with that bot before anything is written. A chat that is not a bot's own
//! conversation (another bot's, a child thread, a person's) is refused by name
//! — the feature is the conversation's, not the id's.
//!
//! Two refusals are about the row being *fireable* rather than about identity,
//! and both are by name: a trigger that cannot be armed (an unreadable cron
//! expression, an unknown timezone, a moment already past) is never stored as
//! something that will silently never fire, and a bot whose turns run on
//! another device is refused because this device's file is the one that fires
//! ([`crate::automations`]).
//!
//! The event intake is the one call that is not a bot's: a webhook has no
//! conversation to run in, and what it does is hand a payload to whatever
//! automations already declared it.

use chrono::Utc;
use zeron_proto::automation::{Automation, AutomationSurface, Trigger, WhenMissed};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;

impl EngineRpc {
    /// `CreateAutomation {botId?, name, prompt, trigger, whenMissed?, thread?,
    /// keepRunning?, model?, reasoning?, chatId?}` → the row.
    pub(super) fn create_automation(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
            name: String,
            prompt: String,
            trigger: Trigger,
            #[serde(default)]
            when_missed: WhenMissed,
            /// Where a run's work is read: nowhere but the Bot Dashboard (the
            /// default), or the chat that made it. `thread` is what callers
            /// sent before issue #425's Phase 3 (`main` was the chat,
            /// `child` a thread); both still name a surface, so an older
            /// client keeps the behaviour it asked for.
            #[serde(default, alias = "thread")]
            surface: Option<String>,
            #[serde(default)]
            keep_running: bool,
            #[serde(default)]
            model: Option<String>,
            #[serde(default)]
            reasoning: Option<String>,
            /// Where the card goes (the conversation that asked). The bot's own
            /// conversation when not given.
            #[serde(default)]
            chat_id: Option<String>,
        }
        let mut p: Params = super::parse_params(params)?;
        if p.name.trim().is_empty() {
            return Err(RpcError::BadParams("an automation needs a name".into()));
        }
        if p.prompt.trim().is_empty() {
            return Err(RpcError::BadParams("an automation needs a prompt".into()));
        }
        // An agent makes its own bot's automations, never another bot's.
        if let Some(calling) = super::bot_threads::calling_chat() {
            let bot = self.bot_conversation(&calling)?;
            p.bot_id = Some(bot);
            p.chat_id = Some(calling);
        }
        let bot_id = p
            .bot_id
            .ok_or_else(|| RpcError::BadParams("an automation needs a botId".into()))?;
        let bot = self
            .workspace
            .bot(&bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
        if bot.is_archived() {
            return Err(RpcError::Failed(format!(
                "bot {} is archived: it holds no automations",
                bot.id
            )));
        }
        if bot.device_id != self.doc_host.device_id() {
            return Err(RpcError::Failed(format!(
                "bot {} runs on {} — its automations are made there",
                bot.id, bot.device_id
            )));
        }
        let Some(store) = self.doc_host.automations() else {
            return Err(RpcError::Failed(
                "the automation ledger is not wired here".into(),
            ));
        };
        let now = Utc::now();
        // The chat it is made in, when the caller names one: it is where the
        // card lives and where a surfaced run reports (issue #268). Never a
        // default — a bot has no main conversation (issue #425's Phase 3), so
        // an automation made from the Dashboard has no chat at all and is read
        // where it is listed.
        let anchor = p.chat_id.clone();
        // A row's anchor is a conversation this bot can be woken in, on this
        // device: a card in a chat that is not the bot's would say a run happened
        // somewhere it never will.
        if let Some(chat_id) = anchor.clone() {
            let chat = self
                .workspace
                .chat(&chat_id)
                .map_err(failed)?
                .ok_or_else(|| RpcError::Failed(format!("no such chat: {chat_id}")))?;
            if !chat.is_bot_user_chat_of(&bot) {
                return Err(RpcError::Failed(format!(
                    "chat {chat_id} is not a conversation of bot {}",
                    bot.id
                )));
            }
            if chat.device_id != self.doc_host.device_id() {
                return Err(RpcError::Failed(format!(
                    "chat {chat_id} is on {} — its automations are made there",
                    chat.device_id
                )));
            }
        }
        // The default is the background (issue #425's Phase 3): a run is
        // recorded on the Bot Dashboard, and only an automation that asked to
        // be surfaced is read in a chat.
        let surface = p
            .surface
            .as_deref()
            .and_then(AutomationSurface::parse)
            .unwrap_or_default();
        let row = Automation {
            id: format!("automation-{}", crate::new_id()),
            bot_id: bot.id.clone(),
            name: p.name.trim().chars().take(120).collect(),
            prompt: p.prompt.trim().to_string(),
            chat_id: anchor,
            trigger: p.trigger,
            when_missed: p.when_missed,
            surface,
            keep_running: p.keep_running,
            model: p.model,
            reasoning: p.reasoning,
            device_id: self.doc_host.device_id().to_string(),
            paused: false,
            next_due_at: None,
            last_fired_at: None,
            last_success_at: None,
            created_at: now,
            updated_at: now,
        };
        let stored = store.insert(row, now).map_err(RpcError::Failed)?;
        // The card, in the chat that made it — only for an automation that
        // surfaces there (issue #425's Phase 3): a background row's record is
        // the Bot Dashboard's own list, and a card nobody asked for would put
        // every scheduled run into a conversation.
        if stored.surface == AutomationSurface::Chat
            && let Some(card_chat) = stored.chat_id.clone()
        {
            crate::automations::post_card(
                &self.doc_host,
                &self.workspace,
                &card_chat,
                &stored,
                "automation",
            );
        }
        RpcReply::value(&self.automation_view(&stored))
    }

    /// `ListAutomations {botId?, chatId?}` → `{automations}`.
    pub(super) fn list_automations(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
            #[serde(default)]
            chat_id: Option<String>,
        }
        let Some(store) = self.doc_host.automations() else {
            return RpcReply::value(&serde_json::json!({ "automations": [] }));
        };
        let mut p: Params = super::parse_params(params)?;
        // An agent reads its own bot's, whatever it named (a chat that is not
        // the bot's conversation reads nothing, and is told why).
        if let Some(calling) = super::bot_threads::calling_chat() {
            p.bot_id = Some(self.bot_conversation(&calling)?);
            p.chat_id = None;
        }
        // A chat id resolves to the bot whose conversation it is, so a caller
        // holding only the conversation needs no second lookup.
        if p.bot_id.is_none()
            && let Some(chat_id) = p.chat_id.as_deref()
            && let Some(bot_id) = self
                .workspace
                .chat(chat_id)
                .map_err(failed)?
                .and_then(|chat| chat.bot_id)
        {
            p.bot_id = Some(bot_id);
        }
        let now = Utc::now();
        let rows: Vec<Automation> = match p.bot_id.as_deref() {
            Some(bot_id) => store.of_bot(bot_id),
            // No bot named by the app: everything this device fires (the
            // person's own list, which is per bot in the sidebar).
            None => store.all(),
        };
        // One automation, one row, everywhere it is listed (issue #268): an id
        // that somehow appears twice is listed once, at its newest reading.
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let rows: Vec<Automation> = rows
            .into_iter()
            .filter(|row| seen.insert(row.id.clone()))
            .collect();
        let rows: Vec<serde_json::Value> = rows
            .iter()
            .map(|row| self.automation_view(row))
            .collect();
        RpcReply::value(&serde_json::json!({ "automations": rows, "now": now }))
    }

    /// `SetAutomationPaused {automationId, paused}` → the row.
    pub(super) fn set_automation_paused(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            automation_id: String,
            paused: bool,
        }
        let p: Params = super::parse_params(params)?;
        let row = self.automation_for_caller(&p.automation_id)?;
        let Some(store) = self.doc_host.automations() else {
            return Err(RpcError::Failed("the automation ledger is not wired here".into()));
        };
        let paused = p.paused;
        let updated = store
            .update_automation(&row.id, |row| row.paused = paused)
            .ok_or_else(|| RpcError::Failed(format!("no such automation: {}", p.automation_id)))?;
        let _ = updated;
        let row = store
            .get(&row.id)
            .ok_or_else(|| RpcError::Failed(format!("no such automation: {}", p.automation_id)))?;
        // The card says it too: the conversation keeps a truthful record of a
        // row the person paused from the card.
        crate::automations::post_card_changed(
            &self.doc_host,
            &self.workspace,
            &row,
            if row.paused { "paused" } else { "automation" },
        );
        RpcReply::value(&self.automation_view(&row))
    }

    /// `DeleteAutomation {automationId}`.
    pub(super) fn delete_automation(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            automation_id: String,
        }
        let p: Params = super::parse_params(params)?;
        let row = self.automation_for_caller(&p.automation_id)?;
        let Some(store) = self.doc_host.automations() else {
            return Err(RpcError::Failed("the automation ledger is not wired here".into()));
        };
        store
            .remove(&row.id)
            .ok_or_else(|| RpcError::Failed(format!("no such automation: {}", p.automation_id)))?;
        // The card says it too: the record is a conversation's, and a row that
        // is gone should not keep reading "active" there.
        crate::automations::post_card_changed(&self.doc_host, &self.workspace, &row, "deleted");
        RpcReply::value(&serde_json::json!({ "deleted": row.id }))
    }

    /// `ListAutomationRuns {automationId, limit?}` → `{runs}`, newest first.
    pub(super) fn list_automation_runs(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            automation_id: String,
            #[serde(default)]
            limit: Option<usize>,
        }
        let p: Params = super::parse_params(params)?;
        let Some(store) = self.doc_host.automations() else {
            return RpcReply::value(&serde_json::json!({ "runs": [] }));
        };
        // A run outlives its row (a one-shot deletes itself once it ran), so the
        // evidence stays readable: the row is resolved when it is still there,
        // and the runs themselves are what an agent is held to otherwise.
        let id = match self.resolve_automation(&p.automation_id) {
            Ok(row) => row.id,
            Err(RpcError::Failed(reason)) => {
                if !store.runs_of(&p.automation_id).is_empty() {
                    if let Some(calling) = super::bot_threads::calling_chat() {
                        let bot = self.bot_conversation(&calling)?;
                        let runs = store.runs_of(&p.automation_id);
                        if runs.iter().all(|run| run.bot_id != bot) {
                            return Err(RpcError::Failed(format!(
                                "automation {} is not {bot}'s",
                                p.automation_id
                            )));
                        }
                    }
                    p.automation_id.clone()
                } else {
                    return Err(RpcError::Failed(reason));
                }
            }
            Err(other) => return Err(other),
        };
        let limit = p.limit.unwrap_or(20).clamp(1, 200);
        let mut runs = store.runs_of(&id);
        runs.reverse();
        runs.truncate(limit);
        RpcReply::value(&serde_json::json!({ "runs": runs }))
    }

    /// `PostAutomationEvent {eventId?, source?, fields, body?}` → `{intake}`.
    ///
    /// The way an outside thing (a webhook, a service) reaches an automation.
    /// It is not a bot's call: what it does is hand one event to whatever
    /// automations already declared it, so it needs no conversation to run in
    /// and creates nothing on its own.
    pub(super) fn post_automation_event(
        &self,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default, alias = "id")]
            event_id: Option<String>,
            #[serde(default)]
            source: Option<String>,
            #[serde(default)]
            fields: std::collections::HashMap<String, String>,
            #[serde(default)]
            body: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let Some(store) = self.doc_host.automations() else {
            return Err(RpcError::Failed("the automation ledger is not wired here".into()));
        };
        // The intake is the app's and a webhook's, not an agent's: a bot posting
        // an event would be a bot firing other bots' automations.
        if zeron_rpc::caller() != zeron_rpc::Caller::Local
            && !matches!(zeron_rpc::caller(), zeron_rpc::Caller::Peer { .. })
        {
            return Err(RpcError::Failed(
                "only the app or a peer device posts automation events".into(),
            ));
        }
        let event = crate::automations::events::Event {
            id: p.event_id,
            source: p.source,
            fields: p.fields,
            body: p.body.unwrap_or_default(),
            received_at: Utc::now(),
        };
        let intake = store.intake_event(
            &self.workspace,
            &self.doc_host,
            self.doc_host.device_id(),
            event,
        );
        RpcReply::value(&intake)
    }

    /// One automation by id, unique id prefix, or exact name — the same
    /// address the bot-to-bot calls take, so a bot that only knows what the
    /// person called it can still act on it.
    fn resolve_automation(&self, named: &str) -> Result<Automation, RpcError> {
        let Some(store) = self.doc_host.automations() else {
            return Err(RpcError::Failed("the automation ledger is not wired here".into()));
        };
        let named = named.trim();
        if let Some(row) = store.get(named) {
            return Ok(row);
        }
        // A bot's own rows only: the caller's scope is decided once, here.
        let scope: Option<String> = match super::bot_threads::calling_chat() {
            Some(calling) => Some(self.bot_conversation(&calling)?),
            None => None,
        };
        let rows: Vec<Automation> = store
            .all()
            .into_iter()
            .filter(|row| scope.as_deref().is_none_or(|bot| row.bot_id == bot))
            .collect();
        let by_prefix: Vec<&Automation> = rows
            .iter()
            .filter(|row| row.id.starts_with(named))
            .collect();
        if by_prefix.len() == 1 {
            return Ok(by_prefix[0].clone());
        }
        if by_prefix.len() > 1 {
            return Err(RpcError::Failed(format!(
                "`{named}` fits {} automations: name one by its whole id",
                by_prefix.len()
            )));
        }
        let by_name: Vec<&Automation> = rows
            .iter()
            .filter(|row| row.name.eq_ignore_ascii_case(named))
            .collect();
        match by_name.as_slice() {
            [only] => Ok((*only).clone()),
            [] => Err(RpcError::Failed(format!("no such automation: {named}"))),
            many => {
                let ids: Vec<String> = many.iter().map(|row| row.id.clone()).collect();
                Err(RpcError::Failed(format!(
                    "`{named}` names {} automations ({}): name one by id",
                    many.len(),
                    ids.join(", ")
                )))
            }
        }
    }

    /// One automation, and the caller's reading of its state. An agent caller
    /// may only touch its own bot's rows: anything else is refused by name, the
    /// same way a thread is.
    fn automation_for_caller(&self, automation_id: &str) -> Result<Automation, RpcError> {
        let row = self.resolve_automation(automation_id)?;
        if let Some(calling) = super::bot_threads::calling_chat() {
            let bot = self.bot_conversation(&calling)?;
            if row.bot_id != bot {
                return Err(RpcError::Failed(format!(
                    "automation {automation_id} is not {}'s",
                    bot
                )));
            }
        }
        Ok(row)
    }

    /// The row as the list sees it: the trigger in words, the state (paused,
    /// held, blocked, active), the slot it is waiting for, and what came of the
    /// last run.
    fn automation_view(&self, row: &Automation) -> serde_json::Value {
        let store = self.doc_host.automations();
        let now = Utc::now();
        let status = store
            .as_ref()
            .map(|store| store.status_of(row, now))
            .unwrap_or_else(|| row.status());
        let last: Option<zeron_proto::AutomationRun> = store
            .as_ref()
            .and_then(|store| store.runs_of(&row.id).pop());
        let mut value = serde_json::to_value(row).unwrap_or_default();
        let object = value.as_object_mut().expect("a row is an object");
        object.insert("triggerText".into(), row.trigger.summary().into());
        object.insert(
            "status".into(),
            serde_json::to_value(status).unwrap_or_default(),
        );
        // The chat the row was made in: its card, and where a surfaced run
        // reports (issue #268). `None` is an automation with no chat — made
        // from the Bot Dashboard — whose runs are read there (issue #425's
        // Phase 3).
        object.insert(
            "chatId".into(),
            row.chat_id.clone().map_or(serde_json::Value::Null, serde_json::Value::from),
        );
        object.insert(
            "surface".into(),
            serde_json::Value::from(row.surface.as_str()),
        );
        object.insert(
            "runChatId".into(),
            last.as_ref()
                .map_or(serde_json::Value::Null, |run| serde_json::Value::from(run.chat_id.clone())),
        );
        object.insert("lastRun".into(), last.map_or(serde_json::Value::Null, |run| {
            serde_json::json!({
                "id": run.id,
                "status": run.status,
                "reason": run.reason,
                "dueAt": run.due_at,
                "createdAt": run.created_at,
                "finishedAt": run.finished_at,
                "result": run.result,
                "threadChatId": run.thread_chat_id,
            })
        }));
        value
    }
}

fn failed(error: crate::EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}
