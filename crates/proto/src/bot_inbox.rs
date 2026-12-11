//! A bot's background chat: where work that nobody started from a chat runs
//! (issue #425, Phase 3).
//!
//! A bot is woken by things that are not a person typing in a transcript: an
//! automation's slot, a commitment it owes (`[owed]`), a message another bot
//! sent it (`[message from …]`), a mention (`[mention]`), a thread's result
//! (`[result for …]`), a collaboration member's turn. Before Phase 3 every one
//! of those landed in the bot's **main conversation** — one chat that was at
//! once the person's conversation with the bot, the place every automation card
//! and run result went, and the address every wake was delivered to. So the
//! engine had to *make* that chat for a bot that had no chat yet, and a bot
//! nobody had talked to still grew a transcript. That is the proliferation
//! #425 §5 names, and this is the sink that replaces it.
//!
//! **One background chat per bot, made lazily and never again.** Its id is
//! derived from the bot's ([`bot_inbox_chat_id`]), so two runners racing to
//! make it make one row (`create_chat_hosted` is idempotent by id), and a bot
//! with ten automations and a hundred wakes still holds exactly one. It is a
//! chat like any other — same runs, same turn queue, same transcript, same
//! tools — so nothing about execution changes; what changes is that it takes no
//! sidebar row (like a voice orchestrator's chat, [`crate::voice`]) and it is
//! not a conversation the person talks to the bot in:
//! [`Chat::is_bot_user_chat`](crate::Chat::is_bot_user_chat) answers false for
//! it, so it counts against no chat cap, hangs under no bot row, and is never a
//! thread's "own conversation" for the purpose of opening *more* user-facing
//! chats.
//!
//! It is nonetheless the bot working as itself: it carries the bot's id so a
//! turn there has the bot's identity, home, memory, skills and MCP servers
//! (`crate::bots::user_chat_bot`'s question, answered by
//! [`is_bot_inbox_chat`] as well as by a user-facing chat), and its threads are
//! the bot's threads.

/// The id prefix of a bot's background chat. The bot's id follows it, so the
/// chat is a function of the bot rather than a row anything has to remember.
pub const BOT_INBOX_CHAT_PREFIX: &str = "bot-inbox-";

/// The id of `bot_id`'s background chat.
pub fn bot_inbox_chat_id(bot_id: &str) -> String {
    format!("{BOT_INBOX_CHAT_PREFIX}{bot_id}")
}

/// Whether `chat_id` is a background chat (any bot's). Read from the id, so a
/// chat whose row has not arrived yet — or has just been deleted — is still
/// classified: a background chat is never shown to the person, whatever state
/// its row is in.
pub fn is_bot_inbox_chat(chat_id: &str) -> bool {
    chat_id.starts_with(BOT_INBOX_CHAT_PREFIX)
}

/// The bot whose background chat `chat_id` is, when it is one.
pub fn bot_of_inbox_chat(chat_id: &str) -> Option<&str> {
    let bot_id = chat_id.strip_prefix(BOT_INBOX_CHAT_PREFIX)?;
    (!bot_id.is_empty()).then_some(bot_id)
}

/// What a background chat's row is titled. It has no sidebar row, so no person
/// reads it; the title is for a ledger dump, a log line and the Dashboard's
/// "background" section, which says what the chat is rather than naming it
/// after the bot (a chat titled after the bot would read as its conversation).
pub const BOT_INBOX_CHAT_TITLE: &str = "Background";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_background_chat_is_named_for_its_bot() {
        assert_eq!(bot_inbox_chat_id("ada"), "bot-inbox-ada");
        assert!(is_bot_inbox_chat(&bot_inbox_chat_id("ada")));
        assert_eq!(bot_of_inbox_chat("bot-inbox-ada"), Some("ada"));
        // The person's own chats and a bot's conversation are not background.
        assert!(!is_bot_inbox_chat("chat-1"));
        assert!(!is_bot_inbox_chat("voice-orchestrator-1"));
        assert_eq!(bot_of_inbox_chat("chat-1"), None);
        // A prefix with no bot names nobody, so it is not a background chat of
        // some empty-id bot.
        assert_eq!(bot_of_inbox_chat(BOT_INBOX_CHAT_PREFIX), None);
    }
}
