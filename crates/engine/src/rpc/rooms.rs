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
use zeron_proto::{Bot, Chat, ParticipantStatus, RoomParticipant, TurnLabel};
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
    pub(super) fn room_caller(&self, from_chat: Option<&str>) -> Result<Option<String>, RpcError> {
        match zeron_rpc::caller() {
            Caller::Agent { chat: Some(chat) } => Ok(Some(chat)),
            Caller::Agent { chat: None } => Err(refused(
                "Only an agent running in a Crosspond chat speaks in or manages a room",
            )),
            _ => Ok(non_empty(from_chat).map(str::to_owned)),
        }
    }

    pub(super) fn room_chat(
        &self,
        named: Option<&str>,
        caller: Option<&str>,
    ) -> Result<Chat, RpcError> {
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
    pub(super) fn bot_for_room_call(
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

    /// One audit line in the room's transcript (issue #917, Unit 3). Failures
    /// to write the audit row are logged, not allowed to undo the membership
    /// change the row records.
    pub(super) fn room_audit(&self, chat_id: &str, text: &str) {
        if let Err(error) = self.doc_host.push_room_audit_event(chat_id, None, text) {
            tracing::warn!(chat = %chat_id, %error, "a room audit event could not be written");
        }
    }

    /// The display name of whoever acted: the person, or a bot's name.
    fn actor_display(&self, actor: &str) -> String {
        if actor == "person" || actor.trim().is_empty() {
            return "The person".to_string();
        }
        self.workspace
            .bot(actor)
            .ok()
            .flatten()
            .map(|bot| display_name(&bot))
            .unwrap_or_else(|| actor.to_string())
    }

    /// The room's recent words for an invitation wake: speaker-named and
    /// bounded, oldest first, never the audit events themselves.
    fn room_recent_context(&self, room: &Chat) -> Vec<(String, String)> {
        let Ok(handle) = self.doc_host.open(&room.id) else {
            return Vec::new();
        };
        let Ok(entries) = handle.doc().read_entries() else {
            return Vec::new();
        };
        let participants = room.effective_participants();
        let mut recent = Vec::new();
        for entry in entries.iter().rev() {
            if entry.role == zeron_doc::MessageRole::System {
                continue;
            }
            let text = entry
                .parts
                .iter()
                .filter_map(|part| match part {
                    zeron_doc::MessagePart::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            // A labelled wake/turn is machinery, not something said in the
            // room: keep it out of the invitation's recent context.
            if entry.role == zeron_doc::MessageRole::User && TurnLabel::parse(text).is_some() {
                continue;
            }
            let speaker = match entry.role {
                zeron_doc::MessageRole::User => "The person".to_string(),
                _ => entry
                    .speaker_bot_id
                    .as_deref()
                    .and_then(|id| {
                        participants.iter().find(|p| p.bot_id == id).map(|p| {
                            let name = zeron_proto::room::participant_name(p);
                            format!("{name} (`{id}`)")
                        })
                    })
                    .or_else(|| entry.speaker_bot_id.clone())
                    .unwrap_or_else(|| "The room".to_string()),
            };
            recent.push((speaker, text.to_string()));
            if recent.len() >= 8 {
                break;
            }
        }
        recent.reverse();
        recent
    }

    /// Wake an invited bot once, in the room itself (issue #917, Unit 3): the
    /// invitation carries title, purpose, participants and recent context; it
    /// opens no reply expectation and silence is never followed up.
    fn wake_invited(
        &self,
        room: &Chat,
        target: &Bot,
        inviter: &str,
    ) -> Result<Option<String>, RpcError> {
        let Some(turns) = self.doc_host.bot_turns() else {
            return Ok(None);
        };
        let participants = room.effective_participants();
        let recent = self.room_recent_context(room);
        let body =
            zeron_proto::room::invitation_body(room, &target.id, inviter, &participants, &recent);
        let turn = turns.enqueue(NewTurn::plain(
            target.id.clone(),
            room.id.clone(),
            TurnLabel::Invitation {
                from: inviter.to_string(),
            },
            body,
        ));
        if let Some(decider) = self.doc_host.room_decider() {
            decider.note_participant_invited(&room.id, &target.id);
        }
        Ok(Some(turn.id))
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
            /// What this utterance answers, when it is a reply to another
            /// entry in the room (strong cue: a reply to a bot wakes it).
            #[serde(default)]
            reply_to: Option<zeron_proto::ReplyTarget>,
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
        let mut joined_name = None;
        if let Some(participant) = room.participants.iter_mut().find(|p| p.bot_id == sender.id)
            && participant.join(Utc::now())
        {
            joined_name = Some(zeron_proto::room::participant_name(participant).to_string());
            self.workspace
                .set_chat_participants(&room.id, &room.participants)
                .map_err(failed)?;
            if let Some(store) = self.doc_host.collaborations()
                && !store.is_migrated_chat(&room.id)
                && let Some(row) = store.by_chat(&room.id)
            {
                store.accept(&row.id, &sender.id);
            }
        }

        let message_id = non_empty(p.message_id.as_deref())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("room-say-{}", crate::new_id()));
        let handle = self.doc_host.open(&room.id).map_err(failed)?;
        let already = handle
            .doc()
            .read_entries_shared()
            .is_ok_and(|entries| entries.iter().any(|entry| entry.id == message_id));
        if !already
            && room.is_explicit_room()
            && let Some(decider) = self.doc_host.room_decider()
            && !decider.allow_bot_speech(&room.id, &sender.id, &message_id, &text)
        {
            // Verbatim duplicate of a recent bot utterance: suppressed as a
            // silent turn, never written twice (issue #917, Unit 4).
            let participants = room.effective_participants();
            let participant = participants.iter().find(|p| p.bot_id == sender.id).cloned();
            return RpcReply::value(&json!({
                "messageId": message_id,
                "chatId": room.id,
                "botId": sender.id,
                "botName": display_name(&sender),
                "participant": participant,
                "participants": participants,
                "mentions": [],
                "unresolved": [],
                "suppressed": "duplicate",
            }));
        }
        let reply_to_id = p.reply_to.as_ref().map(|reply| reply.id.clone());
        if !already {
            let now = Utc::now();
            let entry = zeron_doc::SessionMessageEntry {
                answers: None,
                speaker_bot_id: Some(sender.id.clone()),
                reply_to: p.reply_to.clone(),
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
        // not enqueue the same mention wake again. A paused room wakes no bot
        // for a bot's message, mentions included (issue #917, Unit 4).
        let paused = !already
            && room.is_explicit_room()
            && self
                .doc_host
                .room_decider()
                .is_some_and(|decider| decider.is_paused(&room.id));
        let handles = if already || paused {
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
                let trigger = zeron_proto::room::mention_turn_body(
                    &text,
                    title.as_deref(),
                    &display_name(&sender),
                );
                let body = match self.doc_host.room_decider() {
                    Some(decider) => decider.wake_body_for(
                        &room,
                        &bot.id,
                        &trigger,
                        std::slice::from_ref(&message_id),
                    ),
                    None => trigger,
                };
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

        if let Some(name) = joined_name {
            self.room_audit(&room.id, &format!("{name} joined the room"));
        }
        if !already
            && room.is_explicit_room()
            && let Some(decider) = self.doc_host.room_decider()
        {
            let had_mention = !bot_mention::mentions_in(&text).is_empty();
            decider.on_bot_message(
                &room.id,
                &sender.id,
                &display_name(&sender),
                &message_id,
                &text,
                reply_to_id.as_deref(),
                had_mention,
            );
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

    /// `InviteParticipant {chatId?, fromChatId?, invitedBy?, bot | botId | name,
    /// purpose? | brief?}` → `{chatId, participant, participants, invitationTurnId}`.
    ///
    /// Any active participant bot, or the person, may invite a local,
    /// non-archived bot. The row is written as `invited`, a system audit line is
    /// added, and a newly invited (or re-invited) bot is woken once with the
    /// room's title, purpose, participants and recent context. Repeating the
    /// call for an already-active participant changes nothing and wakes nobody;
    /// no reply expectation is opened, so silence is never followed up.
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
            #[serde(default)]
            purpose: Option<String>,
            #[serde(default)]
            brief: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let caller = self.room_caller(p.from_chat_id.as_deref())?;
        let mut room = self.room_chat(p.chat_id.as_deref(), caller.as_deref())?;
        let inviter_bot = match zeron_rpc::caller() {
            Caller::Agent { .. } => Some(self.bot_for_room_call(&room, caller.as_deref(), None)?),
            _ => None,
        };
        let invited_by = match &inviter_bot {
            Some(inviter) => Some(inviter.id.clone()),
            None => Some(
                non_empty(p.invited_by.as_deref())
                    .unwrap_or("person")
                    .to_owned(),
            ),
        };
        let target = self.resolve_bot(p.bot.as_deref(), p.bot_id.as_deref(), p.name.as_deref())?;
        if inviter_bot
            .as_ref()
            .is_some_and(|inviter| inviter.id == target.id)
        {
            return Err(RpcError::BadParams(
                "a bot cannot invite itself: another participant or the person invites it".into(),
            ));
        }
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
        let target_name = display_name(&target);
        let now = Utc::now();
        let mut participants = room.effective_participants();
        let mut dirty = false;
        for participant in &mut participants {
            if participant.name.trim().is_empty() || participant.name == participant.bot_id {
                if let Some(bot) = self.workspace.bot(&participant.bot_id).map_err(failed)? {
                    participant.name = display_name(&bot);
                    dirty = true;
                }
            }
        }
        let mut changed = false;
        let row = match participants.iter_mut().find(|row| row.bot_id == target.id) {
            Some(existing) if existing.is_active() => existing.clone(),
            Some(existing) => {
                existing.reinvite(target_name.clone(), invited_by.clone(), now);
                changed = true;
                existing.clone()
            }
            None => {
                let row = RoomParticipant::invited(
                    target.id.clone(),
                    target_name.clone(),
                    invited_by.clone(),
                    now,
                );
                participants.push(row.clone());
                changed = true;
                row
            }
        };
        let purpose = non_empty(p.purpose.as_deref())
            .or_else(|| non_empty(p.brief.as_deref()))
            .map(str::to_owned);
        if changed || dirty {
            self.workspace
                .set_chat_participants(&room.id, &participants)
                .map_err(failed)?;
        }
        if let Some(purpose) = purpose.as_deref()
            && room
                .summary
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .is_empty()
        {
            self.workspace
                .set_chat_summary(&room.id, Some(purpose))
                .map_err(failed)?;
            room.summary = Some(purpose.to_string());
        }
        room.participants = participants;
        let mut invitation_turn = None;
        if changed {
            let inviter_display = self.actor_display(invited_by.as_deref().unwrap_or("person"));
            if let Some(store) = self.doc_host.collaborations()
                && !store.is_migrated_chat(&room.id)
                && let Some(legacy) = store.by_chat(&room.id)
            {
                store.set_member_invited(&legacy.id, &target.id, &target_name);
            }
            self.room_audit(
                &room.id,
                &format!("{inviter_display} invited {target_name}"),
            );
            invitation_turn = self.wake_invited(&room, &target, &inviter_display)?;
        }
        RpcReply::value(&json!({
            "chatId": room.id,
            "participant": row,
            "participants": room.participants,
            "invitationTurnId": invitation_turn,
        }))
    }

    /// `ReadRoom {chatId?, fromChatId?, botId?, limit?}` → the room header,
    /// rolling summary and only the bounded delta since this participant's
    /// cursor (advancing it). Conversation turns read the room through this
    /// instead of the full transcript.
    pub(super) fn read_room(&self, params: Value) -> Result<RpcReply, RpcError> {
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
            limit: Option<usize>,
        }
        let p: Params = super::parse_params(params)?;
        let caller = self.room_caller(p.from_chat_id.as_deref())?;
        let room = self.room_chat(p.chat_id.as_deref(), caller.as_deref())?;
        let bot =
            self.bot_for_room_call(&room, caller.as_deref(), non_empty(p.bot_id.as_deref()))?;
        let Some(decider) = self.doc_host.room_decider() else {
            return Err(refused("the room decision service is not wired here"));
        };
        let view = decider.read_room_context(&room, &bot.id, p.limit);
        RpcReply::value(&serde_json::to_value(view).map_err(|error| refused(error.to_string()))?)
    }

    /// `WakeParticipant {chatId?, fromChatId?, bot | botId | name}` → wakes one
    /// active participant in the room directly (the `wake_participant` tool).
    /// It carries the same delta/summary header as any room wake and bypasses
    /// the decision model.
    pub(super) fn wake_participant(&self, params: Value) -> Result<RpcReply, RpcError> {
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
        }
        let p: Params = super::parse_params(params)?;
        let caller = self.room_caller(p.from_chat_id.as_deref())?;
        let room = self.room_chat(p.chat_id.as_deref(), caller.as_deref())?;
        let inviter =
            self.bot_for_room_call(&room, caller.as_deref(), non_empty(p.bot_id.as_deref()))?;
        let target = self.resolve_bot(p.bot.as_deref(), p.bot_id.as_deref(), p.name.as_deref())?;
        if target.id == inviter.id {
            return Err(RpcError::BadParams(
                "wake_participant names another participant, not yourself".into(),
            ));
        }
        if !room.is_active_participant(&target.id) {
            return Err(refused(format!(
                "{} is not an active participant of room {}",
                display_name(&target),
                room.id
            )));
        }
        if target.is_archived() {
            return Err(refused(format!(
                "{} is archived: it cannot be woken",
                display_name(&target)
            )));
        }
        if target.device_id != self.doc_host.device_id() {
            return Err(refused(format!(
                "{} runs on {} — it cannot be woken from this device",
                display_name(&target),
                target.device_id
            )));
        }
        let Some(turns) = self.doc_host.bot_turns() else {
            return Err(refused("the turn queue is not wired here"));
        };
        let title = non_empty(room.title.as_deref()).map(str::to_owned);
        let trigger = format!(
            "{} asked you to consider speaking in the room.",
            display_name(&inviter)
        );
        let body = match self.doc_host.room_decider() {
            Some(decider) => decider.wake_body_for(&room, &target.id, &trigger, &[]),
            None => trigger,
        };
        let turn = turns.enqueue(NewTurn::plain(
            target.id.clone(),
            room.id.clone(),
            TurnLabel::Mention { chat: title },
            body,
        ));
        if let Some(decider) = self.doc_host.room_decider() {
            decider.note_explicit_wake(&room.id, &display_name(&inviter), &target.id, &turn.id);
        }
        RpcReply::value(&json!({
            "chatId": room.id,
            "botId": target.id,
            "botName": display_name(&target),
            "turnId": turn.id,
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
        let name = zeron_proto::room::participant_name(row).to_string();
        let row = row.clone();
        self.workspace
            .set_chat_participants(&room.id, &participants)
            .map_err(failed)?;
        if let Some(store) = self.doc_host.collaborations()
            && !store.is_migrated_chat(&room.id)
            && let Some(legacy) = store.by_chat(&room.id)
        {
            store.set_member_declined(&legacy.id, &bot.id);
        }
        if let Some(turns) = self.doc_host.bot_turns() {
            turns.drop_for_chat_bot(&room.id, &bot.id);
        }
        if let Some(decider) = self.doc_host.room_decider() {
            decider.clear_actor(&room.id, &bot.id);
        }
        self.doc_host.clear_room_speaker_if(&room.id, &bot.id);
        let mut note = format!("{name} left the room");
        if let Some(reason) = non_empty(p.reason.as_deref()) {
            note.push_str(&format!(" — {reason}"));
        }
        self.room_audit(&room.id, &note);
        room.participants = participants;
        RpcReply::value(&json!({
            "chatId": room.id,
            "participant": row,
            "participants": room.participants,
        }))
    }

    /// `DeclineInvite {chatId?, fromChatId?, botId?, reason?}` → `{chatId,
    /// participant, participants}`: an invited bot declines before speaking.
    /// The row becomes `left`; nothing is owed to the inviter and no wake is
    /// sent back.
    pub(super) fn decline_invite(&self, params: Value) -> Result<RpcReply, RpcError> {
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
        if row.status != ParticipantStatus::Invited {
            return Err(refused(format!(
                "{} is not invited to room {} (status: {})",
                display_name(&bot),
                room.id,
                row.status.as_str()
            )));
        }
        row.leave(now, p.reason.as_deref());
        let name = zeron_proto::room::participant_name(row).to_string();
        let row = row.clone();
        self.workspace
            .set_chat_participants(&room.id, &participants)
            .map_err(failed)?;
        if let Some(store) = self.doc_host.collaborations()
            && !store.is_migrated_chat(&room.id)
            && let Some(legacy) = store.by_chat(&room.id)
        {
            store.set_member_declined(&legacy.id, &bot.id);
        }
        if let Some(turns) = self.doc_host.bot_turns() {
            turns.drop_for_chat_bot(&room.id, &bot.id);
        }
        if let Some(decider) = self.doc_host.room_decider() {
            decider.clear_actor(&room.id, &bot.id);
        }
        self.doc_host.clear_room_speaker_if(&room.id, &bot.id);
        let mut note = format!("{name} declined the invitation");
        if let Some(reason) = non_empty(p.reason.as_deref()) {
            note.push_str(&format!(" — {reason}"));
        }
        self.room_audit(&room.id, &note);
        room.participants = participants;
        RpcReply::value(&json!({
            "chatId": room.id,
            "participant": row,
            "participants": room.participants,
        }))
    }

    /// `JoinRoom {chatId?, fromChatId?, botId?}` → `{chatId, participant,
    /// participants}`: an invited bot joins without waiting to speak.
    pub(super) fn join_room(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            from_chat_id: Option<String>,
            #[serde(default)]
            bot_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let caller = self.room_caller(p.from_chat_id.as_deref())?;
        let mut room = self.room_chat(p.chat_id.as_deref(), caller.as_deref())?;
        let bot =
            self.bot_for_room_call(&room, caller.as_deref(), non_empty(p.bot_id.as_deref()))?;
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
        if row.status == ParticipantStatus::Left || row.status == ParticipantStatus::Kicked {
            return Err(refused(format!(
                "{} is {} this room: it has to be invited again first",
                display_name(&bot),
                row.status.as_str()
            )));
        }
        let joined = row.join(Utc::now());
        let name = zeron_proto::room::participant_name(row).to_string();
        let row = row.clone();
        if joined {
            self.workspace
                .set_chat_participants(&room.id, &participants)
                .map_err(failed)?;
            if let Some(store) = self.doc_host.collaborations()
                && !store.is_migrated_chat(&room.id)
                && let Some(legacy) = store.by_chat(&room.id)
            {
                store.accept(&legacy.id, &bot.id);
            }
            self.room_audit(&room.id, &format!("{name} joined the room"));
        }
        room.participants = participants;
        RpcReply::value(&json!({
            "chatId": room.id,
            "participant": row,
            "participants": room.participants,
        }))
    }

    /// `KickParticipant {chatId, bot | botId | name, reason?}` → `{chatId,
    /// participant, participants, interrupted}`: the person removes a bot from
    /// a room. Its running turn in the room is interrupted, pending wakes are
    /// dropped, and it cannot come back until invited again. Bots cannot kick
    /// each other — they may leave instead.
    pub(super) async fn kick_participant(&self, params: Value) -> Result<RpcReply, RpcError> {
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
        // The person's app is Local on the host and Peer when a phone drives
        // the host through the device relay; an agent (a bot) may not kick.
        if !matches!(
            zeron_rpc::caller(),
            Caller::Local | Caller::Peer { .. }
        ) {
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
        let name = zeron_proto::room::participant_name(row).to_string();
        let row = row.clone();
        self.workspace
            .set_chat_participants(&room.id, &participants)
            .map_err(failed)?;
        if let Some(store) = self.doc_host.collaborations()
            && !store.is_migrated_chat(&room.id)
            && let Some(legacy) = store.by_chat(&room.id)
        {
            store.set_member_declined(&legacy.id, &target.id);
        }
        if let Some(turns) = self.doc_host.bot_turns() {
            turns.drop_for_chat_bot(&room.id, &target.id);
        }
        if let Some(decider) = self.doc_host.room_decider() {
            decider.clear_actor(&room.id, &target.id);
        }
        let legacy_owner =
            !room.is_explicit_room() && room.bot_id.as_deref() == Some(target.id.as_str());
        let interrupted = match self
            .sessions
            .interrupt_actor(&room.id, &target.id, legacy_owner)
            .await
        {
            Ok(interrupted) => interrupted,
            Err(error) => {
                tracing::warn!(chat = %room.id, bot = %target.id, %error,
                    "a kicked room participant's turn could not be interrupted");
                false
            }
        };
        self.doc_host.clear_room_speaker_if(&room.id, &target.id);
        let mut note = format!("The person kicked {name} from the room");
        if let Some(reason) = non_empty(p.reason.as_deref()) {
            note.push_str(&format!(" — {reason}"));
        }
        self.room_audit(&room.id, &note);
        room.participants = participants;
        RpcReply::value(&json!({
            "chatId": room.id,
            "participant": row,
            "participants": room.participants,
            "interrupted": interrupted,
        }))
    }
}
