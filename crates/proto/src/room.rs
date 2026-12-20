//! Rooms and their bot participants (issue #917, docs/design/chat-centric-rooms.md).
//!
//! A room is an ordinary top-level [`Chat`]. The person is implicitly in every
//! room; bots take part through an explicit [`RoomParticipant`] row on the
//! chat. The legacy `Chat::bot_id` still reads as the room's one member for
//! chats written before participants existed, so old rows keep working without
//! a rewrite.

use chrono::{DateTime, Utc};
use serde::de::Deserializer;
use serde::{Deserialize, Serialize};

/// Where a bot stands in a room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ParticipantStatus {
    /// Invited into the room, not yet speaking or joined.
    Invited,
    /// An active participant.
    Member,
    /// Left on its own.
    Left,
    /// Removed by the person.
    Kicked,
}

impl Default for ParticipantStatus {
    fn default() -> Self {
        Self::Member
    }
}

impl ParticipantStatus {
    pub const ALL: [Self; 4] = [Self::Invited, Self::Member, Self::Left, Self::Kicked];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invited => "invited",
            Self::Member => "member",
            Self::Left => "left",
            Self::Kicked => "kicked",
        }
    }

    /// The status a stored word names; `None` for a word this build doesn't
    /// know. Decoding an unknown status falls back to [`Self::Left`], never
    /// failing the whole chat row.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "invited" => Some(Self::Invited),
            "member" => Some(Self::Member),
            "left" => Some(Self::Left),
            "kicked" => Some(Self::Kicked),
            _ => None,
        }
    }

    /// Whether this participant may speak in the room and be woken by a
    /// mention.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Invited | Self::Member)
    }
}

impl<'de> Deserialize<'de> for ParticipantStatus {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        let status = value.as_str().and_then(Self::parse).unwrap_or(Self::Left);
        Ok(status)
    }
}

/// One bot participant of a room. The person is implicit and never listed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomParticipant {
    pub bot_id: String,
    /// Display name at invitation time, so old rows still say who was invited
    /// after a rename.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: ParticipantStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invited_by: Option<String>,
    #[serde(default = "Utc::now")]
    pub invited_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_reason: Option<String>,
}

impl RoomParticipant {
    /// A newly invited participant (`invited_by` is `"person"` or a bot id).
    pub fn invited(
        bot_id: impl Into<String>,
        name: impl Into<String>,
        invited_by: Option<String>,
        at: DateTime<Utc>,
    ) -> Self {
        Self {
            bot_id: bot_id.into(),
            name: name.into(),
            status: ParticipantStatus::Invited,
            invited_by,
            invited_at: at,
            joined_at: None,
            left_at: None,
            left_reason: None,
        }
    }

    /// A legacy `Chat::bot_id` read as a participant: the old bot chat's owner
    /// was already a member when the chat was made.
    pub fn legacy_member(bot_id: impl Into<String>, joined_at: DateTime<Utc>) -> Self {
        let bot_id = bot_id.into();
        Self {
            name: bot_id.clone(),
            bot_id,
            status: ParticipantStatus::Member,
            invited_by: None,
            invited_at: joined_at,
            joined_at: Some(joined_at),
            left_at: None,
            left_reason: None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.status.is_active()
    }

    pub fn is_member(&self) -> bool {
        self.status == ParticipantStatus::Member
    }

    /// First speech or an explicit join: an invited participant becomes a
    /// member. Already a member is left alone.
    pub fn join(&mut self, at: DateTime<Utc>) -> bool {
        if self.status == ParticipantStatus::Invited {
            self.status = ParticipantStatus::Member;
            self.joined_at = Some(at);
            true
        } else {
            false
        }
    }

    /// The bot left on its own.
    pub fn leave(&mut self, at: DateTime<Utc>, reason: Option<&str>) {
        self.status = ParticipantStatus::Left;
        self.left_at = Some(at);
        self.left_reason = reason
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(str::to_owned);
    }

    /// The person removed the bot from the room.
    pub fn kick(&mut self, at: DateTime<Utc>, reason: Option<&str>) {
        self.status = ParticipantStatus::Kicked;
        self.left_at = Some(at);
        self.left_reason = reason
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(str::to_owned);
    }

    /// Invite again after leaving or being kicked: a fresh invitation clears
    /// the previous ending and joined time.
    pub fn reinvite(
        &mut self,
        name: impl Into<String>,
        invited_by: Option<String>,
        at: DateTime<Utc>,
    ) {
        self.name = name.into();
        self.status = ParticipantStatus::Invited;
        self.invited_by = invited_by;
        self.invited_at = at;
        self.joined_at = None;
        self.left_at = None;
        self.left_reason = None;
    }
}

impl crate::Chat {
    /// The explicit participant row for `bot_id`, if the room has one.
    pub fn participant(&self, bot_id: &str) -> Option<&RoomParticipant> {
        self.participants.iter().find(|p| p.bot_id == bot_id)
    }

