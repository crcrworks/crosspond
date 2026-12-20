//! The collaboration ledger (issue #159): the collaboration threads this
//! device hosts — who is in each one, whose turn it is, and whether the
//! breaker has paused it.
//!
//! A collaboration is a chat, so its transcript and turns are the doc host's
//! and the turn queue's. What is *not* in either is the membership: who was
//! invited, who joined, who declined, and how many bot turns have gone by
//! without the person. That is this file, beside `bot-turns.json`, because it
//! is the same kind of thing: device-local coordination state that must survive
//! a restart, written before anything acts on it.
//!
//! Nothing here decides anything. The calls in `rpc/collaborations.rs` and the
//! turn queue's hand-over are what move a row; this store only keeps it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use zeron_proto::collaboration::{
    Collaboration, CollaborationStatus, DEFAULT_TURN_BUDGET, Member, MemberStatus, OutcomeMode,
    TurnFailure, TurnFailureKind,
};
use zeron_proto::{ParticipantStatus, RoomParticipant};

/// Kept rows: a closed collaboration is history, not a reason to grow forever.
const KEEP_CLOSED: usize = 200;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    collaborations: Vec<Collaboration>,
    /// Chats already migrated to rooms (issue #917, Unit 3): the ledger row is
    /// kept as history, but the room's participants are the truth from then on
    /// and the migrator leaves it alone.
    migrated_chats: Vec<String>,
}

/// What to write: the chat is made by the caller (the RPC), the ledger only
/// records the thread it made.
#[derive(Debug, Clone)]
pub struct NewCollaboration {
    pub chat_id: String,
    pub host_bot_id: String,
    pub host_chat_id: String,
    pub title: String,
    pub brief: String,
    /// `(bot_id, name)`, guests only: the host is added as the first member by
    /// [`open`](CollaborationStore::open_thread).
    pub invited: Vec<(String, String)>,
    /// What the outcome is for, as the host declared it when it opened the
    /// thread (issue #303).
    pub outcome_mode: OutcomeMode,
}

