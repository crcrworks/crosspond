//! Demo bot ledgers: the device-local host rows a bot's Dashboard, Info
//! sheet and composer tray read (`ListBotThreads`, `ListTasks`,
//! `ListAutomations`, `ListWorkflowRuns`, `ListReplyExpectations`).
//!
//! The demo seeds bots and their synced chats (see `fixtures.rs`); the
//! ledgers below give those bots something to show so the mobile bot screens
//! can be exercised offline, the way the host answers in live mode. Shapes
//! are the wire rows `host_ledger.rs` decodes: camelCase fields, statuses
//! kept as the host's wire strings.

use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};

const MAC: &str = "dev-mac";

pub(crate) fn threads(now: DateTime<Utc>) -> Vec<Value> {
    let at = |minutes: i64| now - Duration::minutes(minutes);
    vec![
        json!({
            "threadId": "thread-atlas-sweep",
            "botId": "bot-atlas",
            "parentChatId": "chat-atlas",
            "parentTurnId": "turn-atlas-1",
            "chipChatId": null,
            "chipTurnId": null,
            "childChatId": "chat-atlas-sweep-diff",
            "deviceId": MAC,
            "title": "Diff the two rows",
            "brief": "Compare the Android and iOS bot rows.",
            "harness": "claude-code",
            "model": "claude-opus-5",
            "reasoning": "high",
            "workspace": null,
            "subbotId": null,
            "status": "running",
            "messageId": "msg-atlas-1",
            "createdAt": at(12),
            "updatedAt": at(1),
            "settledAt": null,
            "resultTurnId": null,
        }),
        json!({
            "threadId": "thread-atlas-regression",
            "botId": "bot-atlas",
            "parentChatId": "chat-atlas",
            "parentTurnId": "turn-atlas-2",
            "chipChatId": null,
            "chipTurnId": null,
            "childChatId": "chat-atlas-sweep",
            "deviceId": MAC,
            "title": "Regression sweep for the home tree",
            "brief": "Check the Bots section on a phone.",
            "harness": "claude-code",
            "model": "claude-opus-5",
            "reasoning": "high",
            "workspace": null,
            "subbotId": null,
            "status": "awaitingInput",
            "messageId": "msg-atlas-2",
            "createdAt": at(4),
            "updatedAt": at(2),
            "settledAt": null,
            "resultTurnId": null,
        }),
        json!({
            "threadId": "thread-veil-pinning",
            "botId": "bot-veil",
            "parentChatId": "chat-veil-bot",
            "parentTurnId": "turn-veil-1",
            "chipChatId": null,
            "chipTurnId": null,
            "childChatId": "chat-veil-pinning",
            "deviceId": MAC,
            "title": "Transcript pinning on the home tree",
            "brief": "Check the transcript anchor.",
            "harness": "claude-code",
            "model": "claude-fable-5",
            "reasoning": "xhigh",
            "workspace": null,
            "subbotId": null,
            "status": "running",
            "messageId": "msg-veil-1",
            "createdAt": at(20),
            "updatedAt": at(1),
            "settledAt": null,
            "resultTurnId": null,
        }),
        json!({
            "threadId": "thread-atlas-old",
            "botId": "bot-atlas",
            "parentChatId": "chat-atlas",
            "parentTurnId": "turn-atlas-0",
            "chipChatId": null,
            "chipTurnId": null,
            "childChatId": "chat-atlas-sweep",
            "deviceId": MAC,
            "title": "Earlier row audit",
            "brief": "Finished before this build.",
            "harness": "claude-code",
            "model": "claude-opus-5",
            "reasoning": "high",
            "workspace": null,
            "subbotId": null,
            "status": "completed",
            "messageId": "msg-atlas-0",
            "createdAt": at(180),
            "updatedAt": at(150),
            "settledAt": at(150),
            "resultTurnId": "turn-atlas-0-result",
        }),
    ]
}

pub(crate) fn tasks(now: DateTime<Utc>) -> Vec<Value> {
    let at = |minutes: i64| now - Duration::minutes(minutes);
    vec![
        json!({
            "taskId": "task-atlas-surface",
            "botId": "bot-atlas",
            "parentChatId": "chat-atlas",
            "parentTurnId": "turn-atlas-1",
            "title": "Ship the Android bot surface",
            "status": "inProgress",
            "open": true,
            "workflow": "development",
            "stage": "implement",
            "threads": [
                { "threadId": "thread-atlas-sweep", "chatId": "chat-atlas-sweep-diff", "addedAt": at(12) },
                { "threadId": "thread-atlas-regression", "chatId": "chat-atlas-sweep", "addedAt": at(4) },
            ],
            "createdAt": at(12),
            "updatedAt": at(1),
            "closedAt": null,
        }),
        json!({
            "taskId": "task-atlas-tray",
            "botId": "bot-atlas",
            "parentChatId": "chat-atlas",
            "parentTurnId": null,
            "title": "Confirm the Threads tray copy",
            "status": "waitingUser",
            "open": true,
            "workflow": null,
            "stage": null,
            "threads": [],
            "createdAt": at(40),
            "updatedAt": at(3),
            "closedAt": null,
        }),
        json!({
            "taskId": "task-atlas-archive",
            "botId": "bot-atlas",
            "parentChatId": "chat-atlas",
            "parentTurnId": null,
            "title": "Archive old bot chats",
            "status": "open",
            "open": true,
            "workflow": null,
            "stage": null,
            "threads": [],
            "createdAt": at(90),
            "updatedAt": at(90),
            "closedAt": null,
        }),
        json!({
            "taskId": "task-atlas-done",
            "botId": "bot-atlas",
            "parentChatId": "chat-atlas",
            "parentTurnId": null,
            "title": "Audit the old row layout",
            "status": "done",
            "open": false,
            "workflow": null,
            "stage": null,
            "threads": [],
            "createdAt": at(180),
            "updatedAt": at(150),
            "closedAt": at(150),
        }),
    ]
}

