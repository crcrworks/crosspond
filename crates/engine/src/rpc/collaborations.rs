//! Collaboration threads (issue #159): the RPC surface of a shared transcript a
//! host bot invited other bots into.
//!
//! Opening one is a bot's own act, so it happens where a bot's authority lives
//! — its conversation — and the thread is a chat of that conversation's device
//! and project. Speaking in one is the thread's act: only the chat that *is*
//! the collaboration may address it, and the voice is the member whose turn the
//! queue stamped ([`crate::collaborations::CollaborationStore::set_speaker`]),
//! never a name the caller sends.
//!
//! Every write goes through the same pieces the rest of the engine already
//! trusts: the chat row is the workspace's, the transcript is the doc host's,
//! the wake is the turn queue's, and the membership is the collaboration
//! ledger's. There is no relay and nothing is copied: a bot writes into the
//! shared transcript and the queue wakes exactly the one bot the turn names.

use serde_json::{Value, json};
use zeron_proto::collaboration::{Member, MemberStatus, OutcomeMode};
use zeron_proto::{ParticipantStatus, RoomParticipant};
use zeron_rpc::RpcError;

use super::{EngineRpc, RpcReply, bots::display_name};
use crate::collaborations::{Budget, CollaborationStore, NewCollaboration};

/// Refuse a call to a collaboration thread with a reason the model can act on.
fn refused(message: impl Into<String>) -> RpcError {
    RpcError::Failed(message.into())
}

fn failed(error: crate::EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}

impl EngineRpc {
    fn collaboration_store(&self) -> Result<CollaborationStore, RpcError> {
        self.doc_host
            .collaborations()
            .ok_or_else(|| refused("the collaboration ledger is not wired here"))
    }

    /// The chat a call speaks from: what the agent's server names (the engine
    /// vouches for it), else the `fromChatId` a local app sends.
    fn collaboration_caller(
        &self,
        from_chat: Option<&str>,
    ) -> Result<String, RpcError> {
        match zeron_rpc::caller() {
            zeron_rpc::Caller::Agent { chat: Some(chat) } => Ok(chat),
            zeron_rpc::Caller::Agent { chat: None } => Err(refused(
                "Only an agent running in a Crosspond chat speaks in a collaboration",
            )),
            _ => from_chat
                .map(str::to_owned)
                .ok_or_else(|| RpcError::BadParams("fromChatId names the calling chat".into())),
        }
    }

    /// The open collaboration whose *chat* the given chat is.
    fn collaboration_here(
        &self,
        store: &CollaborationStore,
        chat_id: &str,
    ) -> Result<zeron_proto::Collaboration, RpcError> {
        let row = store
            .by_chat(chat_id)
            .ok_or_else(|| refused(format!("chat {chat_id} is not a collaboration thread")))?;
        if !row.is_open() {
            return Err(refused(format!(
                "collaboration \"{}\" is closed",
                row.title
            )));
        }
        Ok(row)
    }