/// The store ([`crate::doc_host::DocHost`] hands it out).
#[derive(Clone)]
pub struct CollaborationStore {
    inner: Arc<Store>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl CollaborationStore {
    /// Open the ledger under a store root (`{store root}/collaborations.json`).
    /// A file that cannot be read costs the rows, not the engine.
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("collaborations.json");
        let state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "collaboration rows couldn't be read; starting over");
                    None
                }
            })
            .unwrap_or_default();
        Self {
            inner: Arc::new(Store {
                path,
                state: Mutex::new(state),
            }),
        }
    }

    /// The id a thread made now is written under. Separate from the write so a
    /// chat can be created under it first.
    pub fn next_id(&self) -> String {
        format!("collaboration-{}", crate::new_id())
    }

    /// Write a thread down. Durable before it is acted on.
    pub fn open_thread(&self, id: &str, new: NewCollaboration) -> Collaboration {
        let now = Utc::now();
        let mut members = vec![Member {
            bot_id: new.host_bot_id.clone(),
            name: String::new(),
            status: MemberStatus::Member,
            invited_at: now,
            joined_at: Some(now),
        }];
        members.extend(new.invited.into_iter().map(|(bot_id, name)| Member {
            bot_id,
            name,
            status: MemberStatus::Invited,
            invited_at: now,
            joined_at: None,
        }));
        let row = Collaboration {
            id: id.to_string(),
            chat_id: new.chat_id,
            host_bot_id: new.host_bot_id,
            host_chat_id: new.host_chat_id,
            title: new.title,
            brief: new.brief,
            members,
            status: CollaborationStatus::Open,
            speaker_bot_id: None,
            bot_turns: 0,
            turn_budget: DEFAULT_TURN_BUDGET,
            paused: false,
            created_at: now,
            closed_at: None,
            closed_by: None,
            close_reason: String::new(),
            host_told: false,
            outcome_mode: new.outcome_mode,
            last_turn_failure: None,
        };
        self.update(|state| {
            state.collaborations.push(row.clone());
            row.clone()
        })
    }

    /// The host's name, when the caller knows it: the prompt prints names.
    pub fn name_host(&self, id: &str, name: &str) {
        self.update(|state| {
            if let Some(row) = state.collaborations.iter_mut().find(|row| row.id == id)
                && let Some(host) = row.members.first_mut()
            {
                host.name = name.to_string();
            }
        });
    }

    pub fn get(&self, id: &str) -> Option<Collaboration> {
        lock(&self.inner.state)
            .collaborations
            .iter()
            .find(|row| row.id == id)
            .cloned()
    }

    /// The thread speaking in `chat_id`, when that chat is a collaboration's.
    pub fn by_chat(&self, chat_id: &str) -> Option<Collaboration> {
        lock(&self.inner.state)
            .collaborations
            .iter()
            .find(|row| row.chat_id == chat_id)
            .cloned()
    }

    /// Whether `chat_id` was migrated to an ordinary room: its ledger row is
    /// history now and the room's participants and transcript rule.
    pub fn is_migrated_chat(&self, chat_id: &str) -> bool {
        lock(&self.inner.state)
            .migrated_chats
            .iter()
            .any(|id| id == chat_id)
    }

    fn mark_migrated_chat(&self, chat_id: &str) {
        self.update(|state| {
            if !state.migrated_chats.iter().any(|id| id == chat_id) {
                state.migrated_chats.push(chat_id.to_string());
            }
        });
    }

    /// One-way, idempotent migration of existing collaboration rows into rooms
    /// (issue #917, Unit 3): every collaboration chat keeps its id, title and
    /// transcript, gains `participants` from its members, is promoted to a
    /// top-level room (its host conversation kept as provenance), and a closed
    /// thread's chat is archived. Runs at boot; a second pass changes nothing.
    /// Returns how many ledger rows were migrated by this call.
    pub fn migrate_to_rooms(
        &self,
        workspace: &crate::workspace_host::WorkspaceHost,
    ) -> Result<usize, crate::EngineError> {
        let rows = self.all();
        let mut migrated = 0usize;
        for row in rows {
            if self.is_migrated_chat(&row.chat_id) {
                continue;
            }
            let Some(chat) = workspace.chat(&row.chat_id)? else {
                self.mark_migrated_chat(&row.chat_id);
                migrated += 1;
                continue;
            };
            if chat.participants.is_empty() {
                let participants = participants_from_collaboration(&row);
                if !participants.is_empty() {
                    workspace.set_chat_participants(&row.chat_id, &participants)?;
                }
            }
            if !row.is_open() && !chat.archived {
                workspace.set_chat_archived(&row.chat_id, true)?;
            }
            let provenance = if chat.created_by_chat_id.is_none()
                && !row.host_chat_id.trim().is_empty()
            {
                Some(row.host_chat_id.as_str())
            } else {
                None
            };
            if chat.parent_chat_id.is_some()
                || chat.child_kind.is_some()
                || provenance.is_some()
            {
                workspace.promote_chat_to_room(&row.chat_id, provenance)?;
            }
            if chat
                .summary
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .is_empty()
                && !row.brief.trim().is_empty()
            {
                workspace.set_chat_summary(&row.chat_id, Some(row.brief.trim()))?;
            }
            self.mark_migrated_chat(&row.chat_id);
            migrated += 1;
        }
        Ok(migrated)
    }

    /// Reflect a new invitation in a legacy (not yet migrated) ledger row, so
    /// the old collaboration path and the room participants agree.
    pub fn set_member_invited(
        &self,
        id: &str,
        bot_id: &str,
        name: &str,
    ) -> Option<Collaboration> {
        let now = Utc::now();
        self.change(id, |row| {
            if let Some(member) = row.members.iter_mut().find(|m| m.bot_id == bot_id) {
                member.name = name.to_string();
                member.status = MemberStatus::Invited;
                member.invited_at = now;
                member.joined_at = None;
            } else {
                row.members.push(Member {
                    bot_id: bot_id.to_string(),
                    name: name.to_string(),
                    status: MemberStatus::Invited,
                    invited_at: now,
                    joined_at: None,
                });
            }
        })
    }

    /// Reflect a leave/kick in a legacy (not yet migrated) ledger row: the
    /// member is no longer addressable and its turn is not delivered.
    pub fn set_member_declined(&self, id: &str, bot_id: &str) -> Option<Collaboration> {
        self.change(id, |row| {
            if let Some(member) = row.members.iter_mut().find(|m| m.bot_id == bot_id) {
                member.status = MemberStatus::Declined;
            }
        })
    }

    /// Every row, newest first (a bot's list and the app's).
    pub fn all(&self) -> Vec<Collaboration> {
        let mut rows = lock(&self.inner.state).collaborations.clone();
        rows.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        rows
    }

    /// The open threads one bot is a member of, newest first.
    pub fn of_bot(&self, bot_id: &str) -> Vec<Collaboration> {
        self.all()
            .into_iter()
            .filter(|row| row.is_open() && row.member(bot_id).is_some())
            .collect()
    }

    /// Resolve a collaboration by id, unique id prefix, its chat's id, or (as a
    /// last resort) its exact title among the open ones. An ambiguous key is
    /// refused rather than guessed, like every other lookup here.
    pub fn resolve(&self, key: &str) -> Result<Option<Collaboration>, String> {
        let key = key.trim();
        if key.is_empty() {
            return Ok(None);
        }
        let rows = lock(&self.inner.state).collaborations.clone();
        if let Some(row) = rows
            .iter()
            .find(|row| row.id == key || row.chat_id == key)
        {
            return Ok(Some(row.clone()));
        }
        let by_prefix: Vec<&Collaboration> = rows.iter().filter(|row| row.id.starts_with(key)).collect();
        match by_prefix.as_slice() {
            [one] => return Ok(Some((*one).clone())),
            [] => {}
            several => {
                return Err(format!(
                    "{key} fits {} collaborations: {} — name one by its full id",
                    several.len(),
                    several.iter().map(|row| row.id.as_str()).collect::<Vec<_>>().join(", ")
                ));
            }
        }
        let by_title: Vec<&Collaboration> = rows
            .iter()
            .filter(|row| row.is_open() && row.title == key)
            .collect();
        match by_title.as_slice() {
            [one] => Ok(Some((*one).clone())),
            [] => Ok(None),
            several => Err(format!(
                "{key} fits {} collaborations: {} — name one by its full id",
                several.len(),
                several.iter().map(|row| row.id.as_str()).collect::<Vec<_>>().join(", ")
            )),
        }
    }

    /// Whose turn the chat is about to run. Set before a turn is handed over
    /// (and when the person speaks), because the run's identity is read from
    /// it — identity follows the bot, not the chat (ADR 0036).
    pub fn set_speaker(&self, id: &str, bot_id: &str) -> Option<Collaboration> {
        self.change(id, |row| {
            row.speaker_bot_id = Some(bot_id.to_string());
            // The thread moves again: whatever ended the last turn is history.
            row.last_turn_failure = None;
        })
    }

    /// The speaker and where the thread stands, when it is still open.
    pub fn speaker(&self, chat_id: &str) -> Option<String> {
        self.by_chat(chat_id)
            .filter(Collaboration::is_open)
            .and_then(|row| row.speaker_bot_id)
    }

    /// An invited member took its turn: it is in the thread now. The first
    /// turn of a member is what joins it (an invitation is not standing).
    pub fn accept(&self, id: &str, bot_id: &str) -> Option<Collaboration> {
        self.change(id, |row| {
            if let Some(member) = row.members.iter_mut().find(|member| member.bot_id == bot_id)
                && member.status == MemberStatus::Invited
            {
                member.status = MemberStatus::Member;
                member.joined_at = Some(Utc::now());
            }
        })
    }

    /// A member said no. `None` when it was not invited, or already answered.
    pub fn decline(&self, id: &str, bot_id: &str) -> Option<Collaboration> {
        let mut declined = false;
        let row = self.change(id, |row| {
            if let Some(member) = row.members.iter_mut().find(|member| member.bot_id == bot_id)
                && member.status == MemberStatus::Invited
            {
                member.status = MemberStatus::Declined;
                declined = true;
            }
        });
        row.filter(|_| declined)
    }

    /// The thread is over: the host closed it (`by`, with its `reason`), or it
    /// ended without a bot choosing it — the person put its chat away, and
    /// `by` is `None` with the engine's own reason (issue #185).
    ///
    /// Idempotent: closing a closed thread changes nothing, so the first ending
    /// is the one that is kept and told.
    pub fn close(
        &self,
        id: &str,
        at: DateTime<Utc>,
        by: Option<&str>,
        reason: &str,
    ) -> Option<Collaboration> {
        self.change(id, |row| {
            if row.is_open() {
                row.status = CollaborationStatus::Closed;
                row.closed_at = Some(at);
                row.closed_by = by.map(str::to_string);
                row.close_reason = reason.trim().to_string();
            }
        })
    }

    /// The host's own conversation has been handed this thread's outcome:
    /// `true` for the call that told it (issue #185).
    pub fn mark_host_told(&self, id: &str) -> bool {
        let mut told = false;
        self.change(id, |row| {
            if !row.host_told {
                row.host_told = true;
                told = true;
            }
        });
        told
    }

    /// Closed threads whose host has not been handed the outcome yet: what a
    /// boot reconcile finds after a crash between the close and the report.
    pub fn closed_untold(&self) -> Vec<Collaboration> {
        lock(&self.inner.state)
            .collaborations
            .iter()
            .filter(|row| !row.is_open() && !row.host_told)
            .cloned()
            .collect()
    }

    /// Count a bot turn against the breaker. Returns the row as it stands now,
    /// so the caller can read used/budget from one place.
    pub fn record_bot_turn(&self, id: &str) -> Option<Collaboration> {
        self.change(id, |row| {
            row.bot_turns = row.bot_turns.saturating_add(1);
        })
    }

    /// The person said something in the thread: the breaker's count starts
    /// over and a paused thread listens again.
    pub fn person_spoke(&self, id: &str) -> Option<Collaboration> {
        self.change(id, |row| {
            row.bot_turns = 0;
            row.paused = false;
            row.last_turn_failure = None;
        })
    }

    /// The turn running in `chat_id` ended without a hand-off (issue #269):
    /// the person stopped it, or the engine settled it because nothing was
    /// running it any more. Recorded against the speaker whose turn it was,
    /// with the reason, so the thread says what became of it instead of
    /// reading as running forever. Idempotent per turn: the last ending wins.
    pub fn note_chat_turn_failure(
        &self,
        chat_id: &str,
        kind: TurnFailureKind,
        reason: &str,
    ) -> Option<Collaboration> {
        self.update(|state| {
            let row = state
                .collaborations
                .iter_mut()
                .find(|row| row.chat_id == chat_id && row.is_open())?;
            let bot_id = row
                .speaker_bot_id
                .clone()
                .unwrap_or_else(|| row.host_bot_id.clone());
            row.last_turn_failure = Some(TurnFailure {
                kind,
                bot_id,
                reason: reason.trim().to_string(),
                at: Utc::now(),
            });
            Some(row.clone())
        })
    }

    /// Pause the thread, once: `true` for the call that fired the breaker.
    pub fn pause(&self, id: &str) -> bool {
        let mut fired = false;
        self.change(id, |row| {
            if !row.paused {
                row.paused = true;
                fired = true;
            }
        });
        fired
    }

    /// Apply `change` to one row and keep what it left on disk before anyone
    /// acts on it.
    fn change(&self, id: &str, change: impl FnOnce(&mut Collaboration)) -> Option<Collaboration> {
        self.update(|state| {
            let row = state.collaborations.iter_mut().find(|row| row.id == id)?;
            change(row);
            Some(row.clone())
        })
    }

    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = lock(&self.inner.state);
        let out = change(&mut state);
        let closed = state
            .collaborations
            .iter()
            .filter(|row| !row.is_open())
            .count();
        if closed > KEEP_CLOSED {
            // Drop the oldest closed rows; open threads are never pruned.
            let mut seen = 0usize;
            state.collaborations.retain(|row| {
                if row.is_open() {
                    return true;
                }
                seen += 1;
                seen > closed - KEEP_CLOSED
            });
        }
        let written = serde_json::to_vec(&*state)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                let tmp = self.inner.path.with_extension("json.tmp");
                std::fs::write(&tmp, bytes)?;
                std::fs::rename(&tmp, &self.inner.path)
            });
        if let Err(error) = written {
            tracing::error!(%error, "collaboration rows weren't saved");
        }
        out
    }
}

