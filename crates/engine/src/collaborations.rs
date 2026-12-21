//! Legacy collaboration rows (issue #159), read once at boot and migrated
//! into ordinary rooms (issue #917, docs/design/chat-centric-rooms.md §5.3 and
//! §5.4 Unit 9).
//!
//! The ledger this module reads (`collaborations.json`) is device-local
//! history from before rooms existed. It is never written again: the chat's
//! own `participants`, transcript and archive state are the truth. Existing
//! transcripts, chat ids and titles are kept; the ledger file is left on disk
//! untouched as read-only backup for rollback.

use std::path::{Path, PathBuf};

use zeron_proto::collaboration::{Collaboration, MemberStatus};
use zeron_proto::{ParticipantStatus, RoomParticipant};

use crate::workspace_host::WorkspaceHost;
use crate::EngineError;

/// The legacy ledger file name, under a profile's store root.
const LEGACY_FILE: &str = "collaborations.json";

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LegacyFile {
    collaborations: Vec<Collaboration>,
}

/// The collaboration rows a pre-rooms profile left on disk, read-only.
#[derive(Debug, Clone, Default)]
pub struct LegacyCollaborations {
    path: PathBuf,
    rows: Vec<Collaboration>,
}

impl LegacyCollaborations {
    /// Read `{store_root}/collaborations.json`. A file that cannot be read
    /// costs the legacy rows, not the engine: those chats still migrate by
    /// their own shape in [`crate::rooms_migration`].
    pub fn load(store_root: &Path) -> Self {
        let path = store_root.join(LEGACY_FILE);
        let rows = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice::<LegacyFile>(&bytes) {
                Ok(file) => Some(file.collaborations),
                Err(error) => {
                    tracing::error!(%error, "legacy collaboration rows couldn't be read; starting over");
                    None
                }
            })
            .unwrap_or_default();
        Self { path, rows }
    }

    /// Every legacy row, newest first.
    pub fn all(&self) -> Vec<Collaboration> {
        let mut rows = self.rows.clone();
        rows.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        rows
    }

    /// The legacy row that spoke in `chat_id`, if one was ever written there.
    pub fn by_chat(&self, chat_id: &str) -> Option<Collaboration> {
        self.rows.iter().find(|row| row.chat_id == chat_id).cloned()
    }

    /// The file read for these rows (read-only history).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// One-way, idempotent migration of legacy collaboration rows into rooms
    /// (issue #917, Units 3 and 9): every collaboration chat keeps its id,
    /// title and transcript, gains `participants` from its members, is
    /// promoted to a top-level room (its host conversation kept as
    /// provenance), and a closed thread's chat is archived. Runs at boot; a
    /// second pass changes nothing and returns 0.
    pub fn migrate_to_rooms(
        &self,
        workspace: &WorkspaceHost,
    ) -> Result<usize, EngineError> {
        let mut migrated = 0usize;
        for row in &self.rows {
            let Some(chat) = workspace.chat(&row.chat_id)? else {
                continue;
            };
            let mut changed = false;
            if chat.participants.is_empty() {
                let participants = participants_from_collaboration(row);
                if !participants.is_empty() {
                    workspace.set_chat_participants(&row.chat_id, &participants)?;
                    changed = true;
                }
            }
            if !row.is_open() && !chat.archived {
                workspace.set_chat_archived(&row.chat_id, true)?;
                changed = true;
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
                changed = true;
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
                changed = true;
            }
            if changed {
                migrated += 1;
            }
        }
        Ok(migrated)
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use zeron_proto::collaboration::{CollaborationStatus, Member, OutcomeMode, DEFAULT_TURN_BUDGET};

    fn legacy_row() -> Collaboration {
        let at = Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap();
        Collaboration {
            id: "collaboration-1".into(),
            chat_id: "collab-chat".into(),
            host_bot_id: "ada".into(),
            host_chat_id: "ada-chat".into(),
            title: "Fix the pond".into(),
            brief: "the fuzz target is red".into(),
            members: vec![
                Member {
                    bot_id: "ada".into(),
                    name: "Ada".into(),
                    status: MemberStatus::Member,
                    invited_at: at,
                    joined_at: Some(at),
                },
                Member {
                    bot_id: "bo".into(),
                    name: "Bo".into(),
                    status: MemberStatus::Declined,
                    invited_at: at,
                    joined_at: None,
                },
            ],
            status: CollaborationStatus::Closed,
            speaker_bot_id: None,
            bot_turns: 3,
            turn_budget: DEFAULT_TURN_BUDGET,
            paused: false,
            created_at: at,
            closed_at: Some(at),
            closed_by: Some("ada".into()),
            close_reason: "settled".into(),
            host_told: true,
            outcome_mode: OutcomeMode::Input,
            last_turn_failure: None,
        }
    }

    #[test]
    fn an_unreadable_legacy_file_costs_the_rows_not_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(LEGACY_FILE), b"{ not json").unwrap();
        let store = LegacyCollaborations::load(dir.path());
        assert!(store.all().is_empty());
        assert!(store.by_chat("x").is_none());
    }

    #[test]
    fn legacy_rows_are_read_and_declined_members_become_left_participants() {
        let dir = tempfile::tempdir().unwrap();
        let row = legacy_row();
        let file = serde_json::json!({ "collaborations": [row] });
        std::fs::write(dir.path().join(LEGACY_FILE), serde_json::to_vec(&file).unwrap()).unwrap();
        let store = LegacyCollaborations::load(dir.path());
        let read = store.by_chat("collab-chat").expect("read");
        assert_eq!(read.title, "Fix the pond");
        assert!(!read.is_open());
        let participants = participants_from_collaboration(&read);
        assert_eq!(participants[0].status, ParticipantStatus::Member);
        assert_eq!(participants[1].status, ParticipantStatus::Left);
        assert_eq!(
            participants[1].left_reason.as_deref(),
            Some("declined the invitation")
        );
        // Reading is all this store does: the file is untouched.
        assert_eq!(store.path(), dir.path().join(LEGACY_FILE));
    }
}
