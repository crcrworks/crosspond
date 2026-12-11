//! A bot opening a new top-level conversation of its own (issue #455), and the
//! bound that keeps a bot from filling the person's sidebar with them (issue
//! #425, §5's "no unbounded chat proliferation").
//!
//! `NewBotChat` (issue #180) already lets the *person* start one more
//! user-facing chat of a bot from the sidebar `+` or the Bot Dashboard. This is
//! the bot's own version of that control: a conversation-owning bot may ask the
//! engine for one, as itself, when the person asked for it or an independent
//! topic needs a transcript of its own.
//!
//! Two limits make that safe, of the same shape as the thread caps in
//! [`crate::bot_thread`] — a count and a rate, both small on purpose, and a
//! refusal that names the number actually enforced rather than silently
//! trimming:
//!
//! - [`MAX_BOT_CHATS`]: how many user-facing chats one bot may hold at once.
//!   Its main conversation is one of them, so a bot's ceiling is the chats a
//!   person can read under the bot's row in the sidebar — small enough that the
//!   Dashboard stays a list somebody reads.
//! - [`CHATS_PER_DAY`]: how many a bot may *open for itself* in a rolling day.
//!   A person's own presses do not count (they are deliberate and visible);
//!   this bounds the unattended case, which is the one #425 is about.
//!
//! A chat that names its own id is a retry, not a new chat, and is not counted
//! again: the same idempotence `NewBotChat` has.

/// The id of a bot's **workroom**: the chat its background work runs in (issue
/// #425's Phase 3) — an automation's run, a `[owed]` wake, a mention's turn.
///
/// It is not a conversation: nothing lists it in the sidebar, it is never a
/// bot's default address (a caller names it), and its transcript is machinery's
/// record of what the bot did unattended. One per bot, made on demand, so a bot
/// with no chat of the person's still has somewhere to work, and a bot that has
/// several does not get a second transcript of its own for machinery.
pub const WORKROOM_CHAT_PREFIX: &str = "bot-workroom-";

/// The workroom chat id of a bot: derived from the id, so every device agrees
/// on it without a stored pointer.
pub fn workroom_chat_id(bot_id: &str) -> String {
    format!("{WORKROOM_CHAT_PREFIX}{bot_id}")
}

/// Whether `chat_id` is a bot's workroom (one of the engine's chats, never a
/// conversation).
pub fn is_workroom_chat(chat_id: &str) -> bool {
    chat_id.starts_with(WORKROOM_CHAT_PREFIX)
}

/// How many user-facing chats one bot may hold at once. Small on purpose: more
/// than this and the bot's row is a list nobody reads (issue #425's "human
/// management capacity").
pub const MAX_BOT_CHATS: usize = 12;

/// How many top-level conversations one bot may open for itself in a rolling
/// day. A person pressing `+` is deliberate and unlimited; a bot doing it
/// unattended is the case the bound exists for.
pub const CHATS_PER_DAY: usize = 3;

/// The window [`CHATS_PER_DAY`] is counted over.
pub const CHATS_PER_DAY_WINDOW: chrono::Duration = chrono::Duration::hours(24);

/// The refusal one admission check reads: the number actually enforced, and
/// what is already there, so a caller is told why rather than trimmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotChatAdmission {
    /// How many the bot already holds against [`MAX_BOT_CHATS`].
    TooManyHeld { held: usize, max: usize },
    /// How many it opened itself inside the window, against [`CHATS_PER_DAY`].
    TooManyToday {
        opened: usize,
        max: usize,
        window_hours: i64,
    },
}

impl BotChatAdmission {
    /// The sentence a refused call answers with.
    pub fn refuse(self, bot_name: &str) -> String {
        match self {
            Self::TooManyHeld { held, max } => format!(
                "{bot_name} already has {held} conversations open (the limit is {max}): \
                 continue one of those, or ask the person to open another"
            ),
            Self::TooManyToday {
                opened,
                max,
                window_hours,
            } => format!(
                "{bot_name} has already opened {opened} conversations for itself in the last \
                 {window_hours} hours (the limit is {max}): the person can open another, or \
                 continue an existing one"
            ),
        }
    }
}

/// Whether `bot` may open one more user-facing chat for itself, given how many
/// it holds and how many it opened itself inside the window.
///
/// Pure, so the engine's admission and the tests read the same rule, and so the
/// refusal interpolates what is actually enforced.
pub fn admit_bot_chat(held: usize, opened_in_window: usize) -> Result<(), BotChatAdmission> {
    if held >= MAX_BOT_CHATS {
        return Err(BotChatAdmission::TooManyHeld {
            held,
            max: MAX_BOT_CHATS,
        });
    }
    if opened_in_window >= CHATS_PER_DAY {
        return Err(BotChatAdmission::TooManyToday {
            opened: opened_in_window,
            max: CHATS_PER_DAY,
            window_hours: CHATS_PER_DAY_WINDOW.num_hours(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bot_opens_a_conversation_until_a_limit_bites() {
        assert_eq!(admit_bot_chat(0, 0), Ok(()));
        assert_eq!(admit_bot_chat(MAX_BOT_CHATS - 1, 0), Ok(()));
        assert_eq!(
            admit_bot_chat(MAX_BOT_CHATS, 0),
            Err(BotChatAdmission::TooManyHeld {
                held: MAX_BOT_CHATS,
                max: MAX_BOT_CHATS,
            })
        );
        assert_eq!(
            admit_bot_chat(1, CHATS_PER_DAY),
            Err(BotChatAdmission::TooManyToday {
                opened: CHATS_PER_DAY,
                max: CHATS_PER_DAY,
                window_hours: 24,
            })
        );
        // The count is checked first: a bot at both limits is told the one
        // that will not clear on its own.
        assert!(matches!(
            admit_bot_chat(MAX_BOT_CHATS, CHATS_PER_DAY),
            Err(BotChatAdmission::TooManyHeld { .. })
        ));
    }

    #[test]
    fn a_refusal_names_the_number_that_is_enforced() {
        let held = BotChatAdmission::TooManyHeld { held: 12, max: 12 }.refuse("Ada");
        assert!(held.contains("12"), "{held}");
        assert!(held.contains("Ada"), "{held}");
        let today = BotChatAdmission::TooManyToday {
            opened: 3,
            max: 3,
            window_hours: 24,
        }
        .refuse("Ada");
        assert!(today.contains("24 hours"), "{today}");
        assert!(today.contains("the person can open another"), "{today}");
    }
}