/// The room participant rows a legacy collaboration row becomes (issue #917,
/// Unit 3): the host is a member, guests keep joined/invited, and a declined
/// invitation reads as a left participant, its reason kept.
pub fn participants_from_collaboration(row: &Collaboration) -> Vec<RoomParticipant> {
    row.members
        .iter()
        .map(|member| {
            let name = if member.name.trim().is_empty() {
                member.bot_id.clone()
            } else {
                member.name.clone()
            };
            let is_host = member.bot_id == row.host_bot_id;
            match member.status {
                MemberStatus::Member => RoomParticipant {
                    bot_id: member.bot_id.clone(),
                    name,
                    status: ParticipantStatus::Member,
                    invited_by: if is_host {
                        None
                    } else {
                        Some(row.host_bot_id.clone())
                    },
                    invited_at: member.invited_at,
                    joined_at: member.joined_at.or(Some(member.invited_at)),
                    left_at: None,
                    left_reason: None,
                },
                MemberStatus::Invited => RoomParticipant {
                    bot_id: member.bot_id.clone(),
                    name,
                    status: ParticipantStatus::Invited,
                    invited_by: if is_host {
                        None
                    } else {
                        Some(row.host_bot_id.clone())
                    },
                    invited_at: member.invited_at,
                    joined_at: None,
                    left_at: None,
                    left_reason: None,
                },
                MemberStatus::Declined => RoomParticipant {
                    bot_id: member.bot_id.clone(),
                    name,
                    status: ParticipantStatus::Left,
                    invited_by: if is_host {
                        None
                    } else {
                        Some(row.host_bot_id.clone())
                    },
                    invited_at: member.invited_at,
                    joined_at: member.joined_at,
                    left_at: Some(row.closed_at.unwrap_or(member.invited_at)),
                    left_reason: Some("declined the invitation".to_string()),
                },
            }
        })
        .collect()
}

