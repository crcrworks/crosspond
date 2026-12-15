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

/// Separator between a device-scoped bot's id and the device that owns its
/// background chat. Every device seeds its own built-in Settings bot under the
/// same id, so its inbox id carries the device too (ADR 0015 amendment).
pub const BOT_INBOX_DEVICE_SEPARATOR: char = '@';

/// The legacy (unscoped) id of `bot_id`'s background chat. Ordinary bots are
/// unique across the workspace, so their inbox id stays this; the built-in
/// Settings bot is per device and should use [`bot_inbox_chat_id_on`].
pub fn bot_inbox_chat_id(bot_id: &str) -> String {
    format!("{BOT_INBOX_CHAT_PREFIX}{bot_id}")
}

/// The id of `bot_id`'s background chat on `device_id`. The built-in Settings
/// bot exists once per device with the same id, so its inbox is scoped by the
/// device whose row owns it (`bot-inbox-settings@<device>`); every other bot's
/// id is already unique and stays unscoped.
pub fn bot_inbox_chat_id_on(bot_id: &str, device_id: &str) -> String {
    if bot_id == crate::SETTINGS_BOT_ID && !device_id.is_empty() {
        format!("{BOT_INBOX_CHAT_PREFIX}{bot_id}{BOT_INBOX_DEVICE_SEPARATOR}{device_id}")
    } else {
        bot_inbox_chat_id(bot_id)
    }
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
    if bot_id.is_empty() {
        return None;
    }
    if let Some((bot, device)) = bot_id.split_once(BOT_INBOX_DEVICE_SEPARATOR)
        && bot == crate::SETTINGS_BOT_ID
    {
        return (!device.is_empty()).then_some(crate::SETTINGS_BOT_ID);
    }
    Some(bot_id)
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
        // The built-in Settings bot is per device: its inbox id carries the
        // device, and still classifies as the one `settings` bot.
        let scoped = bot_inbox_chat_id_on(crate::SETTINGS_BOT_ID, "host");
        assert_eq!(scoped, "bot-inbox-settings@host");
        assert!(is_bot_inbox_chat(&scoped));
        assert_eq!(bot_of_inbox_chat(&scoped), Some(crate::SETTINGS_BOT_ID));
        assert_eq!(
            bot_inbox_chat_id_on("ada", "host"),
            "bot-inbox-ada",
            "an ordinary bot's id is already unique"
        );
        assert_eq!(bot_of_inbox_chat("bot-inbox-settings@"), None);
    }
}
