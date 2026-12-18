//! What a chat row's `unreadCount` means, counted from its transcript.
//!
//! One rule for every writer: a reply is the chat's own assistant entry or a
//! bot reply posted into it by a mention. Folded continuations belong to their
//! root (one reply, not one per segment), and the person's own or machinery's
//! rows never count. When the person marked a transcript entry unread, every
//! reply from that entry onward counts until the chat is seen; otherwise a
//! reply counts when it finished after the chat's `lastSeenAt`.

use std::collections::HashSet;

use zeron_doc::{MessagePart, MessageRole, SessionMessageEntry};

use crate::doc_host::DocHost;
use crate::workspace_host::WorkspaceHost;

/// When a reply landed for seen-boundary purposes: its creation plus its
/// wall-clock duration. A reply that began streaming before the person opened
/// the chat but finished after they looked is still unread, matching the
/// `lastMessageAt` that `set_chat_last_message` stamps at finish.
fn reply_at(entry: &SessionMessageEntry) -> i64 {
    entry.created_at + entry.duration_ms.unwrap_or(0).max(0)
}

/// Whether an entry is a reply the person reads (as opposed to their own
/// message or the machinery's system seam).
fn is_reply(entry: &SessionMessageEntry) -> bool {
    match entry.role {
        MessageRole::Assistant => true,
        MessageRole::System => entry
            .parts
            .iter()
            .any(|part| matches!(part, MessagePart::BotReply { .. })),
        MessageRole::User => false,
    }
}

/// Count the replies the person has not read.
///
/// `unread_from` is the transcript entry a person marked unread from (a
/// "Mark unread" boundary); `seen_ms` is `lastSeenAt` in epoch millis.
pub(crate) fn count_replies(
    entries: &[SessionMessageEntry],
    seen_ms: Option<i64>,
    unread_from: Option<&str>,
) -> u32 {
    let marked = unread_from
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .and_then(|id| entries.iter().position(|entry| entry.id == id));
    let mut chains: HashSet<&str> = HashSet::new();
    let mut unread = 0usize;
    for (index, entry) in entries.iter().enumerate() {
        let include = match marked {
            Some(start) => index >= start,
            None => seen_ms.is_none_or(|seen| reply_at(entry) > seen),
        };
        if !include || !is_reply(entry) {
            continue;
        }
        // A continuation (folded segment) shares its root's chain: count the
        // reply once, even when the boundary falls between root and tail.
        let chain = entry
            .continuation_of
            .as_deref()
            .unwrap_or(entry.id.as_str());
        if chains.insert(chain) {
            unread += 1;
        }
    }
    u32::try_from(unread).unwrap_or(u32::MAX)
}

/// Recount `chat_id`'s unread replies from its transcript and persist the
/// count on its workspace chat row. Called whenever replies land or a turn
/// settles, so every device's sidebar can show how much waits.
pub(crate) fn note_unread(doc_host: &DocHost, workspace: &WorkspaceHost, chat_id: &str) {
    let (seen, unread_from) = match workspace.chat(chat_id) {
        Ok(Some(chat)) => (
            chat.last_seen_at.map(|at| at.timestamp_millis()),
            chat.unread_from,
        ),
        _ => return,
    };
    let Ok(handle) = doc_host.open(chat_id) else {
        return;
    };
    let Ok(entries) = handle.doc().read_entries() else {
        return;
    };
    let unread = count_replies(&entries, seen, unread_from.as_deref());
    workspace.set_chat_unread(chat_id, unread);
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeron_doc::{MessagePart, MessageRole, SessionMessageEntry};

    fn entry(
        id: &str,
        role: MessageRole,
        created_at: i64,
        continuation_of: Option<&str>,
        duration_ms: Option<i64>,
        parts: Vec<MessagePart>,
    ) -> SessionMessageEntry {
        SessionMessageEntry {
            answers: None,
            speaker_bot_id: None,
            reply_to: None,
            id: id.into(),
            role,
            parts,
            created_at,
            device_id: "dev".into(),
            status: None,
            continuation_of: continuation_of.map(str::to_owned),
            duration_ms,
        }
    }

    fn assistant(id: &str, created_at: i64) -> SessionMessageEntry {
        entry(
            id,
            MessageRole::Assistant,
            created_at,
            None,
            None,
            vec![MessagePart::Text {
                id: format!("{id}-text"),
                text: "reply".into(),
            }],
        )
    }

    fn bot_reply(id: &str, created_at: i64) -> SessionMessageEntry {
        entry(
            id,
            MessageRole::System,
            created_at,
            None,
            None,
            vec![MessagePart::BotReply {
                id: id.into(),
                bot_id: "ada".into(),
                bot_name: "Ada".into(),
                handle: "ada".into(),
                subbot_id: None,
                subbot_name: None,
                text: "mentioned reply".into(),
            }],
        )
    }

    fn user(id: &str, created_at: i64) -> SessionMessageEntry {
        entry(
            id,
            MessageRole::User,
            created_at,
            None,
            None,
            vec![MessagePart::Text {
                id: format!("{id}-text"),
                text: "question".into(),
            }],
        )
    }

    #[test]
    fn replies_after_seen_count_and_machinery_and_user_never_do() {
        let entries = [
            user("u1", 10),
            assistant("a1", 20),
            entry("sys1", MessageRole::System, 30, None, None, Vec::new()),
            bot_reply("b1", 40),
        ];
        assert_eq!(count_replies(&entries, Some(15), None), 2);
        assert_eq!(count_replies(&entries, Some(40), None), 0);
        assert_eq!(count_replies(&entries, None, None), 2);
    }

    #[test]
    fn replies_that_finished_after_seen_count_even_if_started_before() {
        // Started streaming at 10, the person looked at 15, it finished at 20.
        let entries = [entry(
            "a1",
            MessageRole::Assistant,
            10,
            None,
            Some(10),
            vec![MessagePart::Text {
                id: "t".into(),
                text: "done".into(),
            }],
        )];
        assert_eq!(count_replies(&entries, Some(15), None), 1);
        // Finished before they looked: read.
        assert_eq!(count_replies(&entries, Some(20), None), 0);
    }

    #[test]
    fn continuations_join_their_root_and_count_once_across_a_boundary() {
        let mut tail = assistant("a1-c", 60);
        tail.continuation_of = Some("a1".into());
        let entries = [assistant("a1", 20), tail];
        assert_eq!(count_replies(&entries, Some(10), None), 1);
        // Root before the person looked, continuation after: still one reply.
        assert_eq!(count_replies(&entries, Some(30), None), 1);
        // A manual boundary on the continuation itself counts that reply.
        assert_eq!(count_replies(&entries, Some(100), Some("a1-c")), 1);
        // An orphan continuation (root missing) still counts as one reply.
        let mut orphan = assistant("a2", 40);
        orphan.continuation_of = Some("missing".into());
        assert_eq!(count_replies(&[orphan], Some(10), None), 1);
    }

    #[test]
    fn a_manual_unread_boundary_counts_replies_from_that_entry_onward() {
        let entries = [
            user("u1", 10),
            assistant("a1", 20),
            bot_reply("b1", 30),
            user("u2", 40),
            assistant("a2", 50),
        ];
        assert_eq!(count_replies(&entries, Some(100), Some("b1")), 2);
        assert_eq!(count_replies(&entries, Some(100), Some("a1")), 3);
        // A boundary that is gone falls back to the seen marker.
        assert_eq!(count_replies(&entries, Some(30), Some("gone")), 1);
    }
}