/// The event a fired breaker carries to the host: one line naming the thread,
/// with what to do about it.
pub fn over_budget_body(row: &Collaboration) -> String {
    format!(
        "The collaboration thread \"{}\" paused after {} bot turns in a row without \
         the person. Tell them where it stands; it listens again when they write in it.",
        row.title, row.bot_turns
    )
}

/// The event a closed thread carries to its host (issue #185): how it ended,
/// why, where its record is, and its last words — the synthesis the host owes
/// the person, carried into the conversation the person is actually reading.
///
/// `closing` is the thread's last speech, speaker-named, oldest first; it is
/// read when the report is made, not when the thread closes, because the run
/// that closes a thread says how it ended *after* the tool call.
pub fn closed_body(row: &Collaboration, closing: &[(String, String)]) -> String {
    let name = |bot_id: &str| {
        row.member(bot_id)
            .map(|member| member.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| bot_id.to_string())
    };
    let mut text = format!("The collaboration thread \"{}\" is closed", row.title);
    if let Some(by) = row.closed_by.as_deref() {
        text.push_str(&format!(" by {}", name(by)));
    }
    text.push('.');
    let reason = row.close_reason.trim();
    if !reason.is_empty() {
        text.push_str(&format!(" Why: {reason}"));
    }
    text.push_str(&format!(
        "\n\nIts record is the chat \"{title}\" (`{chat}`), where the whole thread is. \
         The person does not watch that thread: report the outcome here, in this \
         conversation, as you promised them.",
        title = row.title,
        chat = row.chat_id,
    ));
    if !closing.is_empty() {
        text.push_str("\n\nIts last words:\n");
        for (speaker, words) in closing {
            text.push_str(&format!("\n{speaker}:\n{words}\n"));
        }
    }
    text
}

