//! Compatibility aliases for the retired collaboration API (issue #159 →
//! issue #917, docs/design/chat-centric-rooms.md §2.3, §5.3 and §5.4 Unit 9).
//!
//! Every collaboration is now an ordinary top-level room: its single
//! transcript, `Chat.participants` and archive state are the truth. The old
//! RPC names still work for clients that predate rooms, but they write no
//! collaboration ledger and copy nothing into another chat. `StartCollaboration`
//! makes a room with its participants; `CollaborationSay` posts/wakes inside
//! that room; `DeclineCollaboration` leaves the invitation; `CloseCollaboration`
//! archives it; `ListCollaborations` reads rooms back in the old row shape.

use serde_json::{Value, json};
use zeron_proto::collaboration::OutcomeMode;
use zeron_proto::{Chat, ParticipantStatus, RoomParticipant};
use zeron_rpc::RpcError;

use super::{EngineRpc, RpcReply, bots::display_name};
use crate::bot_turns::NewTurn;
use crate::room_decision::DEFAULT_CONSECUTIVE_BOT_LIMIT;

fn refused(message: impl Into<String>) -> RpcError {
    RpcError::Failed(message.into())
}

fn failed(error: crate::EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}

/// The compatibility id a room answers to, when a caller names one instead of
/// its chat id.
fn legacy_collaboration_id(chat_id: &str) -> String {
    format!("collaboration-{chat_id}")
}

/// Accept both the synthesized id and the chat id, and old random
/// `collaboration-*` ids from before the migration (a caller speaking from the
/// room itself is already scoped to the right transcript).
fn names_this_room(named: &str, chat_id: &str) -> bool {
    let named = named.trim();
    named.is_empty()
        || named == chat_id
        || named == legacy_collaboration_id(chat_id)
        || named.starts_with("collaboration-")
}

/// One room in the shape the old collaboration row had, for compatibility
/// responses and `ListCollaborations`.
fn collaboration_value(
    chat: &Chat,
    open: bool,
    outcome_mode: OutcomeMode,
    closed_by: Option<&str>,
    close_reason: &str,
) -> Value {
    let participants = chat.effective_participants();
    let host = chat
        .bot_id
        .clone()
        .or_else(|| {
            participants
                .iter()
                .find(|p| p.status == ParticipantStatus::Member)
                .map(|p| p.bot_id.clone())
        })
        .unwrap_or_default();
    let members: Vec<Value> = participants
        .iter()
        .map(|p| {
            let status = match p.status {
                ParticipantStatus::Member => "member",
                ParticipantStatus::Invited => "invited",
                ParticipantStatus::Left | ParticipantStatus::Kicked => "declined",
            };
            json!({
                "botId": p.bot_id,
                "name": p.name,
                "status": status,
                "invitedAt": p.invited_at,
                "joinedAt": p.joined_at,
            })
        })
        .collect();
    let host_chat = chat.created_by_chat_id.clone().unwrap_or_default();
    let closed_at = if open { None } else { Some(chat.last_message_at.unwrap_or(chat.created_at)) };
    json!({
        "id": legacy_collaboration_id(&chat.id),
        "chatId": chat.id,
        "hostBotId": host,
        "hostChatId": host_chat,
        "title": chat.title,
        "brief": chat.summary.clone().unwrap_or_default(),
        "members": members,
        "status": if open { "open" } else { "closed" },
        "speakerBotId": Value::Null,
        "botTurns": 0,
        "turnBudget": DEFAULT_CONSECUTIVE_BOT_LIMIT,
        "paused": false,
        "createdAt": chat.created_at,
        "closedAt": closed_at,
        "closedBy": closed_by,
        "closeReason": close_reason,
        "hostTold": !open,
        "outcomeMode": outcome_mode,
        "lastTurnFailure": Value::Null,
    })
}

impl EngineRpc {
    /// The chat a compatibility call speaks from: what the agent's server
    /// names, else the local app's `fromChatId`.
    fn legacy_collaboration_caller(
        &self,
        from_chat: Option<&str>,
    ) -> Result<String, RpcError> {
        match zeron_rpc::caller() {
            zeron_rpc::Caller::Agent { chat: Some(chat) } => Ok(chat),
            zeron_rpc::Caller::Agent { chat: None } => Err(refused(
                "Only an agent running in a Crosspond chat speaks in a room",
            )),
            _ => from_chat
                .map(str::to_owned)
                .ok_or_else(|| RpcError::BadParams("fromChatId names the calling chat".into())),
        }
    }

