-- A bot's answer to a mention, where it was named (bot_mention.rs,
-- `MessagePart::BotReply`): the bot spoke these words in a conversation that
-- is not the person's own, and the engine posted them back here.
--
-- Not a bubble: a bubble in this transcript is the person's, and these words
-- are nobody's here — they were written in the bot's own conversation and
-- carried over. So the row is set like a reply (the column's own measure,
-- left) under a line that says who is speaking and how they were named:
--
--   Ada, answering @ada
--   done: the parser is fixed
--
-- The attribution is the engine's, not a guess from the text: `bot` is the
-- `botReply` part's own fields (which bot, the handle the person typed), so a
-- reply can never be mistaken for the person's words or for the chat agent's.
--
-- `BotMessage { m }`, where `m` is the transcript row this draws (`role =
-- "bot"`, its `bot` = `{ id, name, handle }`, and its `text`).

local Icon = require("@self/icon")
local Markdown = require("@self/markdown")
local locale = require("@self/locale")

export type Bot = { id: string?, name: string?, handle: string? }

export type Message = {
	id: string,
	text: string,
	bot: Bot?,
}

return ui.component(function(props: { m: Message }): Node
	local function bot(): Bot
		return props.m.bot or {}
	end
	-- Who spoke, and how they were named; a row whose bot has no name (a
	-- registry row edited meanwhile) still says a bot answered.
	local function speaking(): string
		local b = bot()
		local name = b.name
		local handle = b.handle or ""
		if name and name ~= "" then
			return locale.s("ds.bot_message.answering", { name = name, handle = handle })
		end
		return locale.s("ds.bot_message.answering_unnamed", { handle = handle })
	end
	return ui.column {
		role = "article",
		label = locale.t("ds.bot_message.label", {
			-- (The engine's name for the bot; a row that has lost it still
			-- says a bot answered.)
			name = if (bot().name or "") ~= "" then bot().name else "A bot",
		}),
		hook = "chat.message.bot",
		-- What it is, for a plugin's selector (and the message it is in).
		class = "message message-bot",
		provide = { message = props.m.id },
		w_full = true,
		items = "start",
		gap = "$space.2",
		-- Who is speaking: the bot's mark under a quiet line naming it, set
		-- apart from the words by sitting above them on the row's own margin.
		ui.row {
			selectable = false,
			items = "center",
			gap = "$space.2",
			Icon { name = "bot", size = 16 },
			ui.text {
				speaking,
				literal = true,
				truncate = true,
				text_size = "$font.size.sm",
				color = "$text.secondary",
			},
		},
		-- Its words, as a reply's: markdown, wrapped to the column.
		Markdown { text = props.m.text },
	}
end)