    /// Every participant as this room reads them, including a legacy
    /// `bot_id` when the room has no explicit participants yet. Legacy rows
    /// therefore read as their bot being a member without migrating them.
    pub fn effective_participants(&self) -> Vec<RoomParticipant> {
        if !self.participants.is_empty() {
            return self.participants.clone();
        }
        self.bot_id
            .as_deref()
            .map(|bot_id| vec![RoomParticipant::legacy_member(bot_id, self.created_at)])
            .unwrap_or_default()
    }

    /// The effective participant row for `bot_id` (explicit or legacy).
    pub fn effective_participant(&self, bot_id: &str) -> Option<RoomParticipant> {
        self.effective_participants()
            .into_iter()
            .find(|p| p.bot_id == bot_id)
    }

    /// Whether `bot_id` is an active participant (invited or member) of this
    /// room, reading a legacy `bot_id` as a member.
    pub fn is_active_participant(&self, bot_id: &str) -> bool {
        self.effective_participant(bot_id)
            .is_some_and(|p| p.is_active())
    }

    /// The ids of every active participant, legacy row included.
    pub fn room_bot_ids(&self) -> Vec<String> {
        self.effective_participants()
            .into_iter()
            .filter(|p| p.is_active())
            .map(|p| p.bot_id)
            .collect()
    }

    /// Whether this chat carries explicit room participants (the Unit 1+
    /// room model), rather than being a legacy single-bot chat or a plain
    /// chat with no participant rows.
    pub fn is_explicit_room(&self) -> bool {
        !self.participants.is_empty()
    }

    /// Whether a run in this chat is a room conversation turn (issue #917,
    /// Unit 5): an explicit, non-archived room, not a collaboration, whose run
    /// speaks as an active participant. Both the light prompt and the light
    /// MCP tool surface gate on this one predicate so they never disagree.
    pub fn is_room_conversation(
        &self,
        in_collaboration: bool,
        speaker_bot_id: Option<&str>,
    ) -> bool {
        !in_collaboration
            && !self.archived
            && self.is_explicit_room()
            && speaker_bot_id.is_some_and(|bot_id| self.is_active_participant(bot_id))
    }

    /// Add a participant or replace the row for the same bot.
    pub fn upsert_participant(&mut self, participant: RoomParticipant) {
        if let Some(existing) = self
            .participants
            .iter_mut()
            .find(|p| p.bot_id == participant.bot_id)
        {
            *existing = participant;
        } else {
            self.participants.push(participant);
        }
    }
}

/// The body a mentioned room participant is handed: the message as sent,
/// quoted so it cannot pass for machinery, and the sender who named it.
pub fn mention_turn_body(text: &str, room_title: Option<&str>, from: &str) -> String {
    let where_ = match room_title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(title) => format!("the room \"{title}\""),
        None => "this room".to_string(),
    };
    format!(
        "{from} mentioned you in {where_}. Answer here in the room — what you write is \
         the room's own transcript.\n\n<message>\n{}\n</message>",
        crate::bot_turn::quote_labels(
            &crate::delegation::quoted_result(text.trim_end())
                .replace("</message>", "<\\/message>")
        ),
    )
}

/// The body an invited bot is handed once (issue #917, Unit 3): the room's
/// title and purpose, who else is there, the recent context it missed, and how
/// to join or decline. No answer is owing — an invitation is notification, not
/// a reply expectation.
pub fn invitation_body(
    chat: &crate::Chat,
    bot_id: &str,
    from: &str,
    participants: &[RoomParticipant],
    recent: &[(String, String)],
) -> String {
    let title = chat
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("this room");
    let purpose = chat
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|purpose| !purpose.is_empty());
    let mut text = format!("{from} invited you to the room \"{title}\".");
    if let Some(purpose) = purpose {
        text.push_str(&format!("\n\nPurpose: {purpose}"));
    }
    let mut lines = Vec::new();
    for participant in participants.iter().filter(|p| p.is_active()) {
        let name = participant_name(participant);
        let you = if participant.bot_id == bot_id {
            " (you)"
        } else {
            ""
        };
        let status = match participant.status {
            ParticipantStatus::Invited => " — invited",
            _ => "",
        };
        lines.push(format!("- {name} (`{}`){you}{status}", participant.bot_id));
    }
    if lines.is_empty() {
        lines.push("- only you and the person".to_string());
    }
    text.push_str("\n\nParticipants:\n");
    text.push_str(&lines.join("\n"));
    if !recent.is_empty() {
        text.push_str("\n\nRecent context (oldest first):\n");
        for (speaker, words) in recent {
            let words = truncate_chars(words.trim(), 500);
            if words.is_empty() {
                continue;
            }
            text.push_str(&format!("- {speaker}: {words}\n"));
        }
    }
    text.push_str(
        "\n\nYou are invited, not required to answer. To join, speak in this room (or call \
         `join_room`); to decline, call `leave_room` (or `decline_invite`). What you say \
         here is your own utterance in the room's single transcript and is not copied into \
         another chat. The invitation is not repeated and nothing is owed if you stay quiet.",
    );
    text
}