/// How much of a thread's last speech one report carries: enough for the
/// synthesis, not a second copy of the thread.
const CLOSING_EXCERPT_CHARS: usize = 2000;

/// The message a `passthrough` thread's outcome becomes in the host's own
/// conversation (issue #303): the closer's last words, quoting the thread they
/// were said in, said in the host's voice. No model turn runs after this, so
/// this text is the whole of what the person reads.
///
/// The attribution is the point: the person is not shown collab transcript
/// content as if it were a DM (issue #159) — they are shown the host's close,
/// naming the thread it came from and the member whose words those were.
pub fn passthrough_body(row: &Collaboration, closing: &[(String, String)]) -> String {
    let others: Vec<String> = row
        .members
        .iter()
        .filter(|member| member.bot_id != row.host_bot_id && member.status != MemberStatus::Declined)
        .map(|member| member.name.clone())
        .filter(|name| !name.is_empty())
        .collect();
    let with = if others.is_empty() {
        format!("\"{}\"", row.title)
    } else {
        others.join(" and ")
    };
    let mut text = format!("The collaboration with {with} closed.");
    for (speaker, words) in closing {
        let words = words.trim();
        if words.is_empty() {
            continue;
        }
        let quoted = words
            .lines()
            .map(|line| format!("> {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        text.push_str(&format!("\n\n{speaker}:\n{quoted}"));
    }
    let reason = row.close_reason.trim();
    if !reason.is_empty() {
        text.push_str(&format!("\n\nWhy: {reason}"));
    }
    text.push_str(&format!(
        "\n\nThe whole thread is the chat \"{title}\" (`{chat}`).",
        title = row.title,
        chat = row.chat_id,
    ));
    text
}

/// The message a `passthrough` thread's close posts into the host's own
/// conversation — `None` when the wake is what this ending needs instead
/// (issue #303).
///
/// Silence is not an end: a thread nobody bot closed, one whose last turn
/// stopped or failed, and one that never got any words are all failures the
/// host has to be woken to report, so they keep the `[collaboration closed: …]`
/// turn. A decline never gets here: it wakes the host as it always has.
pub fn passthrough_surface(
    row: &Collaboration,
    closing: &[(String, String)],
) -> Option<String> {
    if row.outcome_mode != OutcomeMode::Passthrough {
        return None;
    }
    if row.closed_by.is_none() || row.last_turn_failure.is_some() {
        return None;
    }
    let spoke = closing.iter().any(|(_, words)| !words.trim().is_empty());
    if !spoke {
        return None;
    }
    Some(passthrough_body(row, closing))
}

/// The tail of long closing words: the report carries the point the host made,
/// not the whole message.
pub fn closing_excerpt(text: &str) -> String {
    let text = text.trim();
    let count = text.chars().count();
    if count <= CLOSING_EXCERPT_CHARS {
        return text.to_string();
    }
    let skip = count - CLOSING_EXCERPT_CHARS;
    format!("…{}", text.chars().skip(skip).collect::<String>())
}

/// A bot turn in a collaboration hung on the breaker: it may not be delivered,
/// and the host is owed the reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Budget {
    /// Under the budget: the turn may be queued.
    Ok,
    /// At the budget: this turn is the one that pauses the thread and tells the
    /// host, and nothing is queued.
    Refused,
}

/// Read the breaker from the row: a paused thread refuses everything, one at
/// its budget refuses the next turn.
pub fn budget(row: &Collaboration) -> Budget {
    if row.paused || row.bot_turns >= row.turn_budget {
        Budget::Refused
    } else {
        Budget::Ok
    }
}

/// The thread's `chat_id`s, for a lookup that only has a chat.
pub fn chats(rows: &[Collaboration]) -> HashMap<String, String> {
    rows.iter()
        .map(|row| (row.chat_id.clone(), row.id.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, CollaborationStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = CollaborationStore::open(dir.path());
        (dir, store)
    }

    fn thread(store: &CollaborationStore) -> Collaboration {
        store.open_thread(
            &store.next_id(),
            NewCollaboration {
                chat_id: "collab-chat".into(),
                host_bot_id: "ada".into(),
                host_chat_id: "ada-chat".into(),
                title: "Fix the pond".into(),
                brief: "the fuzz target is red".into(),
                invited: vec![("bo".into(), "Bo".into())],
                outcome_mode: OutcomeMode::Input,
            },
        )
    }

    #[test]
    fn a_thread_is_written_down_with_its_host_and_guests() {
        let (dir, store) = store();
        let row = thread(&store);
        assert_eq!(row.members.len(), 2);
        assert_eq!(row.members[0].bot_id, "ada");
        assert_eq!(row.members[0].status, MemberStatus::Member);
        assert_eq!(row.members[1].status, MemberStatus::Invited);
        assert!(row.is_open());
        // And it survives the engine going away.
        drop(store);
        let reopened = CollaborationStore::open(dir.path());
        let kept = reopened.by_chat("collab-chat").expect("kept");
        assert_eq!(kept.id, row.id);
        assert_eq!(kept.title, "Fix the pond");
        assert_eq!(kept.turn_budget, DEFAULT_TURN_BUDGET);
    }

    #[test]
    fn a_guest_joins_by_taking_its_first_turn_and_can_decline_instead() {
        let (_dir, store) = store();
        let row = thread(&store);
        assert_eq!(
            store.accept(&row.id, "bo").unwrap().members[1].status,
            MemberStatus::Member
        );
        assert!(store.accept(&row.id, "bo").unwrap().members[1].joined_at.is_some());
        // A second thread, to decline in.
        let other = store.open_thread(
            &store.next_id(),
            NewCollaboration {
                chat_id: "other".into(),
                host_bot_id: "ada".into(),
                host_chat_id: "ada-chat".into(),
                title: "Audit".into(),
                brief: String::new(),
                invited: vec![("cy".into(), "Cy".into())],
                outcome_mode: OutcomeMode::Input,
            },
        );
        assert_eq!(
            store.decline(&other.id, "cy").unwrap().member("cy").unwrap().status,
            MemberStatus::Declined
        );
        // Only an invited member can decline, and only once.
        assert!(store.decline(&other.id, "cy").is_none());
        assert!(store.decline(&other.id, "ada").is_none());
    }

    #[test]
    fn the_breaker_counts_bot_turns_and_the_person_resets_it() {
        let (_dir, store) = store();
        let row = thread(&store);
        for _ in 0..2 {
            store.record_bot_turn(&row.id);
        }
        let counted = store.get(&row.id).unwrap();
        assert_eq!(counted.bot_turns, 2);
        assert_eq!(budget(&counted), Budget::Ok);
        // The person writes: the count starts over.
        assert_eq!(store.person_spoke(&row.id).unwrap().bot_turns, 0);
        // At the budget the next turn is refused, and the pause fires once.
        let mut full = store.get(&row.id).unwrap();
        full.bot_turns = full.turn_budget;
        store.change(&row.id, |row| row.bot_turns = full.turn_budget);
        assert_eq!(budget(&store.get(&row.id).unwrap()), Budget::Refused);
        assert!(store.pause(&row.id), "pauses once");
        assert!(!store.pause(&row.id), "a second turn does not pause again");
        assert!(store.get(&row.id).unwrap().paused);
        // A person's message lets it listen again.
        let resumed = store.person_spoke(&row.id).unwrap();
        assert!(!resumed.paused);
        assert_eq!(budget(&resumed), Budget::Ok);
    }

    #[test]
    fn closing_is_idempotent_and_survives_a_restart() {
        let (dir, store) = store();
        let row = thread(&store);
        let closed = store
            .close(&row.id, Utc::now(), Some("ada"), "the fuzzer is green")
            .unwrap();
        assert!(!closed.is_open());
        assert!(closed.closed_at.is_some());
        assert_eq!(closed.closed_by.as_deref(), Some("ada"));
        assert_eq!(closed.close_reason, "the fuzzer is green");
        // The first ending is the one kept: a later one changes nothing.
        let again = store
            .close(&row.id, Utc::now(), None, "someone else's story")
            .unwrap();
        assert_eq!(again.closed_at, closed.closed_at);
        assert_eq!(again.close_reason, "the fuzzer is green");
        drop(store);
        assert!(!CollaborationStore::open(dir.path()).get(&row.id).unwrap().is_open());
    }

    #[test]
    fn a_closed_thread_is_told_to_its_host_once() {
        let (_dir, store) = store();
        let row = thread(&store);
        store.close(&row.id, Utc::now(), Some("ada"), "settled");
        assert_eq!(store.closed_untold().len(), 1);
        assert!(store.mark_host_told(&row.id));
        assert!(!store.mark_host_told(&row.id), "one closing, one report");
        assert!(store.closed_untold().is_empty());
        // An open thread is nobody's to report on.
        let open = thread(&store);
        assert!(store.closed_untold().iter().all(|row| row.id != open.id));
    }

    #[test]
    fn the_outcome_names_the_closer_the_reason_and_the_last_words() {
        let (_dir, store) = store();
        let row = thread(&store);
        // (The RPC names the host when it opens the thread; the store only
        // keeps what it is told, so a bare row falls back to the bot's id.)
        store.name_host(&row.id, "Ada");
        let closed = store
            .close(&row.id, Utc::now(), Some("ada"), "the parser is fixed")
            .unwrap();
        let body = closed_body(
            &closed,
            &[("Ada".into(), "Bo fixed the empty operator stack.".into())],
        );
        assert!(body.contains("\"Fix the pond\" is closed"), "{body}");
        assert!(body.contains("by Ada"), "{body}");
        assert!(body.contains("Why: the parser is fixed"), "{body}");
        assert!(body.contains("collab-chat"), "where the thread is: {body}");
        assert!(
            body.contains("Bo fixed the empty operator stack."),
            "the synthesis travels with it: {body}"
        );
        // An ending no bot chose says so without inventing a closer.
        let other = thread(&store);
        let archived = store
            .close(&other.id, Utc::now(), None, "the person archived the thread")
            .unwrap();
        let body = closed_body(&archived, &[]);
        assert!(!body.contains(" is closed by "), "{body}");
        assert!(body.contains("the person archived the thread"), "{body}");
    }

    /// Issue #303: a `passthrough` thread's outcome is what its closer last
    /// said, posted in the host's voice with the thread named — and an ending
    /// with no outcome keeps the wake instead of a silent post.
    #[test]
    fn a_passthrough_threads_outcome_is_its_closers_words_or_a_wake() {
        let (_dir, store) = store();
        store.name_host(&thread(&store).id, "Ada");
        let passthrough = |chat: &str| {
            store.open_thread(
                &store.next_id(),
                NewCollaboration {
                    chat_id: chat.into(),
                    host_bot_id: "ada".into(),
                    host_chat_id: "ada-chat".into(),
                    title: "Can settings register a project?".into(),
                    brief: String::new(),
                    invited: vec![("bo".into(), "Bo".into())],
                    outcome_mode: OutcomeMode::Passthrough,
                },
            )
        };
        let closing = vec![("Bo".into(), "project registration is person-only".into())];

        // `input` (the default) is never posted: the host is woken to tell it.
        let input = thread(&store);
        let closed_input = store.close(&input.id, Utc::now(), Some("ada"), "settled").unwrap();
        assert_eq!(closed_input.outcome_mode, OutcomeMode::Input);
        assert!(passthrough_surface(&closed_input, &closing).is_none());

        let row = passthrough("pt-chat");
        let closed = store
            .close(&row.id, Utc::now(), Some("ada"), "answered by design")
            .unwrap();
        let posted = passthrough_surface(&closed, &closing).expect("a passthrough outcome is posted");
        assert!(
            posted.starts_with("The collaboration with Bo closed."),
            "the quote names who it was with: {posted}"
        );
        assert!(posted.contains("Bo:\n> project registration is person-only"), "{posted}");
        assert!(posted.contains("Why: answered by design"), "{posted}");
        assert!(posted.contains("`pt-chat`"), "the record is linked: {posted}");

        // A thread nobody bot closed is an ending to report, not an outcome to
        // quote; so is one whose last turn stopped, and one that never spoke.
        let archived = passthrough("pt-archived");
        let archived = store
            .close(&archived.id, Utc::now(), None, "the person archived the thread")
            .unwrap();
        assert!(passthrough_surface(&archived, &closing).is_none());
        let mut failed = closed.clone();
        failed.last_turn_failure = Some(TurnFailure {
            kind: TurnFailureKind::Stopped,
            bot_id: "bo".into(),
            reason: "the person stopped it".into(),
            at: Utc::now(),
        });
        assert!(passthrough_surface(&failed, &closing).is_none());
        assert!(passthrough_surface(&closed, &[]).is_none());
        assert!(passthrough_surface(&closed, &[("Bo".into(), "  ".into())]).is_none());
    }

    #[test]
    fn a_key_resolves_by_id_prefix_chat_or_title_and_an_ambiguous_one_is_refused() {
        let (_dir, store) = store();
        let row = thread(&store);
        assert_eq!(store.resolve(&row.id).unwrap().unwrap().id, row.id);
        assert_eq!(store.resolve("collab-chat").unwrap().unwrap().id, row.id);
        assert_eq!(store.resolve("Fix the pond").unwrap().unwrap().id, row.id);
        assert!(store.resolve("nope").unwrap().is_none());
        // Two open threads with one title: refused, not guessed.
        store.open_thread(
            &store.next_id(),
            NewCollaboration {
                chat_id: "second".into(),
                host_bot_id: "ada".into(),
                host_chat_id: "ada-chat".into(),
                title: "Fix the pond".into(),
                brief: String::new(),
                invited: vec![],
                outcome_mode: OutcomeMode::Input,
            },
        );
        let error = store.resolve("Fix the pond").unwrap_err();
        assert!(error.contains("fits 2 collaborations"), "{error}");
    }

    #[test]
    fn an_unreadable_ledger_costs_the_rows_not_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("collaborations.json"), b"{ not json").unwrap();
        let store = CollaborationStore::open(dir.path());
        assert!(store.all().is_empty());
        assert!(store.by_chat("x").is_none());
        assert!(store.get("x").is_none());
        // And it is usable straight away.
        let row = thread(&store);
        assert_eq!(store.get(&row.id).unwrap().id, row.id);
    }

    #[test]
    fn a_turn_that_ends_without_a_hand_off_is_written_down_against_its_speaker() {
        let (dir, store) = store();
        let row = thread(&store);
        store.set_speaker(&row.id, "bo");
        let stopped = store
            .note_chat_turn_failure("collab-chat", TurnFailureKind::Stopped, " the person stopped it ")
            .expect("recorded");
        let failure = stopped.last_turn_failure.expect("a failure is kept");
        assert_eq!(failure.kind, TurnFailureKind::Stopped);
        assert_eq!(failure.bot_id, "bo");
        assert_eq!(failure.reason, "the person stopped it");
        // It outlives the engine: a row that says why is the whole point.
        drop(store);
        let reopened = CollaborationStore::open(dir.path());
        assert_eq!(
            reopened.by_chat("collab-chat").unwrap().last_turn_failure,
            Some(TurnFailure {
                kind: TurnFailureKind::Stopped,
                bot_id: "bo".into(),
                reason: "the person stopped it".into(),
                at: failure.at,
            })
        );
        // The thread moving again clears it: a new speaker, or the person.
        assert!(reopened.set_speaker(&row.id, "ada").unwrap().last_turn_failure.is_none());
        reopened
            .note_chat_turn_failure("collab-chat", TurnFailureKind::Failed, "silent")
            .expect("recorded");
        assert!(
            reopened
                .person_spoke(&row.id)
                .unwrap()
                .last_turn_failure
                .is_none()
        );
        // A chat that is no thread records nothing.
        assert!(
            reopened
                .note_chat_turn_failure("ada-chat", TurnFailureKind::Stopped, "nope")
                .is_none()
        );
    }
}
