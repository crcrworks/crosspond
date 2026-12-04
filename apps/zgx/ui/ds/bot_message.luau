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

local Markdown = require("@self/markdown")
local SpeakerCard = require("@self/speaker_card")
local locale = require("@self/locale")

export type Bot = { id: string?, name: string?, handle: string? }

export type Message = {
	id: string,
	text: string,
	bot: Bot?,
	speaker: SpeakerCard.Speaker?,
	mail: string?,
}

return ui.component(function(props: { m: Message, footer: (() -> Node)? }): Node
	local function bot(): Bot
		return props.m.bot or props.m.speaker or {}
	end
	local function name(): string
		local said = bot().name
		return if said and said ~= "" then said else "A bot"
	end
	-- How it came to speak here, where that adds to the header: the handle
	-- that named it (an answer posted back). Mail says nothing more — the
	-- card is already its sender's, under their name (issue #81).
	local function note(): (Message | string)?
		local named = props.m.bot
		if not named then
			return nil
		end
		local handle = named.handle or ""
		return if handle ~= ""
			then locale.t("ds.bot_message.answering_handle", { handle = handle })
			else locale.t("ds.bot_message.answering_unnamed_note")
	end
	return SpeakerCard {
		speaker = bot(),
		id = props.m.id,
		-- Mail's header is its whole attribution, so it passes no note at all
		-- (a `nil` note keeps the header to avatar and name).
		note = if props.m.mail ~= nil then nil else note,
		-- An answer posted back, or a message that came here: either way it is
		-- a speaker card (its class says so, beside the bot's own).
		label = function(): Message
			if props.m.mail == "collaboration" then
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
		-- Its words, as a reply's: markdown, wrapped to the card.
		body = function(): Node
			return Markdown { text = props.m.text }
		end,
		footer = props.footer,
	}
end)
