//! A bot's background chat (issue #425, Phase 3): the one chat per bot that
//! scheduled work, owed commitments, mail, mentions and thread results run in,
//! so none of them has to make — or grow — a chat the person reads.
//!
//! The id is [`zeron_proto::bot_inbox::bot_inbox_chat_id`]'s, a function of the
//! bot, so this is *make it if it is not here* rather than *keep track of it*:
//! two racing callers make one row, a deleted one is made again on the next
//! wake, and a bot with a hundred automations still holds one. What the row is
//! to the bot is [`BotChatKind::Background`](zeron_proto::BotChatKind): it runs
//! as the bot (identity, home, memory, skills, MCP servers) but takes no
//! sidebar row and counts against no chat cap.
//!
//! Nothing here decides *whether* work runs in the background — that is each
//! caller's rule (an automation with no chat of its own, a commitment, mail
//! from a bot, a mention, a thread's result). This module only answers "where,
//! and is it there".

use zeron_proto::{Bot, BotBinding, BotChatKind};

use crate::bots::BotStore;
use crate::workspace_host::WorkspaceHost;

/// The bot's unscoped background chat id — the legacy form the built-in
/// Settings bot used before its inbox id was scoped by device (ADR 0015).
pub fn chat_id(bot_id: &str) -> String {
    zeron_proto::bot_inbox::bot_inbox_chat_id(bot_id)
}

/// The background chat id for this bot row: device-scoped for the built-in
/// Settings bot (which exists once per device under the same id), unchanged for
/// every ordinary bot.
pub fn chat_id_for(bot: &Bot) -> String {
    zeron_proto::bot_inbox::bot_inbox_chat_id_on(&bot.id, &bot.device_id)
}

/// Whether `chat_id` is a bot's background chat (any bot's).
pub fn is_background(chat_id: &str) -> bool {
    zeron_proto::bot_inbox::is_bot_inbox_chat(chat_id)
}

/// Make sure `bot`'s background chat exists on this device, and answer its id.
///
/// Idempotent by id: an existing chat is returned untouched (a row the person
/// archived stays archived — the *wake* rules decide whether an archived chat
/// is woken, exactly as they did for the main conversation). The chat is made
/// on the bot's device, in the bot's home, running the bot's own binding — the
/// same three things a user-facing chat of the bot gets
/// ([`crate::bots::conversation_config`]). `_default_binding` is kept for
/// signature compatibility and ignored (issue #641: the shared default is a
/// creation-time value, not a live layer).
pub fn ensure(
    workspace: &WorkspaceHost,
    bot: &Bot,
    _default_binding: Option<&BotBinding>,
) -> Result<String, crate::EngineError> {
    let chat_id = chat_id_for(bot);
    if workspace.chat(&chat_id)?.is_some() {
        return Ok(chat_id);
    }
    if migrated_legacy_settings_chat(workspace, bot, &chat_id)? && workspace.chat(&chat_id)?.is_some() {
        return Ok(chat_id);
    }
    let binding = crate::bots::effective_binding(&bot.backend, None);
    workspace.create_chat_hosted(
        &chat_id,
        None,
        Some(&bot.device_id),
        Some(&bot.device_id),
        Some(crate::bots::conversation_config(&binding)),
        Some(BotStore::home_cwd(&bot.id)),
        None,
        None,
    )?;
    // Said outright rather than read back from the bot row: the row does not
    // name this chat (nothing does — the id is the function), so
    // `set_chat_bot` would have no way to know it is a background chat and
    // would mark it a thread.
    workspace.set_chat_bot_as(&chat_id, &bot.id, BotChatKind::Background)?;
    workspace.rename_chat(&chat_id, zeron_proto::bot_inbox::BOT_INBOX_CHAT_TITLE)?;
    Ok(chat_id)
}

/// Migrate the legacy unscoped Settings background chat (`bot-inbox-settings`)
/// to its device-scoped id on the device whose Settings row owns it.
///
/// A pre-scoping inbox was one row shared by every device's Settings bot; its
/// messages stay in a background chat, so the row (and its stored transcript)
/// moves to `bot-inbox-settings@<device>` rather than being abandoned. Another
/// device's legacy row is left for its owner. Idempotent.
pub fn migrate_legacy_settings_chat(
    workspace: &WorkspaceHost,
    bot: &Bot,
) -> Result<Option<String>, crate::EngineError> {
    if bot.id != zeron_proto::SETTINGS_BOT_ID {
        return Ok(None);
    }
    let new_id = chat_id_for(bot);
    if workspace.chat(&new_id)?.is_some() {
        return Ok(Some(new_id));
    }
    if migrated_legacy_settings_chat(workspace, bot, &new_id)? {
        return Ok(Some(new_id));
    }
    Ok(None)
}

