-- A bot's speech where the row isn't the conversation's agent replying
-- (issue #55): its answer to a mention, posted back into the chat that named
-- it (bot_mention.rs, `MessagePart::BotReply`), and — in a bot's own
-- conversation — mail from another bot (`[message from Ada]`, `[reply from
-- Ada]`).
--
-- Whatever brought the words, they are a speaker's own: drawn as a speaker
-- card (ds/speaker_card), a left-aligned card whose header names the bot, not
-- as the person's bubble and not as free-floating transcript text. The note
-- beside the name is kept for what the header can't say — the handle a person
-- typed when it was named. Mail's header already says whose card it is, so
-- `[message from Ada]` and `[reply from Ada]` add nothing there (issue #81).
--
-- The attribution is the engine's, not a guess from the text: `bot` is the
-- `botReply` part's own fields, `speaker` the row's (a turn label's name), so
-- a reply can never be mistaken for the person's words or the chat agent's.
--
-- `BotMessage { m }`, where `m` is the transcript row this draws (`role =
-- "bot"` with its `bot` = `{ id, name, handle }`; or a mail prompt, `role =
-- "user"` with `speaker.kind = "bot"` and `mail` = "message" | "reply" |
-- "collaboration" | "invitation").
--
-- The outbound half (issue #580) is the same card with `sent`: mail this
-- conversation's bot sent another bot. Its header says `Sent to Pond`, and a
-- quiet link under its words opens the chat it went to — including the target's
-- chat the exchange happened in.

local Markdown = require("@self/markdown")
local control = require("@self/control")
local SpeakerCard = require("@self/speaker_card")
local locale = require("@self/locale")

export type Bot = { id: string?, name: string?, handle: string? }

-- Where outbound mail went (issue #580): the target bot, and the chat it landed
-- in as it was titled when it was sent.
export type Sent = {
	bot: string?,
	bot_id: string?,
	chat: string,
	title: string,
	mail: string?,
}

export type Message = {
	id: string,
	text: string,
	bot: Bot?,
	subbot: { id: string?, name: string? }?,
	speaker: SpeakerCard.Speaker?,
	mail: string?,
	sent: Sent?,
}

return ui.component(function(props: { m: Message, time: (() -> string?)?, hovered: (() -> boolean)?, open_chat: ((chat: string, title: string) -> ())? }): Node
	local function bot(): Bot
		return props.m.bot or props.m.speaker or {}
	end
	-- The subbot that acted wins the card when the engine stamped one (ADR
	-- 0085): the answer came from Implementer's thread, and saying the parent
	-- bot's name would credit the wrong identity. The note still carries the
	-- handle the person typed.
	local function speaker(): Bot
		local parent = bot()
		local sub = props.m.subbot
		if not sub then
			return parent
		end
		return {
			id = if sub.id and sub.id ~= "" then sub.id else parent.id,
			name = if sub.name and sub.name ~= "" then sub.name else parent.name,
			handle = parent.handle,
		}
	end
	local function name(): string
		local said = speaker().name
		return if said and said ~= "" then said else "A bot"
	end
	-- How it came to speak here, where that adds to the header: the handle
	-- that named it (an answer posted back). Mail says nothing more — the
	-- card is already its sender's, under their name (issue #81).
	local function note(): (Message | string)?
		-- Outbound mail says where it went, beside the sender's name (issue
		-- #580): the visible half of its label, which is the card's accessible
		-- name.
		if props.m.sent ~= nil then
			local to = props.m.sent.bot or ""
			return locale.t("ds.bot_message.sent_note", {
				name = if to ~= "" then to else "A bot",
			})
		end
		-- Incoming mail's header is its whole attribution: it adds no mention
		-- handle note.
		if props.m.mail ~= nil then
			return nil
		end
		local named = props.m.bot
		if not named then
			return nil
		end
		local handle = named.handle or ""
		return if handle ~= ""
			then locale.t("ds.bot_message.answering_handle", { handle = handle })
			else locale.t("ds.bot_message.answering_unnamed_note")
	end
	-- The chat this row's mail went to: its frozen title, else the bot it went
	-- to, so the link always names something.
	local function sent_title(sent: Sent): string
		if sent.title ~= "" then
			return sent.title
		end
		local to = sent.bot or ""
		return if to ~= "" then to else sent.chat
	end
	local function sent_label(): string
		local sent = props.m.sent
		if sent == nil then
			return ""
		end
		local to = if sent.bot and sent.bot ~= "" then sent.bot else "A bot"
		if sent.mail == "reply" then
			return locale.t("ds.bot_message.sent_reply_label", { name = to })
		end
		return locale.t("ds.bot_message.sent_label", { name = to })
	end
	return SpeakerCard {
		speaker = speaker(),
		id = props.m.id,
		time = props.time,
		hovered = props.hovered,
		-- Mail's header is its whole attribution, so it passes no note at all
		-- (a `nil` note keeps the header to avatar and name).
		note = if props.m.mail ~= nil then nil else note,
		-- An answer posted back, or a message that came here: either way it is
		-- a speaker card (its class says so, beside the bot's own).
		label = function(): Message
			if props.m.sent ~= nil then
				return sent_label()
			elseif props.m.mail == "collaboration" then
				return locale.t("ds.bot_message.collaboration_label", { name = name() })
			elseif props.m.mail == "invitation" then
				return locale.t("ds.bot_message.invitation_label", { name = name() })
			end
			return if props.m.mail ~= nil
				then locale.t("ds.bot_message.mail_label", { name = name() })
				else locale.t("ds.bot_message.label", { name = name() })
		end,
		hook = "chat.message.bot",
		class = "message message-bot message-bot-speech",
		-- Its words, as a reply's: markdown, wrapped to the card. Mail it
		-- sent adds the way into the chat it went to (issue #580), under
		-- those words and naming that chat.
		body = function(): Node
			local sent = props.m.sent
			if sent == nil then
				return Markdown { text = props.m.text }
			end
			local title = sent_title(sent)
			local words = locale.t("ds.bot_message.open_sent_chat", { title = title })
			return ui.column {
				w_full = true,
				gap = "$space.1",
				items = "start",
				Markdown { text = props.m.text },
				ui.button {
					class = "bot-message-sent-to",
					h = 24,
					px = "$space.1",
					rounded = "$radius.sm",
					bg = "#00000000",
					hover = { bg = "$hover" },
					focus = control.ring,
					cursor = "pointer",
					label = words,
					on_click = function()
						if props.open_chat then
							props.open_chat(sent.chat, title)
						end
					end,
					ui.text {
						words,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
				},
			}
		end,
	}
end)