    fn check_legacy_room_id(&self, named: Option<&str>, chat_id: &str) -> Result<(), RpcError> {
        if let Some(id) = named.map(str::trim).filter(|id| !id.is_empty())
            && !names_this_room(id, chat_id)
        {
            return Err(refused(format!(
                "this chat is room {chat_id}; {id} is a different room"
            )));
        }
        Ok(())
    }

    /// `StartCollaboration {title, brief?, members, outcomeMode?, fromChatId?}`
    /// → `{id, chatId, collaboration, invited}`: compatibility alias that
    /// creates an ordinary top-level room, adds the host and invited members as
    /// participants, and wakes each invited bot once in that room.
    pub(super) fn start_collaboration(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            title: String,
            #[serde(default)]
            brief: String,
            members: Vec<MemberArg>,
            #[serde(default)]
            outcome_mode: Option<String>,
            #[serde(default)]
            from_chat_id: Option<String>,
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct MemberArg {
            #[serde(default)]
            bot: Option<String>,
            #[serde(default)]
            bot_id: Option<String>,
            #[serde(default)]
            name: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let title = p.title.trim().to_string();
        if title.is_empty() {
            return Err(RpcError::BadParams("a room needs a title".into()));
        }
        if p.members.is_empty() {
            return Err(RpcError::BadParams(
                "a room needs at least one member to invite".into(),
            ));
        }
        let outcome_mode = match p.outcome_mode.as_deref().map(str::trim) {
            None | Some("") => OutcomeMode::Input,
            Some(mode) => OutcomeMode::parse(mode).ok_or_else(|| {
                RpcError::BadParams(format!(
                    "`outcomeMode` is `input` or `passthrough`, not {mode:?}"
                ))
            })?,
        };
        let host_chat_id = self.legacy_collaboration_caller(p.from_chat_id.as_deref())?;
        let host_chat = self
            .workspace
            .chat(&host_chat_id)
            .map_err(failed)?
            .ok_or_else(|| refused(format!("no such chat: {host_chat_id}")))?;
        let host = self.bot_of_conversation(&host_chat_id)?;
        if host_chat.archived {
            return Err(refused(format!(
                "{}'s conversation is archived: it starts nothing",
                host.id
            )));
        }
        let mut invited: Vec<(String, String)> = Vec::new();
        for member in &p.members {
            let bot = self.resolve_bot(
                member.bot.as_deref(),
                member.bot_id.as_deref(),
                member.name.as_deref(),
            )?;
            if bot.id == host.id {
                continue;
            }
            if bot.is_archived() {
                return Err(refused(format!(
                    "bot {} is archived: it takes no turns",
                    bot.id
                )));
            }
            if bot.device_id != self.doc_host.device_id() {
                return Err(refused(format!(
                    "bot {} runs on {} — its turns are not delivered here",
                    bot.id, bot.device_id
                )));
            }
            if invited.iter().any(|(id, _)| id == &bot.id) {
                continue;
            }
            invited.push((bot.id.clone(), display_name(&bot)));
        }
        if invited.is_empty() {
            return Err(RpcError::BadParams(
                "a room needs a member other than you".into(),
            ));
        }
        let chat_id = crate::new_id();
        self.workspace
            .create_chat_hosted(
                &chat_id,
                host_chat.space_id.as_deref(),
                Some(&host_chat.device_id),
                Some(&host_chat.device_id),
                Some(crate::bots::conversation_config(&host.backend)),
                host_chat.cwd.clone(),
                None,
                None,
            )
            .map_err(failed)?;
        self.workspace
            .set_chat_created_by(&chat_id, Some(&host_chat_id))
            .map_err(failed)?;
        self.workspace
            .set_chat_bot_as(&chat_id, &host.id, zeron_proto::BotChatKind::Chat)
            .map_err(failed)?;
        let now = chrono::Utc::now();
        let host_name = display_name(&host);
        let mut participants = vec![RoomParticipant {
            bot_id: host.id.clone(),
            name: host_name.clone(),
            status: ParticipantStatus::Member,
            invited_by: None,
            invited_at: now,
            joined_at: Some(now),
            left_at: None,
            left_reason: None,
        }];
        for (bot_id, name) in &invited {
            participants.push(RoomParticipant::invited(
                bot_id.clone(),
                name.clone(),
                Some(host.id.clone()),
                now,
            ));
        }
        self.workspace
            .set_chat_participants(&chat_id, &participants)
            .map_err(failed)?;
        self.workspace.rename_chat(&chat_id, &title).map_err(failed)?;
        if !p.brief.trim().is_empty() {
            let _ = self
                .workspace
                .set_chat_summary(&chat_id, Some(p.brief.trim()));
        }
        let mut room = self
            .workspace
            .chat(&chat_id)
            .map_err(failed)?
            .ok_or_else(|| refused(format!("no such room: {chat_id}")))?;
        room.participants = participants;
        let mut invited_turns = Vec::new();
        for (bot_id, name) in &invited {
            self.room_audit(&chat_id, &format!("{host_name} invited {name}"));
            let bot = self
                .workspace
                .bot(bot_id)
                .map_err(failed)?
                .ok_or_else(|| refused(format!("no such bot: {bot_id}")))?;
            if let Some(turn_id) = self.wake_invited(&room, &bot, &host_name)? {
                invited_turns.push(turn_id);
            }
        }
        let collaboration = collaboration_value(&room, true, outcome_mode, None, "");
        tracing::info!(chat = %chat_id, host = %host.id, members = invited.len(),
            "a compatibility StartCollaboration opened a room");
        RpcReply::value(&json!({
            "id": legacy_collaboration_id(&chat_id),
            "chatId": chat_id,
            "collaboration": collaboration,
            "invited": invited_turns,
        }))
    }

    /// `CollaborationSay` compatibility alias: write the sender's note once in
    /// the room and wake the named participant there.
    pub(super) fn collaboration_say(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            collaboration_id: Option<String>,
            to: String,
            #[serde(default)]
            text: String,
            #[serde(default)]
            expects_reply: bool,
            #[serde(default)]
            reply: bool,
            #[serde(default)]
            expectation_id: Option<String>,
            #[serde(default)]
            from_chat_id: Option<String>,
            #[serde(default)]
            from_bot_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        if p.expects_reply && p.reply {
            return Err(RpcError::BadParams(
                "a reply answers a wait; it cannot also ask for one (put `expectsReply` on the \
                 question)"
                    .into(),
            ));
        }
        if p.expectation_id.is_some() && !p.reply {
            return Err(RpcError::BadParams(
                "`expectationId` names the wait an answer closes: pass `reply: true` with it"
                    .into(),
            ));
        }
        let body = p.text.trim().to_string();
        let caller_chat = self.legacy_collaboration_caller(p.from_chat_id.as_deref())?;
        self.check_legacy_room_id(p.collaboration_id.as_deref(), &caller_chat)?;
        let chat = self
            .workspace
            .chat(&caller_chat)
            .map_err(failed)?
            .ok_or_else(|| refused(format!("no such room: {caller_chat}")))?;
        if chat.archived {
            return Err(refused(format!("room \"{}\" is archived", caller_chat)));
        }
        if chat.device_id != self.doc_host.device_id() {
            return Err(refused(format!(
                "room {} is hosted on {}, not this device",
                chat.id, chat.device_id
            )));
        }
        if let Some(decider) = self.doc_host.room_decider()
            && decider.is_paused(&chat.id)
        {
            return Err(refused(format!(
                "The room \"{}\" paused after consecutive bot messages without the person. It wakes \
                 again when they write in it.",
                chat.title.as_deref().unwrap_or(&chat.id)
            )));
        }
        let sender = self.bot_for_room_call(&chat, Some(&caller_chat), p.from_bot_id.as_deref())?;
        let mut participants = chat.effective_participants();
        if !participants
            .iter()
            .any(|p| p.bot_id == sender.id && p.is_active())
        {
            return Err(refused(format!(
                "{} is not in this room",
                display_name(&sender)
            )));
        }
        let mut joined_name = None;
        if let Some(participant) = participants.iter_mut().find(|p| p.bot_id == sender.id)
            && participant.join(chrono::Utc::now())
        {
            joined_name = Some(zeron_proto::room::participant_name(participant).to_string());
        }
        if let Some(name) = joined_name {
            self.workspace
                .set_chat_participants(&chat.id, &participants)
                .map_err(failed)?;
            self.room_audit(&chat.id, &format!("{name} joined the room"));
        }
        let to = p.to.trim();
        if to.is_empty() {
            return Err(RpcError::BadParams(
                "name the participant this message is for".into(),
            ));
        }
        let key = to.trim_start_matches('@');
        let active: Vec<&RoomParticipant> =
            participants.iter().filter(|p| p.is_active()).collect();
        let resolved = if let Some(p) = active.iter().find(|p| p.bot_id == key) {
            Ok((
                p.bot_id.clone(),
                zeron_proto::room::participant_name(p).to_string(),
            ))
        } else {
            let matches: Vec<&&RoomParticipant> = active
                .iter()
                .filter(|p| p.bot_id.starts_with(key))
                .collect();
            match matches.as_slice() {
                [one] => Ok((
                    one.bot_id.clone(),
                    zeron_proto::room::participant_name(one).to_string(),
                )),
                [_first, ..] => Err(RpcError::BadParams(format!(
                    "{key} fits {} members: {} — name one by its full id",
                    matches.len(),
                    matches
                        .iter()
                        .map(|p| p.bot_id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))),
                [] => {
                    let named: Vec<&RoomParticipant> = active
                        .iter()
                        .filter(|p| {
                            zeron_proto::room::participant_name(p).eq_ignore_ascii_case(key)
                        })
                        .copied()
                        .collect();
                    match named.as_slice() {
                        [one] => Ok((
                            one.bot_id.clone(),
                            zeron_proto::room::participant_name(one).to_string(),
                        )),
                        [] => Err(refused(format!(
                            "no member of this room is called {key}: it has {}",
                            active
                                .iter()
                                .map(|p| p.bot_id.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))),
                        _ => Err(RpcError::BadParams(format!(
                            "{key} fits {} members: {} — name one by its id",
                            named.len(),
                            named
                                .iter()
                                .map(|p| p.bot_id.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))),
                    }
                }
            }
        }?;
        let (target_id, target_name) = resolved;
        if target_id == sender.id {
            return Err(RpcError::Failed(
                "a room message is for another participant, not yourself".into(),
            ));
        }
        let Some(turns) = self.doc_host.bot_turns() else {
            return Err(refused("the turn queue is not wired here"));
        };
        let expectations = self.doc_host.reply_expectations();
        if p.expects_reply && expectations.is_none() {
            return Err(refused(
                "the reply-expectation ledger is not wired here: this turn cannot ask for an answer",
            ));
        }
        let waiting = if p.reply {
            self.collaboration_reply_wait(
                p.expectation_id.as_deref(),
                &sender.id,
                &target_id,
                &chat.id,
            )?
        } else {
            None
        };
        let expectation_id = if p.expects_reply {
            expectations.as_ref().map(|store| store.next_id())
        } else {
            None
        };
        let trimmed = body.trim();
        let message_id = format!("room-msg-{}", crate::new_id());
        if !trimmed.is_empty() && !self.write_legacy_room_note(&chat, &sender, &message_id, trimmed)? {
            return RpcReply::value(&json!({
                "messageId": message_id,
                "chatId": chat.id,
                "botId": sender.id,
                "botName": display_name(&sender),
                "botTurns": self
                    .doc_host
                    .room_decider()
                    .map(|d| d.consecutive_bot_turns(&chat.id))
                    .unwrap_or(0),
                "turnBudget": DEFAULT_CONSECUTIVE_BOT_LIMIT,
                "mentions": [],
                "unresolved": [],
                "suppressed": "duplicate",
            }));
        }
        let turn = turns.enqueue(NewTurn {
            bot_id: target_id.clone(),
            chat_id: chat.id.clone(),
            label: zeron_proto::TurnLabel::Room {
                chat: chat.title.clone(),
            },
            body: trimmed.to_string(),
            reply_to: None,
            expectation_id: expectation_id.clone(),
        });
        if let (Some(store), Some(id)) = (expectations.as_ref(), expectation_id.as_ref())
            && let Err(error) = store.create_with_id(
                id.clone(),
                crate::reply_expectations::NewExpectation {
                    sender_bot_id: sender.id.clone(),
                    sender_chat_id: chat.id.clone(),
                    recipient_bot_id: target_id.clone(),
                    recipient_chat_id: chat.id.clone(),
                    message_turn_id: turn.id.clone(),
                    subject: turn.body.clone(),
                },
                chrono::Utc::now(),
            )
        {
            return Err(RpcError::Failed(error));
        }
        let mut answered = None;
        let mut already_closed = false;
        if let (Some(store), Some(wait)) = (expectations.as_ref(), waiting.as_ref()) {
            match store.close(
                &wait.id,
                zeron_proto::reply_expectation::ReplyResolution::Answered,
                None,
                Some(turn.id.clone()),
                chrono::Utc::now(),
            ) {
                Ok(outcome) => {
                    already_closed = !outcome.changed();
                    answered = Some(wait.id.clone());
                }
                Err(error) => return Err(RpcError::Failed(error)),
            }
        }
        RpcReply::value(&json!({
            "turnId": turn.id,
            "chatId": chat.id,
            "botId": target_id,
            "botName": target_name,
            "messageId": message_id,
            "botTurns": self
                .doc_host
                .room_decider()
                .map(|d| d.consecutive_bot_turns(&chat.id))
                .unwrap_or(0),
            "turnBudget": DEFAULT_CONSECUTIVE_BOT_LIMIT,
            "expectationId": expectation_id,
            "expectationClosed": answered,
            "alreadyClosed": already_closed,
        }))
    }

    /// Write a compatibility note once in the room unless its run already wrote
    /// the same last utterance. Returns `false` when the verbatim duplicate
    /// guard suppresses it.
    fn write_legacy_room_note(
        &self,
        room: &Chat,
        sender: &zeron_proto::Bot,
        message_id: &str,
        text: &str,
    ) -> Result<bool, RpcError> {
        let handle = self.doc_host.open(&room.id).map_err(failed)?;
        let already = handle.doc().read_entries_shared().is_ok_and(|entries| {
            entries.iter().rev().find(|entry| {
                entry.role == zeron_doc::MessageRole::Assistant
            }).is_some_and(|entry| {
                entry.speaker_bot_id.as_deref() == Some(sender.id.as_str())
                    && entry.parts.iter().any(|part| {
                        matches!(part, zeron_doc::MessagePart::Text { text: said, .. }
                            if said.trim() == text)
                    })
            })
        });
        if already {
            return Ok(true);
        }
        if let Some(decider) = self.doc_host.room_decider()
            && !decider.allow_bot_speech(&room.id, &sender.id, message_id, text)
        {
            return Ok(false);
        }
        let entry = zeron_doc::SessionMessageEntry {
            answers: None,
            speaker_bot_id: Some(sender.id.clone()),
            reply_to: None,
            id: message_id.to_string(),
            role: zeron_doc::MessageRole::Assistant,
            parts: vec![zeron_doc::MessagePart::Text {
                id: format!("{message_id}-text"),
                text: text.to_string(),
            }],
            created_at: chrono::Utc::now().timestamp_millis(),
            device_id: self.doc_host.device_id().to_owned(),
            status: Some(zeron_doc::MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        };
        handle
            .doc()
            .push_message(&entry)
            .map_err(|error| RpcError::Failed(format!("room message could not be written: {error}")))?;
        handle.publish_messages();
        self.workspace.note_message(&room.id, text);
        crate::unread::note_unread(&self.doc_host, &self.workspace, &room.id);
        Ok(true)
    }

    /// `DeclineCollaboration` compatibility alias: the invited member leaves
    /// the room; no host conversation is woken and nothing is copied.
    pub(super) fn decline_collaboration(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            collaboration_id: Option<String>,
            #[serde(default)]
            reason: String,
            #[serde(default)]
            from_chat_id: Option<String>,
            #[serde(default)]
            from_bot_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let caller_chat = self.legacy_collaboration_caller(p.from_chat_id.as_deref())?;
        self.check_legacy_room_id(p.collaboration_id.as_deref(), &caller_chat)?;
        let chat = self
            .workspace
            .chat(&caller_chat)
            .map_err(failed)?
            .ok_or_else(|| refused(format!("no such room: {caller_chat}")))?;
        if chat.archived {
            return Err(refused(format!("room \"{}\" is archived", caller_chat)));
        }
        let bot = self.bot_for_room_call(&chat, Some(&caller_chat), p.from_bot_id.as_deref())?;
        let mut participants = chat.effective_participants();
        let Some(index) = participants.iter().position(|p| p.bot_id == bot.id) else {
            return Err(refused(format!(
                "{} is not in this room",
                display_name(&bot)
            )));
        };
        if participants[index].status != ParticipantStatus::Invited {
            return Err(RpcError::Failed(format!(
                "{} is already {} this room",
                zeron_proto::room::participant_name(&participants[index]),
                participants[index].status.as_str()
            )));
        }
        participants[index].leave(chrono::Utc::now(), Some(&p.reason));
        let name = zeron_proto::room::participant_name(&participants[index]).to_string();
        self.workspace
            .set_chat_participants(&chat.id, &participants)
            .map_err(failed)?;
        if let Some(turns) = self.doc_host.bot_turns() {
            turns.drop_for_chat_bot(&chat.id, &bot.id);
        }
        if let Some(decider) = self.doc_host.room_decider() {
            decider.clear_actor(&chat.id, &bot.id);
        }
        self.doc_host.clear_room_speaker_if(&chat.id, &bot.id);
        let mut note = format!("{name} declined the invitation");
        if !p.reason.trim().is_empty() {
            note.push_str(&format!(" — {}", p.reason.trim()));
        }
        self.room_audit(&chat.id, &note);
        let mut updated = chat.clone();
        updated.participants = participants.clone();
        RpcReply::value(&json!({
            "collaboration": collaboration_value(&updated, true, OutcomeMode::Input, None, ""),
            "hostTold": null,
            "participant": participants[index],
        }))
    }

    /// `CloseCollaboration {collaborationId?, reason?}` compatibility alias:
    /// the host archives the room. Nothing is copied to another chat.
    pub(super) fn close_collaboration(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            collaboration_id: Option<String>,
            #[serde(default)]
            reason: String,
            #[serde(default)]
            from_chat_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let caller_chat = self.legacy_collaboration_caller(p.from_chat_id.as_deref())?;
        self.check_legacy_room_id(p.collaboration_id.as_deref(), &caller_chat)?;
        let chat = self
            .workspace
            .chat(&caller_chat)
            .map_err(failed)?
            .ok_or_else(|| refused(format!("no such room: {caller_chat}")))?;
        if chat.archived {
            return Err(refused(format!("room \"{}\" is archived", caller_chat)));
        }
        let host = chat
            .bot_id
            .clone()
            .or_else(|| {
                chat.effective_participants()
                    .into_iter()
                    .find(|p| p.status == ParticipantStatus::Member)
                    .map(|p| p.bot_id)
            })
            .unwrap_or_default();
        let closer = match zeron_rpc::caller() {
            zeron_rpc::Caller::Agent { .. } => self
                .bot_for_room_call(&chat, Some(&caller_chat), None)
                .map(|bot| bot.id)
                .unwrap_or_default(),
            _ => host.clone(),
        };
        if !host.is_empty() && closer != host {
            return Err(refused(format!(
                "Only the host ({host}) closes this room"
            )));
        }
        self.workspace
            .set_chat_archived(&chat.id, true)
            .map_err(failed)?;
        let mut note = "closed the room".to_string();
        if !p.reason.trim().is_empty() {
            note.push_str(&format!(" — {}", p.reason.trim()));
        }
        let closer_name = self
            .workspace
            .bot(&closer)
            .map_err(failed)?
            .map(|bot| display_name(&bot))
            .unwrap_or_else(|| closer.clone());
        self.room_audit(&chat.id, &format!("{closer_name} {note}"));
        let mut updated = chat;
        updated.archived = true;
        let collaboration = collaboration_value(
            &updated,
            false,
            OutcomeMode::Input,
            Some(&closer),
            &p.reason,
        );
        RpcReply::value(&json!({ "collaboration": collaboration, "hostTold": false }))
    }

    /// `ListCollaborations {botId?, chatId?, openOnly?}` compatibility alias:
    /// reads explicit rooms back in the old collaboration row shape.
    pub(super) fn list_collaborations(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            bot_id: Option<String>,
            #[serde(default)]
            chat_id: Option<String>,
            #[serde(default)]
            open_only: bool,
        }
        let p: Params = super::parse_params(params)?;
        let mut chats = self.workspace.read_chats().map_err(failed)?;
        if let Some(chat_id) = p.chat_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
            chats.retain(|chat| chat.id == chat_id);
        }
        let rows: Vec<Value> = chats
            .into_iter()
            .filter(|chat| {
                chat.parent_chat_id.is_none()
                    && chat.child_kind.is_none()
                    && chat.is_explicit_room()
                    // A collaboration was a shared room: a one-bot chat is an
                    // ordinary bot room and not part of the old row shape.
                    && chat.participants.len() > 1
            })
            .filter(|chat| !p.open_only || !chat.archived)
            .filter(|chat| {
                p.bot_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .is_none_or(|bot_id| {
                        chat.effective_participants()
                            .iter()
                            .any(|participant| participant.bot_id == bot_id)
                    })
            })
            .map(|chat| {
                let open = !chat.archived;
                collaboration_value(&chat, open, OutcomeMode::Input, None, "")
            })
            .collect();
        RpcReply::value(&json!({ "collaborations": rows }))
    }
}