/// The display name a participant row carries, falling back to its bot id.
pub fn participant_name(participant: &RoomParticipant) -> &str {
    let name = participant.name.trim();
    if name.is_empty() {
        &participant.bot_id
    } else {
        name
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max).collect();
    cut.push('…');
    cut
}

/// The etiquette a room adds to a participant bot's prompt: where it is, who
/// else is there, and that what it says is its own utterance in the room's
/// single transcript.
pub fn prompt(chat: &crate::Chat, bot_id: &str) -> String {
    let mut others: Vec<String> = chat
        .effective_participants()
        .into_iter()
        .filter(|p| p.bot_id != bot_id && p.is_active())
        .map(|p| {
            let name = if p.name.trim().is_empty() {
                &p.bot_id
            } else {
                &p.name
            };
            format!("- {name} (`{}`)", p.bot_id)
        })
        .collect();
    others.sort();
    let others = if others.is_empty() {
        "- nobody else yet".to_string()
    } else {
        others.join("\n")
    };
    let title = chat
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("this room");
    format!(
        "## Room\n\n\
         You are taking part in the room \"{title}\", a shared conversation with the \
         person and the other bots here. What you say is your own utterance in this \
         room's single transcript and is not copied into another chat.\n\n\
         Other participants:\n{others}\n\n\
         - Say something briefly with `room_say`; a message naming a participant with \
           `@handle` wakes that bot here. If you have nothing to add, call `stay_silent` \
           and end your turn.\n\
         - `read_room` returns only the room summary and the messages since your last look.\n\
         - `invite_participant`, `leave_room` and `wake_participant` manage participation here.\n\
         - Start work in a thread with `start_work`; its result wakes you here as a \
           short work card, without copying the thread's words into the room.\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn chat_with(json_patch: serde_json::Value) -> crate::Chat {
        let mut row = serde_json::json!({
            "id": "room-1",
            "deviceId": "mac",
            "title": "Room",
            "archived": false,
            "createdAt": "2026-12-20T10:00:00Z"
        });
        if let (Some(base), Some(patch)) = (row.as_object_mut(), json_patch.as_object()) {
            for (key, value) in patch {
                base.insert(key.clone(), value.clone());
            }
        }
        serde_json::from_value(row).unwrap()
    }

    #[test]
    fn a_room_participant_round_trips_and_an_unknown_status_reads_as_left() {
        let at = Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap();
        let participant = RoomParticipant::invited("bo", "Bo", Some("ada".into()), at);
        let json = serde_json::to_value(&participant).unwrap();
        assert_eq!(json["botId"], "bo");
        assert_eq!(json["status"], "invited");
        assert_eq!(
            serde_json::from_value::<RoomParticipant>(json.clone()).unwrap(),
            participant
        );
        let mut unknown = json;
        unknown["status"] = serde_json::json!("something-from-the-future");
        let read: RoomParticipant = serde_json::from_value(unknown).unwrap();
        assert_eq!(read.status, ParticipantStatus::Left);
        assert!(!read.is_active());
    }

    #[test]
    fn room_conversation_predicate_gates_prompt_and_tool_surface_together() {
        let room = chat_with(serde_json::json!({
            "participants": [
                { "botId": "ada", "name": "Ada", "status": "member",
                  "invitedAt": "2026-12-20T10:00:00Z" },
                { "botId": "bo", "name": "Bo", "status": "invited",
                  "invitedAt": "2026-12-20T10:00:00Z" }
            ]
        }));
        assert!(room.is_explicit_room());
        assert!(room.is_room_conversation(false, Some("ada")));
        assert!(room.is_room_conversation(false, Some("bo")));
        assert!(
            !room.is_room_conversation(false, None),
            "a plain-slot run with no active speaker is not the light room turn"
        );
        assert!(!room.is_room_conversation(false, Some("stranger")));
        assert!(
            !room.is_room_conversation(true, Some("ada")),
            "a collaboration keeps its own profile"
        );
        let plain = chat_with(serde_json::json!({}));
        assert!(!plain.is_room_conversation(false, Some("ada")));
    }

    #[test]
    fn participants_are_serialized_on_the_chat_row_only_when_present() {
        let plain = chat_with(serde_json::json!({}));
        assert!(plain.participants.is_empty());
        assert!(
            serde_json::to_value(&plain)
                .unwrap()
                .get("participants")
                .is_none()
        );

        let with = chat_with(serde_json::json!({
            "participants": [{
                "botId": "ada", "name": "Ada", "status": "member",
                "invitedAt": "2026-12-20T10:00:00Z", "joinedAt": "2026-12-20T10:01:00Z"
            }]
        }));
        assert_eq!(with.participants.len(), 1);
        assert_eq!(with.participants[0].bot_id, "ada");
        assert!(with.is_active_participant("ada"));
        assert_eq!(with.room_bot_ids(), vec!["ada".to_string()]);
    }

    #[test]
    fn a_legacy_bot_id_reads_as_a_member_without_rewriting_the_row() {
        let legacy = chat_with(serde_json::json!({ "botId": "ada" }));
        assert!(legacy.participants.is_empty());
        assert!(legacy.is_active_participant("ada"));
        let effective = legacy.effective_participants();
        assert_eq!(effective.len(), 1);
        assert_eq!(effective[0].bot_id, "ada");
        assert_eq!(effective[0].status, ParticipantStatus::Member);
        assert_eq!(effective[0].joined_at, Some(legacy.created_at));
        assert!(!legacy.is_active_participant("bo"));

        // Once explicit participants exist, they are the room's truth.
        let explicit = chat_with(serde_json::json!({
            "botId": "ada",
            "participants": [{
                "botId": "bo", "name": "Bo", "status": "member",
                "invitedAt": "2026-12-20T10:00:00Z"
            }]
        }));
        assert!(!explicit.is_active_participant("ada"));
        assert!(explicit.is_active_participant("bo"));
    }

    #[test]
    fn an_invitation_body_names_the_room_its_purpose_participants_and_context() {
        let chat = chat_with(serde_json::json!({
            "title": "Pond Room",
            "summary": "fix the parser"
        }));
        let at = Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap();
        let participants = vec![
            {
                let mut p = RoomParticipant::legacy_member("ada", at);
                p.name = "Ada".into();
                p
            },
            RoomParticipant::invited("bo", "Bo", Some("ada".into()), at),
        ];
        let recent = vec![
            (
                "the person".to_string(),
                "the fuzz target is red".to_string(),
            ),
            ("Ada (`ada`)".to_string(), "looking at it".to_string()),
        ];
        let body = invitation_body(&chat, "bo", "Ada", &participants, &recent);
        assert!(
            body.contains("Ada invited you to the room \"Pond Room\""),
            "{body}"
        );
        assert!(body.contains("Purpose: fix the parser"), "{body}");
        assert!(body.contains("Ada (`ada`)"), "{body}");
        assert!(body.contains("Bo (`bo`) (you) — invited"), "{body}");
        assert!(body.contains("the fuzz target is red"), "{body}");
        assert!(body.contains("not required to answer"), "{body}");
    }

    #[test]
    fn participant_lifecycle_helpers_move_status_and_keep_history() {
        let at = Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap();
        let later = at + chrono::Duration::minutes(5);
        let mut p = RoomParticipant::invited("bo", "Bo", Some("ada".into()), at);
        assert!(p.join(later));
        assert_eq!(p.status, ParticipantStatus::Member);
        assert_eq!(p.joined_at, Some(later));
        assert!(!p.join(later));
        p.leave(later, Some("done"));
        assert_eq!(p.status, ParticipantStatus::Left);
        assert_eq!(p.left_reason.as_deref(), Some("done"));
        p.reinvite("Bo 2", Some("avid".into()), later);
        assert_eq!(p.status, ParticipantStatus::Invited);
        assert_eq!(p.name, "Bo 2");
        assert_eq!(p.joined_at, None);
        assert_eq!(p.left_at, None);
        p.kick(later, None);
        assert_eq!(p.status, ParticipantStatus::Kicked);
        assert!(!p.is_active());
    }
}
