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

/// The bot's background chat id — [`zeron_proto::bot_inbox::bot_inbox_chat_id`],
/// spelled here so callers of the engine do not each import the proto module.
pub fn chat_id(bot_id: &str) -> String {
    zeron_proto::bot_inbox::bot_inbox_chat_id(bot_id)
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
/// on the bot's device, in the bot's home, running the bot's binding resolved
/// through the device's shared bot default — the same three things a
/// user-facing chat of the bot gets ([`crate::bots::conversation_config`]).
pub fn ensure(
    workspace: &WorkspaceHost,
    bot: &Bot,
    default_binding: Option<&BotBinding>,
) -> Result<String, crate::EngineError> {
    let chat_id = chat_id(&bot.id);
    if workspace.chat(&chat_id)?.is_some() {
        return Ok(chat_id);
    }
    let binding = crate::bots::effective_binding(&bot.backend, default_binding);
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
    }
}
