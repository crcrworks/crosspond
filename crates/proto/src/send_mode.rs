//! What a message sent while a turn runs does (issue #428): wait in the queue,
//! or go into the live turn as a steer.
//!
//! Sending mid-turn always went through the queue, and the only way into the
//! running turn was a second click on the queued row (its Steer action). Two
//! hops, and the second one looks inert for the whole 380 ms the transcript
//! glides. The choice is now a setting, in two tiers exactly as a bot's thread
//! limits are (issue #406):
//!
//! ```text
//! bot's own row → this device's setting → the built-in default (Queue)
//! ```
//!
//! The default is [`SendMode::Queue`], so every existing bot, device and row
//! written by an older peer behaves as it did before the setting existed. The
//! *sender* decides — ZGX's `chat.send` reads the resolved mode and writes
//! either a queued row or a `Steer` command — because the host deliberately
//! never promotes a queue row into a live turn on its own.
//!
//! A steer is not a promise that the words land in the agent's turn this
//! instant: a turn-boundary agent (Antigravity, Hermes, fx) reads its mailbox
//! only after the turn, and the host holds the prompt until then rather than
//! interrupting. That is the same matrix a queued row's Steer action takes.

use serde::{Deserialize, Serialize};

/// What a mid-turn send does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SendMode {
    /// Park it on the chat's queue until the turn ends (the default, and what
    /// every send did before the setting existed).
    #[default]
    Queue,
    /// Deliver it into the live turn: a `Steer` command the host reads at
    /// once, or holds to the turn's end where the agent only reads input
    /// between turns.
    Steer,
}

impl SendMode {
    /// The value as a row stores it: absent means unset (a row written before
    /// the setting existed, or by a peer that does not know it).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::Steer => "steer",
        }
    }

    /// An unknown word is `None`: a newer peer's mode is not resolved into a
    /// mode this build does not have — it is left unset, which reads as the
    /// device's choice and then as the default.
    pub fn from_str(word: &str) -> Option<Self> {
        match word {
            "queue" => Some(Self::Queue),
            "steer" => Some(Self::Steer),
            _ => None,
        }
    }

    /// The mode a bot's row plus this device's setting resolve to. A bot that
    /// names none follows the device, which names none only when nobody chose
    /// anything here — then the built-in default.
    pub fn resolve(bot: Option<Self>, device: Option<Self>) -> Self {
        bot.or(device).unwrap_or_default()
    }

    /// A row's value as a choice: the string it carries, `None` when the row
    /// has none (not chosen) or carries a word this build has no mode for.
    pub fn from_row(row: &serde_json::Value) -> Option<Self> {
        row.as_str().and_then(Self::from_str)
    }
}

/// This device's send mode, as `GetSendMode` answers it: `settings` is what
/// the person chose here (absent: the built-in default), and `resolved` is
/// what a chat with no bot above it actually sends with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendModeStatus {
    pub settings: Option<SendMode>,
    pub resolved: SendMode,
}

impl Default for SendModeStatus {
    fn default() -> Self {
        Self {
            settings: None,
            resolved: SendMode::default(),
        }
    }
}

impl SendModeStatus {
    pub fn of(settings: Option<SendMode>) -> Self {
        Self {
            settings,
            resolved: SendMode::resolve(None, settings),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_written_before_the_setting_reads_as_unset() {
        // Every existing bot: no field, no choice, and the send queues as it
        // always did, whatever the device says.
        assert_eq!(SendMode::resolve(None, None), SendMode::Queue);
        assert_eq!(
            SendMode::resolve(None, Some(SendMode::Steer)),
            SendMode::Steer
        );
        assert_eq!(
            SendMode::resolve(Some(SendMode::Queue), Some(SendMode::Steer)),
            SendMode::Queue
        );
    }

    #[test]
    fn a_word_a_peer_does_not_know_is_not_a_choice() {
        assert_eq!(SendMode::from_str("steer"), Some(SendMode::Steer));
        assert_eq!(SendMode::from_str("queue"), Some(SendMode::Queue));
        assert_eq!(SendMode::from_str("brake"), None);
        assert_eq!(SendMode::as_str(SendMode::Steer), "steer");
    }

    #[test]
    fn the_status_resolves_the_device_over_the_default() {
        assert_eq!(SendModeStatus::default().resolved, SendMode::Queue);
        assert_eq!(
            SendModeStatus::of(Some(SendMode::Steer)).resolved,
            SendMode::Steer
        );
    }
}
