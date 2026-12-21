//! The room conversation tools (docs/design/chat-centric-rooms.md §4.4,
//! issue #917 Unit 5): the light surface a room turn is offered instead of the
//! full work-turn catalog.
//!
//! Each tool is a thin call to the engine's room RPCs; the engine takes the
//! calling chat and the speaking bot from the run's token, so a tool call can
//! never post or act as another participant.

use serde::Deserialize;
use serde_json::{Value, json};

use zeron_rpc::methods;

use super::Tools;

pub(super) const ROOM_SAY: &str = "room_say";
pub(super) const STAY_SILENT: &str = "stay_silent";
pub(super) const READ_ROOM: &str = "read_room";
pub(super) const INVITE_PARTICIPANT: &str = "invite_participant";
pub(super) const LEAVE_ROOM: &str = "leave_room";
pub(super) const WAKE_PARTICIPANT: &str = "wake_participant";

pub(super) fn catalog() -> Vec<super::ToolDef> {
    vec![
        super::ToolDef {
            name: ROOM_SAY,
            description: "Say something in this room's shared transcript. A message naming a participant with `@handle` wakes that bot here directly. Keep it short and conversational; if you have nothing useful to add, call `stay_silent` instead.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "What you say in the room." },
                    "chat": { "type": "string", "description": "Room id, unique id prefix, or exact title. Omit for this room." },
                    "messageId": { "type": "string", "description": "Optional idempotency id for a retried send." }
                },
                "required": ["text"]
            }),
        },
        super::ToolDef {
            name: STAY_SILENT,
            description: "Choose not to speak in this room this turn. Ends your part without posting; the room stays as it is. Use it when you have nothing to add rather than posting filler.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "reason": { "type": "string", "description": "Optional short reason, for your own record." }
                }
            }),
        },
        super::ToolDef {
            name: READ_ROOM,
            description: "Read this room's purpose/summary and only the messages since your last look (your cursor advances). Use it inside a turn to catch up on what other bots said while you were waking; never read the full transcript.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "chat": { "type": "string", "description": "Room id, unique id prefix, or exact title. Omit for this room." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "description": "Maximum messages to return (default 30)." }
                }
            }),
        },
        super::ToolDef {
            name: INVITE_PARTICIPANT,
            description: "Invite another bot into this room. It is woken once with the room's context; silence never owes a reply.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "The bot to invite: id, exact name, or unique name." },
                    "purpose": { "type": "string", "description": "Optional one-line purpose to record for the room." },
                    "chat": { "type": "string", "description": "Room id, unique id prefix, or exact title. Omit for this room." }
                },
                "required": ["bot"]
            }),
        },
        super::ToolDef {
            name: LEAVE_ROOM,
            description: "Leave this room. You keep no future wakes from it and can be invited again later.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "reason": { "type": "string", "description": "Optional short reason for leaving." },
                    "chat": { "type": "string", "description": "Room id, unique id prefix, or exact title. Omit for this room." }
                }
            }),
        },
        super::ToolDef {
            name: WAKE_PARTICIPANT,
            description: "Wake another active participant in this room directly, without the decision model. Use it when the person should hear from them or a routing decision missed them.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "bot": { "type": "string", "description": "The participant to wake: id, exact name, or unique name." },
                    "chat": { "type": "string", "description": "Room id, unique id prefix, or exact title. Omit for this room." }
                },
                "required": ["bot"]
            }),
        },
    ]
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RoomSayArgs {
    text: String,
    #[serde(default)]
    chat: Option<String>,
    #[serde(default)]
    message_id: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct StaySilentArgs {
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct ReadRoomArgs {
    #[serde(default)]
    chat: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
pub(super) struct InviteParticipantArgs {
    bot: String,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    chat: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct LeaveRoomArgs {
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    chat: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct WakeParticipantArgs {
    bot: String,
    #[serde(default)]
    chat: Option<String>,
}

fn optional_chat(params: &mut Value, chat: Option<&str>) {
    if let Some(chat) = chat.map(str::trim).filter(|chat| !chat.is_empty()) {
        params["chatId"] = json!(chat);
    }
}

impl Tools {
    pub(super) async fn room_say(&self, args: RoomSayArgs) -> anyhow::Result<Value> {
        let text = args.text.trim();
        anyhow::ensure!(!text.is_empty(), "a room message needs text");
        let mut params = json!({ "text": text });
        optional_chat(&mut params, args.chat.as_deref());
        if let Some(id) = args
            .message_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
        {
            params["messageId"] = json!(id);
        }
        let sent = self.zeron.call(methods::ROOM_SAY, params).await?;
        Ok(sent)
    }

    pub(super) async fn stay_silent(&self, args: StaySilentArgs) -> anyhow::Result<Value> {
        let reason = args
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty());
        Ok(json!({
            "silent": true,
            "reason": reason,
            "note": "Nothing was posted. End your turn now; the room does not need another message from you.",
        }))
    }

    pub(super) async fn read_room(&self, args: ReadRoomArgs) -> anyhow::Result<Value> {
        let mut params = json!({});
        optional_chat(&mut params, args.chat.as_deref());
        if let Some(limit) = args.limit {
            params["limit"] = json!(limit);
        }
        self.zeron.call(methods::READ_ROOM, params).await
    }

    pub(super) async fn invite_participant(
        &self,
        args: InviteParticipantArgs,
    ) -> anyhow::Result<Value> {
        let bot = args.bot.trim();
        anyhow::ensure!(!bot.is_empty(), "name the bot to invite");
        let mut params = json!({ "bot": bot });
        optional_chat(&mut params, args.chat.as_deref());
        if let Some(purpose) = args
            .purpose
            .as_deref()
            .map(str::trim)
            .filter(|purpose| !purpose.is_empty())
        {
            params["purpose"] = json!(purpose);
        }
        self.zeron.call(methods::INVITE_PARTICIPANT, params).await
    }

    pub(super) async fn leave_room(&self, args: LeaveRoomArgs) -> anyhow::Result<Value> {
        let mut params = json!({});
        optional_chat(&mut params, args.chat.as_deref());
        if let Some(reason) = args
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
        {
            params["reason"] = json!(reason);
        }
        self.zeron.call(methods::LEAVE_ROOM, params).await
    }

    pub(super) async fn wake_participant(
        &self,
        args: WakeParticipantArgs,
    ) -> anyhow::Result<Value> {
        let bot = args.bot.trim();
        anyhow::ensure!(!bot.is_empty(), "name the participant to wake");
        let mut params = json!({ "bot": bot });
        optional_chat(&mut params, args.chat.as_deref());
        self.zeron.call(methods::WAKE_PARTICIPANT, params).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(origin: &crate::Origin) -> Vec<&'static str> {
        let mut names: Vec<&'static str> = crate::offered(origin)
            .into_iter()
            .map(|tool| tool.name)
            .collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn room_conversation_offers_only_the_light_room_surface() {
        let room = crate::Origin {
            chat_id: Some("room-1".into()),
            device_id: Some("dev".into()),
            bot_id: Some("ada".into()),
            room_conversation: true,
            ..Default::default()
        };
        assert_eq!(
            names(&room),
            vec![
                INVITE_PARTICIPANT,
                LEAVE_ROOM,
                READ_ROOM,
                ROOM_SAY,
                "start_work",
                STAY_SILENT,
                WAKE_PARTICIPANT,
            ]
        );

        // A work turn keeps the full surface and is offered no room tools.
        let work = crate::Origin {
            chat_id: Some("thread-1".into()),
            device_id: Some("dev".into()),
            bot_id: Some("ada".into()),
            bot_workspace: true,
            ..Default::default()
        };
        let work_names = names(&work);
        for heavy in [
            "run_command",
            "workflow_state",
            "create_thread",
            "send_message",
            "read_chat",
        ] {
            assert!(
                work_names.contains(&heavy),
                "work turn should offer {heavy}: {work_names:?}"
            );
        }
        for light in [
            ROOM_SAY,
            STAY_SILENT,
            READ_ROOM,
            INVITE_PARTICIPANT,
            LEAVE_ROOM,
            WAKE_PARTICIPANT,
        ] {
            assert!(
                !work_names.contains(&light),
                "work turn must not offer room tool {light}: {work_names:?}"
            );
        }
        assert!(room_names_len(&room) < work_names.len());
    }

    fn room_names_len(origin: &crate::Origin) -> usize {
        names(origin).len()
    }
}
