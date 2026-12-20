//! Rooms and their bot participants (issue #917, docs/design/chat-centric-rooms.md
//! §5.4 Unit 1): the RPC surface for one shared transcript.
//!
//! A room is an ordinary top-level `Chat` whose `participants` list the bots
//! taking part. `RoomSay` writes one bot utterance directly into that chat's
//! transcript with `speakerBotId` set; an `@handle` naming an active participant
//! queues one turn for that bot **in the same room**, with no decision model in
//! between. Nothing is copied into a sender's or receiver's private chat, so a
//! message appears exactly once.
//!
//! `InviteParticipant`, `LeaveRoom` and `KickParticipant` keep the participant
//! rows: invited -> member on first speech, left when the bot leaves, kicked
//! when the person removes it. Kicking is the person's; bots may only leave.

use chrono::Utc;
use serde_json::{Value, json};
use zeron_proto::bot_mention::{self, MentionableBot, Unresolved};
use zeron_proto::{Bot, Chat, RoomParticipant, TurnLabel};
use zeron_rpc::{Caller, RpcError, RpcReply};

use super::{EngineRpc, bots::display_name};
use crate::bot_turns::NewTurn;

fn refused(message: impl Into<String>) -> RpcError {
    RpcError::Failed(message.into())
}

fn failed(error: crate::EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

impl EngineRpc {
    /// The calling chat: the agent's vouched-for chat, else `fromChatId` for
    /// the local app.
    fn room_caller(&self, from_chat: Option<&str>) -> Result<Option<String>, RpcError> {
        match zeron_rpc::caller() {
            Caller::Agent { chat: Some(chat) } => Ok(Some(chat)),
            Caller::Agent { chat: None } => Err(refused(
                "Only an agent running in a Crosspond chat speaks in or manages a room",
            )),
            _ => Ok(non_empty(from_chat).map(str::to_owned)),
        }
    }

    fn room_chat(&self, named: Option<&str>, caller: Option<&str>) -> Result<Chat, RpcError> {
        let chat_id = non_empty(named)
            .or(caller)
            .ok_or_else(|| RpcError::BadParams("chatId names the room".into()))?;
        let chat = self
            .workspace
            .chat(chat_id)
            .map_err(failed)?
            .ok_or_else(|| refused(format!("no such room: {chat_id}")))?;
        if chat.device_id != self.doc_host.device_id() {
            return Err(refused(format!(
                "room {} is hosted on {}, not this device",
                chat.id, chat.device_id
            )));
        }
        if chat.archived {
            return Err(refused(format!("room \"{}\" is archived", chat.id)));
        }
        Ok(chat)
    }

    /// The bot a call from `caller` speaks as in `room`: the room's current
    /// speaker when the call is made from the room's own turn, else the bot
    /// whose own conversation is calling (and which must be in the room).
    fn bot_for_room_call(
        &self,
        room: &Chat,
        caller: Option<&str>,
        explicit_bot: Option<&str>,
    ) -> Result<Bot, RpcError> {
        match zeron_rpc::caller() {
            Caller::Agent {
                chat: Some(caller_chat),
            } => {
                if caller_chat == room.id {
                    if let Some(bot) = zeron_rpc::actor_bot()
                        .and_then(|id| self.workspace.bot(&id).map_err(failed).ok().flatten())
                        .filter(|bot| room.is_active_participant(&bot.id))
                    {
                        return Ok(bot);
                    }
                    if let Some(bot) = self.doc_host.run_speaker(&room.id)
                        && room.is_active_participant(&bot.id)
                    {
                        return Ok(bot);
                    }
                    if let Some(id) = room.bot_id.as_deref()
                        && room.is_active_participant(id)
                        && let Some(bot) = self.workspace.bot(id).map_err(failed)?
                    {
                        return Ok(bot);
                    }
                    return Err(refused(format!(
                        "no bot's turn is active in room {}: mention a participant or call from the bot's own conversation",
                        room.id
                    )));
                }
                let bot = self.bot_of_conversation(&caller_chat)?;
                if !room.is_active_participant(&bot.id) {
                    return Err(refused(format!(
                        "{} is not a participant of room {}",
                        display_name(&bot),
                        room.id
                    )));
                }
                Ok(bot)
            }
            Caller::Agent { chat: None } => Err(refused(
                "Only an agent running in a Crosspond chat speaks in or manages a room",
            )),
            _ => {
                let explicit = non_empty(explicit_bot)
                    .map(str::to_owned)
                    .or_else(|| {
                        // The app naming a bot's own conversation instead of
                        // its id is the same trusted local call.
                        caller
                            .filter(|id| *id != room.id)
                            .and_then(|chat_id| self.bot_of_conversation(chat_id).ok())
                            .map(|bot| bot.id)
                    })
                    .ok_or_else(|| {
                        RpcError::BadParams(
                            "botId names the participating bot this local call speaks as".into(),
                        )
                    })?;
                let bot = self
                    .workspace
                    .bot(&explicit)
                    .map_err(failed)?
                    .ok_or_else(|| refused(format!("no such bot: {explicit}")))?;
                if !room.is_active_participant(&bot.id) {
                    return Err(refused(format!(
                        "{} is not a participant of room {}",
                        display_name(&bot),
                        room.id
                    )));
                }
                Ok(bot)
            }
        }
    }

    /// `RoomSay {chatId?, fromChatId?, fromBotId?, text, messageId?}` →
    /// `{messageId, chatId, botId, mentions, unresolved, participants}`.
    ///
    /// Writes one assistant entry to the room's transcript with
    /// `speakerBotId`, never a copy elsewhere. `@handle` mentions of active
    /// participants wake each named bot once in this same room; a post with no
    /// mention wakes nobody. The sender is the room's current speaker for an
    /// agent running in the room, or the bot whose own conversation is calling;
    /// the local app names it with `fromBotId`/`botId`.
    pub(super) fn room_say(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            from_chat_id: Option<String>,
            #[serde(default)]
            from_bot_id: Option<String>,
            #[serde(default)]
            bot_id: Option<String>,
            text: String,
            #[serde(default)]
            message_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let text = p.text.trim().to_string();
        if text.is_empty() {
            return Err(RpcError::BadParams("a room message needs text".into()));
        }
        let caller = self.room_caller(p.from_chat_id.as_deref())?;
        let mut room = self.room_chat(p.chat_id.as_deref(), caller.as_deref())?;
        let explicit_bot =
            non_empty(p.from_bot_id.as_deref()).or_else(|| non_empty(p.bot_id.as_deref()));
        let sender = self.bot_for_room_call(&room, caller.as_deref(), explicit_bot)?;

        // First speech joins an invited participant (issue #917 §2.2).
        if let Some(participant) = room.participants.iter_mut().find(|p| p.bot_id == sender.id)
            && participant.join(Utc::now())
        {
            self.workspace
                .set_chat_participants(&room.id, &room.participants)
                .map_err(failed)?;
        }

        let message_id = non_empty(p.message_id.as_deref())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("room-say-{}", crate::new_id()));
        let handle = self.doc_host.open(&room.id).map_err(failed)?;
        let already = handle
            .doc()
            .read_entries_shared()
            .is_ok_and(|entries| entries.iter().any(|entry| entry.id == message_id));
        if !already {
            let now = Utc::now();
            let entry = zeron_doc::SessionMessageEntry {
                answers: None,
                speaker_bot_id: Some(sender.id.clone()),
                reply_to: None,
                id: message_id.clone(),
                role: zeron_doc::MessageRole::Assistant,
                parts: vec![zeron_doc::MessagePart::Text {
                    id: format!("{message_id}-text"),
                    text: text.clone(),
                }],
                created_at: now.timestamp_millis(),
                device_id: self.doc_host.device_id().to_owned(),
                status: Some(zeron_doc::MessageStatus::Complete),
                continuation_of: None,
                duration_ms: None,
            };
            handle.doc().push_message(&entry).map_err(|error| {
                RpcError::Failed(format!("room message could not be written: {error}"))
            })?;
            handle.publish_messages();
            self.workspace.note_message(&room.id, &text);
            crate::unread::note_unread(&self.doc_host, &self.workspace, &room.id);
        }

        // Strong cue: `@handle` naming an active participant wakes that bot
        // directly in this room — no decision model, no separate chat, no copy.
        // A retried call (same messageId) already wrote its one entry; it must
        // not enqueue the same mention wake again.
        let handles = if already {
            Vec::new()
        } else {
            bot_mention::mentions_in(&text)
        };
        let mut sent_mentions: Vec<Value> = Vec::new();
        let mut unresolved: Vec<Unresolved> = Vec::new();
        if !handles.is_empty() {
            let mut mentionable: Vec<MentionableBot> = Vec::new();
            for participant in room.effective_participants() {
                if !participant.is_active() {
                    continue;
                }
                let row = self.workspace.bot(&participant.bot_id).map_err(failed)?;
                let name = row
                    .as_ref()
                    .map(display_name)
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| {
                        if participant.name.trim().is_empty() {
                            participant.bot_id.clone()
                        } else {
                            participant.name.clone()
                        }
                    });
                mentionable.push(MentionableBot {
                    id: participant.bot_id.clone(),
                    name,
                    archived: row.as_ref().is_some_and(Bot::is_archived),
                    subbots: Vec::new(),
                });
            }
            let found = bot_mention::resolve(&handles, &mentionable);
            unresolved = found.unresolved;
            let Some(turns) = self.doc_host.bot_turns() else {
                return Err(refused("the turn queue is not wired here"));
            };
            let title = non_empty(room.title.as_deref()).map(str::to_owned);
            for mention in found.mentions {
                if mention.bot_id == sender.id {
                    continue; // naming yourself is not a wake
                }
                let bot = self
                    .workspace
                    .bot(&mention.bot_id)
                    .map_err(failed)?
                    .ok_or_else(|| refused(format!("no such bot: {}", mention.bot_id)))?;
                if bot.is_archived() {
                    unresolved.push(Unresolved::unavailable(
                        &mention.typed,
                        format!("{} is archived", mention.name),
                    ));
                    continue;
                }
                if bot.device_id != self.doc_host.device_id() {
                    unresolved.push(Unresolved::unavailable(
                        &mention.typed,
                        format!("{} runs on another device — mention it there", mention.name),
                    ));
                    continue;
                }
                let label = TurnLabel::Mention {
                    chat: title.clone(),
                };
                let body = zeron_proto::room::mention_turn_body(
                    &text,
                    title.as_deref(),
                    &display_name(&sender),
                );
                let turn =
                    turns.enqueue(NewTurn::plain(bot.id.clone(), room.id.clone(), label, body));
                sent_mentions.push(json!({
                    "typed": mention.typed,
                    "botId": bot.id,
                    "name": mention.name,
                    "turnId": turn.id,
                }));
            }
        }

        let participants = room.effective_participants();
        let participant = participants.iter().find(|p| p.bot_id == sender.id).cloned();
        RpcReply::value(&json!({
            "messageId": message_id,
            "chatId": room.id,
            "botId": sender.id,
            "botName": display_name(&sender),
            "participant": participant,
            "participants": participants,
            "mentions": sent_mentions,
            "unresolved": unresolved,
        }))
    }

    /// `InviteParticipant {chatId?, fromChatId?, invitedBy?, bot | botId | name}`
    /// → `{chatId, participant, participants}`.
    ///
    /// Any active participant bot, or the person, may invite a local,
    /// non-archived bot. The row is written as `invited`; Unit 1 does not send
    /// an invitation wake (that is Unit 3), so silence is never followed up.
    pub(super) fn invite_participant(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            from_chat_id: Option<String>,
            #[serde(default)]
            bot: Option<String>,
            #[serde(default)]
            bot_id: Option<String>,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            invited_by: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let caller = self.room_caller(p.from_chat_id.as_deref())?;
        let mut room = self.room_chat(p.chat_id.as_deref(), caller.as_deref())?;
        let invited_by = match zeron_rpc::caller() {
            Caller::Agent { .. } => {
                let inviter = self.bot_for_room_call(&room, caller.as_deref(), None)?;
                Some(inviter.id)
            }
            _ => Some(
                non_empty(p.invited_by.as_deref())
                    .unwrap_or("person")
                    .to_owned(),
            ),
        };
        let target = self.resolve_bot(p.bot.as_deref(), p.bot_id.as_deref(), p.name.as_deref())?;
        if target.is_archived() {
            return Err(refused(format!(
                "bot {} is archived: it cannot join a room",
                target.id
            )));
        }
        if target.device_id != self.doc_host.device_id() {
            return Err(refused(format!(
                "bot {} runs on {} — it cannot be invited from this device",
                target.id, target.device_id
            )));
        }
        let now = Utc::now();
        let mut participants = room.effective_participants();
        for participant in &mut participants {
            if participant.name.trim().is_empty() || participant.name == participant.bot_id {
                if let Some(bot) = self.workspace.bot(&participant.bot_id).map_err(failed)? {
                    participant.name = display_name(&bot);
                }
            }
        }
        let row = match participants.iter_mut().find(|row| row.bot_id == target.id) {
            Some(existing) if existing.is_active() => existing.clone(),
            Some(existing) => {
                existing.reinvite(display_name(&target), invited_by, now);
                existing.clone()
            }
            None => {
                let row = RoomParticipant::invited(
                    target.id.clone(),
                    display_name(&target),
                    invited_by,
                    now,
                );
                participants.push(row.clone());
                row
            }
        };
        self.workspace
            .set_chat_participants(&room.id, &participants)
            .map_err(failed)?;
        room.participants = participants;
        RpcReply::value(&json!({
            "chatId": room.id,
            "participant": row,
            "participants": room.participants,
        }))
    }

    /// `LeaveRoom {chatId?, fromChatId?, botId?, reason?}` → `{chatId,
    /// participant, participants}`: a bot leaves a room it is in. Pending wakes
    /// for it in the room are dropped and it can be invited again later.
    pub(super) fn leave_room(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            from_chat_id: Option<String>,
            #[serde(default)]
            bot_id: Option<String>,
            #[serde(default)]
            reason: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let caller = self.room_caller(p.from_chat_id.as_deref())?;
        let mut room = self.room_chat(p.chat_id.as_deref(), caller.as_deref())?;
        let bot =
            self.bot_for_room_call(&room, caller.as_deref(), non_empty(p.bot_id.as_deref()))?;
        let now = Utc::now();
        let mut participants = room.effective_participants();
        let row = participants
            .iter_mut()
            .find(|row| row.bot_id == bot.id)
            .ok_or_else(|| {
                refused(format!(
                    "{} is not a participant of room {}",
                    display_name(&bot),
                    room.id
                ))
            })?;
        if !row.is_active() {
            return Err(refused(format!(
                "{} is already {} this room",
                display_name(&bot),
                row.status.as_str()
            )));
        }
        row.leave(now, p.reason.as_deref());
        let row = row.clone();
        self.workspace
            .set_chat_participants(&room.id, &participants)
            .map_err(failed)?;
        if let Some(turns) = self.doc_host.bot_turns() {
            turns.drop_for_chat_bot(&room.id, &bot.id);
        }
        self.doc_host.clear_room_speaker_if(&room.id, &bot.id);
        room.participants = participants;
        RpcReply::value(&json!({
            "chatId": room.id,
            "participant": row,
            "participants": room.participants,
        }))
    }

    /// `KickParticipant {chatId, bot | botId | name, reason?}` → `{chatId,
    /// participant, participants}`: the person removes a bot from a room.
    /// Bots cannot kick each other — they may leave instead.
    pub(super) fn kick_participant(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            from_chat_id: Option<String>,
            #[serde(default)]
            bot: Option<String>,
            #[serde(default)]
            bot_id: Option<String>,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            reason: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        if matches!(zeron_rpc::caller(), Caller::Agent { .. } | Caller::Unknown) {
            return Err(refused(
                "Only the person kicks a bot from a room: a bot may leave instead",
            ));
        }
        let room_id = non_empty(p.chat_id.as_deref())
            .or_else(|| non_empty(p.from_chat_id.as_deref()))
            .ok_or_else(|| RpcError::BadParams("chatId names the room".into()))?;
        let mut room = self.room_chat(Some(room_id), None)?;
        let target = self.resolve_bot(p.bot.as_deref(), p.bot_id.as_deref(), p.name.as_deref())?;
        let now = Utc::now();
        let mut participants = room.effective_participants();
        let row = participants
            .iter_mut()
            .find(|row| row.bot_id == target.id)
            .ok_or_else(|| {
                refused(format!(
                    "{} is not a participant of room {}",
                    display_name(&target),
                    room.id
                ))
            })?;
        if !row.is_active() {
            return Err(refused(format!(
                "{} is already {} this room",
                display_name(&target),
                row.status.as_str()
            )));
        }
        row.kick(now, p.reason.as_deref());
        let row = row.clone();
        self.workspace
            .set_chat_participants(&room.id, &participants)
            .map_err(failed)?;
        if let Some(turns) = self.doc_host.bot_turns() {
            turns.drop_for_chat_bot(&room.id, &target.id);
        }
        self.doc_host.clear_room_speaker_if(&room.id, &target.id);
        room.participants = participants;
        RpcReply::value(&json!({
            "chatId": room.id,
            "participant": row,
            "participants": room.participants,
        }))
    }
}