fn migrated_legacy_settings_chat(
    workspace: &WorkspaceHost,
    bot: &Bot,
    new_id: &str,
) -> Result<bool, crate::EngineError> {
    if bot.id != zeron_proto::SETTINGS_BOT_ID || new_id == chat_id(&bot.id) {
        return Ok(false);
    }
    let old_id = chat_id(&bot.id);
    let Some(legacy) = workspace.chat(&old_id)? else {
        return Ok(false);
    };
    if legacy.device_id != bot.device_id {
        // The row belongs to another device's Settings; its owner migrates it.
        return Ok(false);
    }
    if workspace.chat(new_id)?.is_some() {
        return Ok(true);
    }
    let rekeyed = workspace.rekey_chat(&old_id, new_id)?;
    Ok(rekeyed)
}

/// Where a bot's unattended work is *addressed*: the chats a person reads are
/// the ones they already have with it, so work that is not an automation's own
/// report goes to the newest of those; a bot with none is addressed through its
/// background chat.
///
/// This is the difference between the two questions, and why both exist:
///
/// - [`ensure`] is "where does scheduled work run" — its answer is the
///   background chat, so a bot's automations never post into a chat the person
///   reads (issue #425, Phase 3: no user-facing chat by default).
/// - [`address`] is "where does something addressed *to the bot* land" — mail
///   from another bot, a mention, an owed commitment, a reply expectation, a
///   thread with no chat named. If the person already has a chat with the bot,
///   that is where they will look, so it is used; the background chat is the
///   answer only when there is nothing better, which is exactly a bot nobody
///   has talked to yet. Neither ever makes a chat the person reads.
///
/// `conversation_chat_id` is a preference here, not a requirement: its chat is
/// used while it is still a live chat of this bot on this device, and a bot row
/// without it — or whose chat was archived — simply falls through to the newest
/// chat (or the background chat).
pub fn address(workspace: &WorkspaceHost, bot: &Bot) -> Result<String, crate::EngineError> {
    let device = workspace.device_id();
    let live = |chat_id: &str| -> Option<String> {
        workspace
            .chat(chat_id)
            .ok()
            .flatten()
            .filter(|chat| {
                !chat.archived && chat.device_id == device && chat.is_bot_user_chat_of(bot)
            })
            .map(|chat| chat.id)
    };
    if let Some(chat_id) = bot.conversation_chat_id.as_deref()
        && let Some(chat_id) = live(chat_id)
    {
        return Ok(chat_id);
    }
    let newest = workspace
        .read_chats()?
        .into_iter()
        .filter(|chat| !chat.archived && chat.device_id == device && chat.is_bot_user_chat_of(bot))
        .max_by(|a, b| {
            (a.last_message_at.unwrap_or(a.created_at), &a.id)
                .cmp(&(b.last_message_at.unwrap_or(b.created_at), &b.id))
        })
        .map(|chat| chat.id);
    match newest {
        Some(chat_id) => Ok(chat_id),
        None => ensure(workspace, bot, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chat_id_is_the_bot_s_own() {
        assert_eq!(chat_id("ada"), "bot-inbox-ada");
        assert!(is_background(&chat_id("ada")));
        assert!(!is_background("chat-1"));
        let mut settings = Bot {
            id: zeron_proto::SETTINGS_BOT_ID.into(),
            name: "Settings".into(),
            device_id: "device-a".into(),
            home: None,
            backend: BotBinding {
                harness: zeron_proto::HarnessId::Mock,
                model: None,
                reasoning: None,
            },
            conversation_chat_id: None,
            projects: Vec::new(),
            skills: Vec::new(),
            mcp_servers: Vec::new(),
            thread_limits: Default::default(),
            threads: Default::default(),
            send_mode: None,
            tool_profile: Default::default(),
            created_at: chrono::Utc::now(),
            updated_at: None,
            archived_at: None,
        };
        assert_eq!(chat_id_for(&settings), "bot-inbox-settings@device-a");
        settings.id = "ada".into();
        assert_eq!(chat_id_for(&settings), "bot-inbox-ada");
    }
}