    /// `StartCollaboration {title, brief?, members, outcomeMode?, fromChatId?}`
    /// → `{id, chatId, collaboration, invited}`: a host bot opens a shared
    /// thread and invites other bots into it.
    ///
    /// Called from the host's own conversation, like `create_thread`: the new
    /// chat is that conversation's child, on its device and in its project, so
    /// the person's thread list shows where it came from. Each invited member
    /// gets one `[invitation from …]` turn in the shared chat; registering
    /// takes the turn, declining says so.
    ///
    /// `outcomeMode` is the host's declaration of what the outcome is for
    /// (issue #303): `input` (the default) wakes the host to integrate it, and
    /// `passthrough` makes the close itself the person-facing answer. Only the
    /// opener can know which, so it is declared here and never changed later.
    pub(super) fn start_collaboration(
        &self,
        params: Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            title: String,
            #[serde(default)]
            brief: String,
            /// `(bot?, botId?, name?)` — resolved like `message_bot` names a
            /// bot, so a model may name one by id or by the name it read.
            members: Vec<MemberArg>,
            /// `input` | `passthrough` (issue #303); absent means `input`.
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
            return Err(RpcError::BadParams("a collaboration needs a title".into()));
        }
        if p.members.is_empty() {
            return Err(RpcError::BadParams(
                "a collaboration needs at least one member to invite".into(),
            ));
        }
        // Issue #303: the outcome's role is the host's own declaration, read
        // here, once. An unknown mode is refused rather than read as the
        // default, which would silently give the host a turn it did not want.
        let outcome_mode = match p.outcome_mode.as_deref().map(str::trim) {
            None | Some("") => OutcomeMode::Input,
            Some(mode) => OutcomeMode::parse(mode).ok_or_else(|| {
                RpcError::BadParams(format!(
                    "`outcomeMode` is `input` or `passthrough`, not {mode:?}"
                ))
            })?,
        };
        let host_chat_id = self.collaboration_caller(p.from_chat_id.as_deref())?;
        let host_chat = self
            .workspace
            .chat(&host_chat_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .ok_or_else(|| refused(format!("no such chat: {host_chat_id}")))?;
        let host = self.bot_of_conversation(&host_chat_id)?;
        if host_chat.archived {
            return Err(refused(format!(
                "{}'s conversation is archived: it starts nothing",
                host.id
            )));
        }
        let store = self.collaboration_store()?;
        let Some(turns) = self.doc_host.bot_turns() else {
            return Err(refused("the turn queue is not wired here"));
        };
        // Members are resolved and checked before the thread exists: a thread
        // opened with half its guests would be a transcript nobody joined.
        let mut invited: Vec<(String, String)> = Vec::new();
        for member in &p.members {
            let bot = self.resolve_bot(
                member.bot.as_deref(),
                member.bot_id.as_deref(),
                member.name.as_deref(),
            )?;
            if bot.id == host.id {
                continue; // the host is a member by construction
            }
            if bot.is_archived() {
                return Err(refused(format!(
                    "bot {} is archived: it takes no turns",
                    bot.id
                )));
            }
            // Where the invitation reaches it: the shared thread's own turns
            // are delivered here, so the member has to be a bot this device
            // runs. Nothing is made on its behalf — issue #425, Phase 3: a
            // collaboration is not a reason to open a chat the person reads,
            // and it needs none of the bot's (`conversation_chat_id` gone or
            // archived is fine).
            if bot.device_id != self.doc_host.device_id() {
                return Err(refused(format!(
                    "bot {} runs on {} — its turns are not delivered here",
                    bot.id, bot.device_id
                )));
            }
            if invited.iter().any(|(id, _)| id == &bot.id) {
                continue; // invited once, however many times it was named
            }
            invited.push((bot.id.clone(), display_name(&bot)));
        }
        if invited.is_empty() {
            return Err(RpcError::BadParams(
                "a collaboration needs a member other than you".into(),
            ));
        }
        let id = store.next_id();
        let chat_id = crate::new_id();
        // Compatibility map for the old `StartCollaboration` call (issue #917,
        // Unit 6): it creates an ordinary top-level room with the host's
        // device, project and folder, keeping the host conversation as
        // provenance, and adds the host/invited bots as room participants.
        // The legacy collaboration ledger row stays beside it for the old
        // outcome/turn-budget options until Unit 9 retires that path.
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
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        self.workspace
            .set_chat_created_by(&chat_id, Some(&host_chat_id))
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        self.workspace
            .set_chat_bot_as(
                &chat_id,
                &host.id,
                zeron_proto::BotChatKind::Chat,
            )
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        // A new collaboration is an ordinary explicit room (issue #917,
        // Unit 2): its host and invited bots are participants, so its single
        // transcript and in-room outcome replace the old host-chat transfer.
        let now = chrono::Utc::now();
        let mut participants = vec![RoomParticipant {
            bot_id: host.id.clone(),
            name: display_name(&host),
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
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        self.workspace
            .rename_chat(&chat_id, &title)
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        if !p.brief.trim().is_empty() {
            let _ = self.workspace.set_chat_summary(&chat_id, Some(p.brief.trim()));
        }
        let row = store.open_thread(
            &id,
            NewCollaboration {
                chat_id: chat_id.clone(),
                host_bot_id: host.id.clone(),
                host_chat_id: host_chat_id.clone(),
                title: title.clone(),
                brief: p.brief.clone(),
                invited: invited.clone(),
                outcome_mode,
            },
        );
        store.name_host(&id, &display_name(&host));
        let host_name = display_name(&host);
        let brief = if p.brief.trim().is_empty() {
            format!("{host_name} opened this thread to work on \"{title}\" with you.")
        } else {
            format!("{host_name} opened this thread to work on \"{title}\".\n\n{}", p.brief.trim())
        };
        let mut invited_turns = Vec::new();
        for (bot_id, name) in &invited {
            self.room_audit(&chat_id, &format!("{host_name} invited {name}"));
            let turn = turns.enqueue(crate::bot_turns::NewTurn {
                bot_id: bot_id.clone(),
                chat_id: chat_id.clone(),
                label: zeron_proto::TurnLabel::Invitation {
                    from: host_name.clone(),
                },
                body: format!(
                    "{brief}\n\nTake the turn to join, or decline with `collaboration_decline` \
                     and say why."
                ),
                reply_to: None,
                expectation_id: None,
            });
            invited_turns.push(turn.id);
        }
        tracing::info!(collaboration = %row.id, chat = %chat_id, host = %host.id,
            members = invited.len(), "a collaboration thread opened");
        RpcReply::value(&json!({
            "id": row.id,
            "chatId": chat_id,
            "collaboration": row,
            "invited": invited_turns,
        }))
    }

    /// `CollaborationSay {collaborationId?, to, text?, reply?, expectsReply?,
    /// expectationId?}` → `{turnId, chatId, botId, botTurns, turnBudget,
    /// expectationId?, expectationClosed?, alreadyClosed?}`: one member hands the
    /// thread's turn to another.
    ///
    /// Only the chat that is the collaboration speaks here, and it speaks as
    /// the member whose turn the queue stamped — a call cannot claim another
    /// bot's name. A turn wakes exactly one addressee, which is the structural
    /// reason two bots cannot talk past each other: an unaddressed message does
    /// not exist.
    ///
    /// What the sender *said* is its run's final text, which the segment writer
    /// already put in the shared transcript under its `speakerBotId` (issue
    /// #254): this call is the hand-off, so `text` is optional and normally
    /// absent, and an addressed turn with no words under its label is read by
    /// the addressee as "the member above handed you the turn". Passing `text`
    /// is for a short note that has to travel as addressed words inside the
    /// turn.
    ///
    /// A turn can also ask for an answer or give one (ADR 0027 inside a thread,
    /// issue #159): `message_bot` writes into a bot's own conversation, which is
    /// exactly the crossing a collaboration exists to avoid, so the expectation
    /// travels with the addressed turn instead. Both sides of a row carry this
    /// chat and the pair of bot ids is what names it.
    pub(super) fn collaboration_say(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(default)]
            collaboration_id: Option<String>,
            /// The member to address: id, unique prefix, or exact name.
            to: String,
            /// A short addressed note, when the turn needs one: the sender's
            /// words are normally its own final text, not this.
            #[serde(default)]
            text: String,
            /// This turn asks the addressee for an answer: the wait becomes a
            /// durable row the person sees.
            #[serde(default)]
            expects_reply: bool,
            /// This turn is the answer to a `[reply requested: …]` the
            /// addressee sent: it closes that wait.
            #[serde(default)]
            reply: bool,
            /// The wait `reply` closes, when the caller knows its id.
            #[serde(default)]
            expectation_id: Option<String>,
            #[serde(default)]
            from_chat_id: Option<String>,
            /// Local app alias for the bot speaking in a migrated room.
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
        // No text is required (issue #254): the sender's words are its turn's
        // final message, and this call is the hand-off. `text` is the short
        // addressed note for the case that needs one.
        let body = p.text.trim().to_string();
        let caller_chat = self.collaboration_caller(p.from_chat_id.as_deref())?;
        let store = self.collaboration_store()?;
        let row = self.collaboration_here(&store, &caller_chat)?;
        if let Some(id) = p.collaboration_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
            let named = store
                .resolve(id)
                .map_err(RpcError::BadParams)?
                .ok_or_else(|| refused(format!("no such collaboration: {id}")))?;
            if named.id != row.id {
                return Err(refused(format!(
                    "this chat is collaboration {}; {id} is a different thread",
                    row.id
                )));
            }
        }
        if store.is_migrated_chat(&row.chat_id) {
            return self.collaboration_say_in_room(
                &row,
                &p.to,
                &body,
                p.expects_reply,
                p.reply,
                p.expectation_id.as_deref(),
                &caller_chat,
                p.from_bot_id.as_deref(),
            );
        }
        let Some(sender_id) = row.speaker_bot_id.clone() else {
            return Err(refused(
                "Nobody's turn is open in this thread yet: take your invitation first",
            ));
        };
        let sender = self
            .workspace
            .bot(&sender_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .ok_or_else(|| refused(format!("no such bot: {sender_id}")))?;
        if !row.speaks(&sender_id) {
            return Err(refused(format!(
                "{} is not in this collaboration",
                display_name(&sender)
            )));
        }
        let to = p.to.trim();
        if to.is_empty() {
            return Err(RpcError::BadParams(
                "name the member this turn is for".into(),
            ));
        }
        let (target_id, target_name) = self.resolve_collaboration_member(&row, to)?;
        if target_id == sender_id {
            return Err(RpcError::Failed(
                "a collaboration turn is for another member, not yourself".into(),
            ));
        }
        // The breaker is checked before anything is queued: a thread past its
        // budget pauses, the host is told once in its own conversation, and
        // this turn is refused rather than silently dropped.
        if crate::collaborations::budget(&row) == Budget::Refused {
            self.pause_collaboration_if_new(&store, &row);
            return Err(refused(format!(
                "The collaboration \"{}\" paused after {} bot turns without the person. It wakes \
                 again when they write in it; tell them what is finished and what is left, in your \
                 own conversation.",
                row.title, row.bot_turns
            )));
        }
        // Speaking is what joins a guest to the thread: an invitation the bot
        // never answered leaves it invited (and readable as such).
        store.accept(&row.id, &sender_id);
        // Keep an explicit room's participant rows agreeing with the legacy
        // ledger (issue #917, Unit 3): a guest joins by speaking, and a left or
        // kicked target is no longer addressable.
        if let Some(chat) = self
            .workspace
            .chat(&row.chat_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            && !chat.participants.is_empty()
        {
            let mut participants = chat.participants;
            let mut joined_name = None;
            if let Some(participant) = participants.iter_mut().find(|p| p.bot_id == sender_id)
                && participant.join(chrono::Utc::now())
            {
                joined_name =
                    Some(zeron_proto::room::participant_name(participant).to_string());
            }
            if let Some(name) = joined_name {
                self.workspace
                    .set_chat_participants(&row.chat_id, &participants)
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                self.room_audit(&row.chat_id, &format!("{name} joined the room"));
            }
            if !participants
                .iter()
                .any(|p| p.bot_id == target_id && p.is_active())
            {
                return Err(refused(format!(
                    "{target_name} is no longer a participant of this room"
                )));
            }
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
        // The wait this turn answers is settled before anything is queued, so a
        // stale or ambiguous id refuses the turn whole: a turn that closed the
        // wrong row would be worse than one not delivered.
        let waiting = if p.reply {
            self.collaboration_reply_wait(
                p.expectation_id.as_deref(),
                &sender.id,
                &target_id,
                &row.chat_id,
            )?
        } else {
            None
        };
        let expectation_id = if p.expects_reply {
            expectations.as_ref().map(|store| store.next_id())
        } else {
            None
        };
        let counted = store
            .record_bot_turn(&row.id)
            .ok_or_else(|| refused(format!("no such collaboration: {}", row.id)))?;
        let turn = turns.enqueue(crate::bot_turns::NewTurn {
            bot_id: target_id.clone(),
            chat_id: row.chat_id.clone(),
            label: zeron_proto::TurnLabel::Collaboration {
                from: display_name(&sender),
            },
            body,
            reply_to: None,
            expectation_id: expectation_id.clone(),
        });
        if let (Some(store), Some(id)) = (expectations.as_ref(), expectation_id.as_ref()) {
            if let Err(error) = store.create_with_id(
                id.clone(),
                crate::reply_expectations::NewExpectation {
                    sender_bot_id: sender.id.clone(),
                    sender_chat_id: row.chat_id.clone(),
                    recipient_bot_id: target_id.clone(),
                    recipient_chat_id: row.chat_id.clone(),
                    message_turn_id: turn.id.clone(),
                    subject: turn.body.clone(),
                },
                chrono::Utc::now(),
            ) {
                return Err(RpcError::Failed(error));
            }
        }
        // Answering closes the wait once; a second answer to the same row is
        // harmless and says so rather than rewriting it.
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
        tracing::info!(collaboration = %row.id, turn = %turn.id, from = %sender_id,
            to = %target_id, "a collaboration turn was addressed");
        RpcReply::value(&json!({
            "turnId": turn.id,
            "chatId": row.chat_id,
            "botId": target_id,
            "botName": target_name,
            "botTurns": counted.bot_turns,
            "turnBudget": counted.turn_budget,
            "expectationId": expectation_id,
            "expectationClosed": answered,
            "alreadyClosed": already_closed,
        }))
    }

    /// `DeclineCollaboration {collaborationId?, reason?}` → `{collaboration,
    /// hostTold}`: an invited member says it will not join, and the host reads
    /// that as a turn rather than as silence.
    pub(super) fn decline_collaboration(
        &self,
        params: Value,
    ) -> Result<RpcReply, RpcError> {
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
        let caller_chat = self.collaboration_caller(p.from_chat_id.as_deref())?;
        let store = self.collaboration_store()?;
        let row = self.collaboration_here(&store, &caller_chat)?;
        if let Some(id) = p.collaboration_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
            let named = store
                .resolve(id)
                .map_err(RpcError::BadParams)?
                .ok_or_else(|| refused(format!("no such collaboration: {id}")))?;
            if named.id != row.id {
                return Err(refused(format!(
                    "this chat is collaboration {}; {id} is a different thread",
                    row.id
                )));
            }
        }
        if store.is_migrated_chat(&row.chat_id) {
            return self.collaboration_decline_in_room(
                &row,
                &p.reason,
                &caller_chat,
                p.from_bot_id.as_deref(),
            );
        }
        let speaker = match row.speaker_bot_id.clone() {
            Some(speaker) => speaker,
            None => {
                return Err(refused(
                    "Nobody's turn is open in this thread: decline the invitation you were given",
                ));
            }
        };
        let Some(mine) = row.member(&speaker) else {
            return Err(refused(format!("{speaker} is not in this collaboration")));
        };
        if mine.status != MemberStatus::Invited {
            return Err(RpcError::Failed(format!(
                "{} is already {} this thread",
                mine.name,
                mine.status.as_str()
            )));
        }
        let declined = store
            .decline(&row.id, &speaker)
            .ok_or_else(|| refused("the invitation could not be declined"))?;
        let Some(turns) = self.doc_host.bot_turns() else {
            return Err(refused("the turn queue is not wired here"));
        };
        let name = declined
            .member(&speaker)
            .map(|member| member.name.clone())
            .unwrap_or_else(|| speaker.clone());
        if let Some(chat) = self
            .workspace
            .chat(&row.chat_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            && !chat.participants.is_empty()
        {
            let mut participants = chat.participants;
            if let Some(participant) = participants.iter_mut().find(|p| p.bot_id == speaker) {
                participant.leave(chrono::Utc::now(), Some(p.reason.trim()).filter(|r| !r.is_empty()));
            }
            self.workspace
                .set_chat_participants(&row.chat_id, &participants)
                .map_err(|error| RpcError::Failed(error.to_string()))?;
            let mut note = format!("{name} declined the invitation");
            if !p.reason.trim().is_empty() {
                note.push_str(&format!(" — {}", p.reason.trim()));
            }
            self.room_audit(&row.chat_id, &note);
        }
        let turn = turns.enqueue(crate::bot_turns::NewTurn {
            bot_id: declined.host_bot_id.clone(),
            chat_id: declined.chat_id.clone(),
            label: zeron_proto::TurnLabel::InviteDeclined { from: name },
            body: zeron_proto::collaboration::decline_body(&p.reason),
            reply_to: None,
            expectation_id: None,
        });
        tracing::info!(collaboration = %declined.id, bot = %speaker,
            "an invited bot declined a collaboration and its host is told");
        RpcReply::value(&json!({
            "collaboration": declined,
            "hostTold": turn.id,
        }))
    }

    /// `CollaborationSay` on a migrated collaboration is an alias of room
    /// speech (issue #917, Unit 3): one shared transcript, the `to` member is
    /// woken in that same room, and the ledger is not touched.
    #[allow(clippy::too_many_arguments)]
    fn collaboration_say_in_room(
        &self,
        row: &zeron_proto::Collaboration,
        to: &str,
        body: &str,
        expects_reply: bool,
        reply: bool,
        expectation_id: Option<&str>,
        caller_chat: &str,
        from_bot_id: Option<&str>,
    ) -> Result<RpcReply, RpcError> {
        let chat = self
            .workspace
            .chat(&row.chat_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .ok_or_else(|| refused(format!("no such room: {}", row.chat_id)))?;
        if chat.archived {
            return Err(refused(format!(
                "collaboration \"{}\" is closed",
                row.title
            )));
        }
        let sender = self.bot_for_room_call(&chat, Some(caller_chat), from_bot_id)?;
        let mut participants = chat.effective_participants();
        if !participants
            .iter()
            .any(|p| p.bot_id == sender.id && p.is_active())
        {
            return Err(refused(format!(
                "{} is not in this collaboration",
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
                .set_chat_participants(&row.chat_id, &participants)
                .map_err(|error| RpcError::Failed(error.to_string()))?;
            self.room_audit(&row.chat_id, &format!("{name} joined the room"));
        }
        let to = to.trim();
        if to.is_empty() {
            return Err(RpcError::BadParams(
                "name the member this turn is for".into(),
            ));
        }
        let key = to.trim_start_matches('@');
        let active: Vec<&RoomParticipant> = participants.iter().filter(|p| p.is_active()).collect();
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
                    let names: Vec<&str> = active
                        .iter()
                        .filter(|p| {
                            zeron_proto::room::participant_name(p).eq_ignore_ascii_case(key)
                        })
                        .map(|p| p.bot_id.as_str())
                        .collect();
                    match names.as_slice() {
                        [one] => {
                            let p = active
                                .iter()
                                .find(|p| p.bot_id == *one)
                                .expect("found member");
                            Ok((
                                p.bot_id.clone(),
                                zeron_proto::room::participant_name(p).to_string(),
                            ))
                        }
                        [] => Err(refused(format!(
                            "no member of this collaboration is called {key}: it has {}",
                            active
                                .iter()
                                .map(|p| p.bot_id.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))),
                        _ => Err(RpcError::BadParams(format!(
                            "{key} fits {} members: {} — name one by its id",
                            names.len(),
                            names.join(", ")
                        ))),
                    }
                }
            }
        }?;
        let (target_id, target_name) = resolved;
        if target_id == sender.id {
            return Err(RpcError::Failed(
                "a collaboration turn is for another member, not yourself".into(),
            ));
        }
        let Some(turns) = self.doc_host.bot_turns() else {
            return Err(refused("the turn queue is not wired here"));
        };
        let expectations = self.doc_host.reply_expectations();
        if expects_reply && expectations.is_none() {
            return Err(refused(
                "the reply-expectation ledger is not wired here: this turn cannot ask for an answer",
            ));
        }
        let waiting = if reply {
            self.collaboration_reply_wait(expectation_id, &sender.id, &target_id, &row.chat_id)?
        } else {
            None
        };
        let expectation_id = if expects_reply {
            expectations.as_ref().map(|store| store.next_id())
        } else {
            None
        };
        // What the sender said is written once in the room, unless its run
        // already wrote exactly that as its last utterance (the hand-off form).
        let trimmed = body.trim();
        let message_id = format!("room-msg-{}", crate::new_id());
        if !trimmed.is_empty() {
            let handle = self.doc_host.open(&row.chat_id).map_err(failed)?;
            let already = handle.doc().read_entries_shared().is_ok_and(|entries| {
                entries
                    .iter()
                    .rev()
                    .find(|entry| entry.role == zeron_doc::MessageRole::Assistant)
                    .is_some_and(|entry| {
                        entry.speaker_bot_id.as_deref() == Some(sender.id.as_str())
                            && entry.parts.iter().any(|part| {
                                matches!(part, zeron_doc::MessagePart::Text { text, .. } if text.trim() == trimmed)
                            })
                    })
            });
            if !already {
                let entry = zeron_doc::SessionMessageEntry {
                    answers: None,
                    speaker_bot_id: Some(sender.id.clone()),
                    reply_to: None,
                    id: message_id.clone(),
                    role: zeron_doc::MessageRole::Assistant,
                    parts: vec![zeron_doc::MessagePart::Text {
                        id: format!("{message_id}-text"),
                        text: trimmed.to_string(),
                    }],
                    created_at: chrono::Utc::now().timestamp_millis(),
                    device_id: self.doc_host.device_id().to_owned(),
                    status: Some(zeron_doc::MessageStatus::Complete),
                    continuation_of: None,
                    duration_ms: None,
                };
                handle.doc().push_message(&entry).map_err(|error| {
                    RpcError::Failed(format!("room message could not be written: {error}"))
                })?;
                handle.publish_messages();
                self.workspace.note_message(&row.chat_id, trimmed);
                crate::unread::note_unread(&self.doc_host, &self.workspace, &row.chat_id);
            }
        }
        let turn = turns.enqueue(crate::bot_turns::NewTurn {
            bot_id: target_id.clone(),
            chat_id: row.chat_id.clone(),
            label: zeron_proto::TurnLabel::Collaboration {
                from: display_name(&sender),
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
                    sender_chat_id: row.chat_id.clone(),
                    recipient_bot_id: target_id.clone(),
                    recipient_chat_id: row.chat_id.clone(),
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
            "chatId": row.chat_id,
            "botId": target_id,
            "botName": target_name,
            "messageId": message_id,
            "botTurns": row.bot_turns,
            "turnBudget": row.turn_budget,
            "expectationId": expectation_id,
            "expectationClosed": answered,
            "alreadyClosed": already_closed,
        }))
    }

    /// `DeclineCollaboration` on a migrated collaboration is an alias of
    /// declining the room invitation: `left`, one audit line, no host wake.
    fn collaboration_decline_in_room(
        &self,
        row: &zeron_proto::Collaboration,
        reason: &str,
        caller_chat: &str,
        from_bot_id: Option<&str>,
    ) -> Result<RpcReply, RpcError> {
        let chat = self
            .workspace
            .chat(&row.chat_id)
            .map_err(|error| RpcError::Failed(error.to_string()))?
            .ok_or_else(|| refused(format!("no such room: {}", row.chat_id)))?;
        if chat.archived {
            return Err(refused(format!(
                "collaboration \"{}\" is closed",
                row.title
            )));
        }
        let bot = self.bot_for_room_call(&chat, Some(caller_chat), from_bot_id)?;
        let mut participants = chat.effective_participants();
        let Some(index) = participants.iter().position(|p| p.bot_id == bot.id) else {
            return Err(refused(format!(
                "{} is not in this collaboration",
                display_name(&bot)
            )));
        };
        if participants[index].status != ParticipantStatus::Invited {
            return Err(RpcError::Failed(format!(
                "{} is already {} this thread",
                zeron_proto::room::participant_name(&participants[index]),
                participants[index].status.as_str()
            )));
        }
        participants[index].leave(chrono::Utc::now(), Some(reason));
        let name = zeron_proto::room::participant_name(&participants[index]).to_string();
        self.workspace
            .set_chat_participants(&row.chat_id, &participants)
            .map_err(|error| RpcError::Failed(error.to_string()))?;
        if let Some(turns) = self.doc_host.bot_turns() {
            turns.drop_for_chat_bot(&row.chat_id, &bot.id);
        }
        self.doc_host.clear_room_speaker_if(&row.chat_id, &bot.id);
        let mut note = format!("{name} declined the invitation");
        if !reason.trim().is_empty() {
            note.push_str(&format!(" — {}", reason.trim()));
        }
        self.room_audit(&row.chat_id, &note);
        let mut updated = row.clone();
        if let Some(member) = updated.members.iter_mut().find(|m| m.bot_id == bot.id) {
            member.status = MemberStatus::Declined;
        }
        RpcReply::value(&json!({
            "collaboration": updated,
            "hostTold": null,
            "participant": participants[index],
        }))
    }

    /// `CloseCollaboration` on a migrated collaboration is an alias of
    /// archiving the room: no outcome transfer, no host wake.
    fn collaboration_close_in_room(
        &self,
        row: &zeron_proto::Collaboration,
        closer: &str,
        reason: &str,
    ) -> Result<RpcReply, RpcError> {
        if let Err(error) = self.workspace.set_chat_archived(&row.chat_id, true) {
            tracing::warn!(%error, collaboration = %row.id,
                "a migrated collaboration's room could not be archived");
        }
        let now = chrono::Utc::now();
        let mut closed = row.clone();
        closed.status = zeron_proto::CollaborationStatus::Closed;
        closed.closed_at = Some(now);
        closed.closed_by = Some(closer.to_string());
        closed.close_reason = reason.trim().to_string();
        closed.host_told = true;
        RpcReply::value(&json!({"collaboration": closed, "hostTold": false}))
    }

    /// `CloseCollaboration {collaborationId?, reason?}` → `{collaboration,
    /// hostTold}`: the host ends the thread, saying why. It is archived, so no
    /// further turn is delivered, and the ledger keeps who was in it — a closed
    /// thread is history, not a deletion.
    ///
    /// The host's own conversation is handed the outcome (issue #185), so the
    /// report to the person happens where they are reading rather than inside
    /// the thread. Called from the host's turn *in* the thread — the normal
    /// case — the words to carry are still being written, so the tell waits
    /// for that turn's end (its last words are then the synthesis).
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
        let caller_chat = self.collaboration_caller(p.from_chat_id.as_deref())?;
        let store = self.collaboration_store()?;
        let row = self.collaboration_here(&store, &caller_chat)?;
        let migrated = store.is_migrated_chat(&row.chat_id);
        let closer = if migrated {
            match self
                .workspace
                .chat(&row.chat_id)
                .map_err(|error| RpcError::Failed(error.to_string()))?
                .map(|chat| self.bot_for_room_call(&chat, Some(&caller_chat), None))
            {
                Some(Ok(bot)) => bot.id,
                _ => row.host_bot_id.clone(),
            }
        } else {
            row.speaker_bot_id.clone().unwrap_or_else(|| row.host_bot_id.clone())
        };
        if closer != row.host_bot_id
            && (!migrated || matches!(zeron_rpc::caller(), zeron_rpc::Caller::Agent { .. }))
        {
            return Err(refused(format!(
                "Only the host ({}) closes a collaboration thread",
                row.host_bot_id
            )));
        }
        if let Some(id) = p.collaboration_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
            let named = store
                .resolve(id)
                .map_err(RpcError::BadParams)?
                .ok_or_else(|| refused(format!("no such collaboration: {id}")))?;
            if named.id != row.id {
                return Err(refused(format!(
                    "this chat is collaboration {}; {id} is a different thread",
                    row.id
                )));
            }
        }
        if migrated {
            return self.collaboration_close_in_room(&row, &closer, &p.reason);
        }
        let closed = store
            .close(&row.id, chrono::Utc::now(), Some(&closer), &p.reason)
            .ok_or_else(|| refused(format!("no such collaboration: {}", row.id)))?;
        // Archived, not deleted: the transcript stays readable, and the turn
        // queue refuses to wake it (a turn queued for an archived chat is
        // dropped with the sender told).
        if let Err(error) = self.workspace.set_chat_archived(&row.chat_id, true) {
            tracing::warn!(%error, collaboration = %row.id,
                "a closed collaboration's chat could not be archived");
        }
        tracing::info!(collaboration = %row.id, "a collaboration thread closed");
        // The integrate step ADR 0036 promised and nothing woke (issue #185):
        // the host's own conversation gets the outcome and the thread's last
        // words. Deferred to the turn's end when the closer *is* that turn.
        let host_told = self.doc_host.tell_host_of_closed_collaboration(&row.id);
        RpcReply::value(&json!({ "collaboration": closed, "hostTold": host_told }))
    }

    /// The person put a collaboration thread's chat away (archived or deleted
    /// it): the thread is over, and its host is told as for any ending (issue
    /// #185). A chat that is not an open collaboration changes nothing.
    pub(super) fn close_collaboration_chat_ended(&self, chat_id: &str, reason: &str) {
        let Some(store) = self.doc_host.collaborations() else {
            return;
        };
        if store.is_migrated_chat(chat_id) {
            return;
        }
        let Some(row) = store
            .by_chat(chat_id)
            .filter(zeron_proto::Collaboration::is_open)
        else {
            return;
        };
        store.close(&row.id, chrono::Utc::now(), None, reason);
        tracing::info!(collaboration = %row.id, %reason,
            "a collaboration thread ended with its chat");
        self.doc_host.tell_host_of_closed_collaboration(&row.id);
    }

    /// `ListCollaborations {botId?, chatId?, openOnly?}` → `{collaborations}`:
    /// the shared threads this device knows, newest first.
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
        let store = self.collaboration_store()?;
        let mut rows = match p.chat_id.as_deref().filter(|id| !id.is_empty()) {
            Some(chat_id) => store.by_chat(chat_id).into_iter().collect(),
            None => store.all(),
        };
        if p.open_only {
            rows.retain(|row| row.is_open());
        }
        if let Some(bot_id) = p.bot_id.as_deref().filter(|id| !id.is_empty()) {
            rows.retain(|row| row.member(bot_id).is_some());
        }
        RpcReply::value(&json!({ "collaborations": rows }))
    }

    /// The member a turn names, as `(id, name)`. Id, unique id prefix, or exact
    /// name among the addressable members; never a declined one, and an
    /// ambiguous name is refused rather than guessed.
    fn resolve_collaboration_member(
        &self,
        row: &zeron_proto::Collaboration,
        key: &str,
    ) -> Result<(String, String), RpcError> {
        let key = key.trim().trim_start_matches('@');
        let members: Vec<&Member> = row
            .members
            .iter()
            .filter(|member| member.status != MemberStatus::Declined)
            .collect();
        if let Some(member) = members
            .iter()
            .find(|member| member.bot_id == key)
        {
            return Ok((member.bot_id.clone(), member.name.clone()));
        }
        let by_prefix: Vec<&&Member> = members
            .iter()
            .filter(|member| member.bot_id.starts_with(key))
            .collect();
        match by_prefix.as_slice() {
            [one] => return Ok((one.bot_id.clone(), one.name.clone())),
            [] => {}
            several => {
                return Err(RpcError::BadParams(format!(
                    "{key} fits {} members: {} — name one by its full id",
                    several.len(),
                    several
                        .iter()
                        .map(|member| member.bot_id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
        }
        let by_name: Vec<&&Member> = members
            .iter()
            .filter(|member| member.name.eq_ignore_ascii_case(key))
            .collect();
        match by_name.as_slice() {
            [one] => Ok((one.bot_id.clone(), one.name.clone())),
            [] => Err(refused(format!(
                "no member of this collaboration is called {key}: it has {}",
                members
                    .iter()
                    .map(|member| member.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
            several => Err(RpcError::BadParams(format!(
                "{key} fits {} members: {} — name one by its id",
                several.len(),
                several
                    .iter()
                    .map(|member| member.bot_id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    /// Pause a thread the breaker caught, and tell its host once, in the host's
    /// own conversation. A second refused turn finds the thread already paused
    /// and says nothing more: one pause, one notice.
    fn pause_collaboration_if_new(
        &self,
        store: &CollaborationStore,
        row: &zeron_proto::Collaboration,
    ) {
        if !store.pause(&row.id) {
            return;
        }
        let Some(turns) = self.doc_host.bot_turns() else {
            return;
        };
        let turn = turns.enqueue(crate::bot_turns::NewTurn {
            bot_id: row.host_bot_id.clone(),
            chat_id: row.host_chat_id.clone(),
            label: zeron_proto::TurnLabel::OverBudget {
                thread: row.title.clone(),
            },
            body: crate::collaborations::over_budget_body(row),
            reply_to: None,
            expectation_id: None,
        });
        tracing::warn!(collaboration = %row.id, turn = %turn.id, budget = row.turn_budget,
            "a collaboration ran past its turn budget: it is paused and its host told");
    }

    /// The person wrote in a collaboration thread: whoever they named takes the
    /// next turn (the host when they named nobody), and the breaker's count
    /// starts over because the thread is a conversation with them again.
    ///
    /// Called by `QueueMessage` for a person's message only — an agent's own
    /// `queue_message` would otherwise look like the person speaking and reset
    /// the budget a bot just spent.
    pub(super) fn note_collaboration_person_message(&self, chat_id: &str, text: &str) {
        let Some(store) = self.doc_host.collaborations() else {
            return;
        };
        if store.is_migrated_chat(chat_id) {
            return;
        }
        let Some(row) = store.by_chat(chat_id).filter(zeron_proto::Collaboration::is_open) else {
            return;
        };
        let speaker = self
            .mentioned_collaboration_member(&row, text)
            .unwrap_or_else(|| row.host_bot_id.clone());
        store.person_spoke(&row.id);
        store.set_speaker(&row.id, &speaker);
    }

    /// The member a person's message names with `@`: a bot's name, its id, or
    /// the id's first segment. Only the thread's own members count, so an `@`
    /// for someone not in it does not silently wake nobody.
    fn mentioned_collaboration_member(
        &self,
        row: &zeron_proto::Collaboration,
        text: &str,
    ) -> Option<String> {
        let mut best: Option<(usize, String)> = None;
        for member in row.members.iter().filter(|member| member.status != MemberStatus::Declined) {
            for handle in [member.name.as_str(), member.bot_id.as_str()] {
                let handle = handle.trim();
                if handle.is_empty() {
                    continue;
                }
                let needle = format!("@{handle}");
                if let Some(at) = text.to_lowercase().find(&needle.to_lowercase())
                    && best.as_ref().is_none_or(|(seen, _)| at < *seen)
                {
                    best = Some((at, member.bot_id.clone()));
                }
            }
        }
        best.map(|(_, bot_id)| bot_id)
    }
}