pub(crate) fn automations(now: DateTime<Utc>) -> Vec<Value> {
    let at = |minutes: i64| now - Duration::minutes(minutes);
    vec![
        json!({
            "id": "auto-atlas-triage",
            "botId": "bot-atlas",
            "name": "Morning triage",
            "prompt": "Review the open tasks and pick what needs me.",
            "triggerText": "every day 7:00 (Asia/Tokyo)",
            "status": "active",
            "deviceId": MAC,
            "paused": false,
            "nextDueAt": now + Duration::hours(3),
            "lastFiredAt": at(300),
            "lastSuccessAt": at(300),
            "createdAt": at(2880),
            "updatedAt": at(300),
        }),
        json!({
            "id": "auto-atlas-sweep",
            "botId": "bot-atlas",
            "name": "Nightly archive sweep",
            "prompt": "Archive chats that have been quiet for a week.",
            "triggerText": "every day 2:00 (Asia/Tokyo)",
            "status": "paused",
            "deviceId": MAC,
            "paused": true,
            "nextDueAt": null,
            "lastFiredAt": at(1440),
            "lastSuccessAt": at(1440),
            "createdAt": at(4320),
            "updatedAt": at(120),
        }),
        json!({
            "id": "auto-veil-drip",
            "botId": "bot-veil",
            "name": "Veil status check",
            "prompt": "Report the veil frame rate.",
            "triggerText": "every hour",
            "status": "active",
            "deviceId": MAC,
            "paused": false,
            "nextDueAt": now + Duration::minutes(30),
            "lastFiredAt": at(30),
            "lastSuccessAt": at(30),
            "createdAt": at(1440),
            "updatedAt": at(30),
        }),
    ]
}

pub(crate) fn workflow_runs(now: DateTime<Utc>) -> Vec<Value> {
    let at = |minutes: i64| now - Duration::minutes(minutes);
    vec![json!({
        "id": "run-atlas-surface",
        "taskId": "task-atlas-surface",
        "chatId": "chat-atlas",
        "workflow": "development",
        "stage": "implement",
        "criteria": [
            "Android shows the Bots section with each bot's chats",
            "A bot row opens its Dashboard and Info",
            "Bot chats show the Tasks and Threads tray"
        ],
        "loops": { "review-fix": 1 },
        "finished": false,
        "summary": "implement · review-fix 1/3",
        "createdAt": at(12),
        "updatedAt": at(1),
    })]
}

pub(crate) fn reply_expectations(now: DateTime<Utc>) -> Vec<Value> {
    let at = |minutes: i64| now - Duration::minutes(minutes);
    vec![json!({
        "id": "expect-atlas-hermes",
        "senderBotId": "bot-atlas",
        "senderChatId": "chat-atlas",
        "recipientBotId": "bot-hermes",
        "recipientChatId": "chat-hermes",
        "subject": "Which build should I ship?",
        "body": "The Android bot surface is ready for a second pair of eyes.",
        "status": "pending",
        "checkAt": now + Duration::minutes(10),
        "closing": null,
        "createdAt": at(30),
        "updatedAt": at(30),
    })]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_ledger as hl;

    #[test]
    fn demo_bot_ledgers_decode_as_the_host_rows() {
        let now = Utc::now();
        let threads: Vec<hl::BotThreadSummary> =
            serde_json::from_value(Value::Array(threads(now))).unwrap();
        assert!(threads.iter().any(|t| t.status == "running"));
        let tasks: Vec<hl::TaskSummary> = serde_json::from_value(Value::Array(tasks(now))).unwrap();
        assert!(tasks.iter().any(|t| t.open && t.threads.len() == 2));
        let automations: Vec<hl::AutomationSummary> =
            serde_json::from_value(Value::Array(automations(now))).unwrap();
        assert!(automations.iter().any(|a| a.paused));
        let runs: Vec<hl::WorkflowRunSummary> =
            serde_json::from_value(Value::Array(workflow_runs(now))).unwrap();
        assert!(!runs[0].criteria.is_empty());
        let waits: Vec<hl::ReplyExpectationSummary> =
            serde_json::from_value(Value::Array(reply_expectations(now))).unwrap();
        assert_eq!(waits[0].status, "pending");
    }
}
