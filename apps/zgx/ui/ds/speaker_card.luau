-- A bot speaking (issue #55): its own words in a conversation, in a card of
-- their own rather than as free-floating transcript text or as the person's
-- narrow bubble.
--
-- The card is a speaker's, not a chat bubble: it runs the conversation's whole
-- measure, left-aligned, reads as one turn (its header names who, its words
-- and its work sit inside the same boundary) and can hold long-form markdown,
-- code, pictures and a live activity area without looking like a caption.
-- What keeps it from being mistaken for the person's speech is its shape: a
-- bordered card with a speaker's header, never a right-aligned wash.
--
-- Attribution is the engine's, never read from the words: `speaker` is the
-- row's own `speaker` (a bot's id, or the name the turn's label named), so a
-- card can't be mistaken for the chat agent's words or the person's.
--
--   SpeakerCard { speaker = s, id = m.id, time = … note = …, body = … }
--
-- `time`: when it was said, shown quiet beside the speaker's name (nil while
-- it is still being written, or when the host had no clock).
-- `note`: a quiet line beside the name (how a bot was named, what it is to
-- this conversation); nothing for the conversation's own bot.

local Avatar = require("@self/avatar")
local locale = require("@self/locale")

export type Speaker = {
	id: string?,
	name: string?,
	handle: string?,
}

export type Props = {
	-- The speaker, or a function reading who speaks now: a transcript row whose
	-- speaker's name arrives later (the subbot catalog loading, issue #717)
	-- passes the function and its card renames in place.
	speaker: Speaker | (() -> Speaker?),
	-- The transcript row it draws: what lands in it, and a plugin's selector.
	id: string?,
	-- (Built where it's shown: a translated message is the runtime's, not state.)
	time: (() -> string?)?,
	note: (() -> (Message | string))?,
	label: (() -> (Message | string))?,
	-- Its words and everything that belongs to the same turn (its work, its
	-- status), built inside the card. (A builder, not made beforehand: a
	-- component's props are copied, and elements aren't.)
	body: () -> Node,
	-- Shown in the header row in place of the time while its reply is being
	-- written (a compact working state inside the card's own band).
	working: (() -> Node)?,
	hook: string?,
	class: string?,
}

return ui.component(function(props: Props): Node
	local function speaker(): Speaker
		local said = props.speaker
		if type(said) == "function" then
			return (said :: () -> Speaker?)() or {}
		end
		return (said :: Speaker?) or {}
	end
	-- Who speaks: the engine's name for the bot, and a bot with no name yet
	-- still reads as one.
	local function name(): string
		local said = speaker().name
		return if said and said ~= "" then said else locale.s("ds.speaker_card.a_bot")
	end
	local function time(): string?
		if not props.time then
			return nil
		end
		local said = props.time()
		return if said and said ~= "" then said else nil
	end
	return ui.column {
		role = "article",
		-- (Both reactive: a subbot catalog that loads after this card was built
		-- renames it in place — its aria label and the speaker it provides
		-- follow `speaker()` instead of freezing at build time, issue #717.)
		label = function(): string
			if props.label then
				local said = props.label()
				return if type(said) == "string" then said else (said :: Message):get()
			end
			return locale.s("ds.speaker_card.label", { name = name() })
		end,
		hook = props.hook or "chat.message.speaker",
		class = props.class or "message message-bot-speech",
		provide = {
			message = props.id,
			speaker = ui.computed(function(): string?
				local id = speaker().id
				return if id and id ~= "" then id else nil
			end),
		},
		w_full = true,
		items = "start",
		gap = "$space.2",
		px = "$space.4",
		py = "$space.3",
		rounded = "$radius.lg",
		bg = "$surface.base",
		border = 1,
		border_color = "$border.subtle",
		-- Who is speaking: its avatar, its name, and a quiet word about how it
		-- came to speak here.
		ui.row {
			selectable = false,
			items = "center",
			gap = "$space.2",
			min_w = 0,
			-- (Its face follows who speaks: when a subbot's name arrives after the
			-- card was built, its avatar takes the subbot's seed and label too —
			-- issue #717.)
			ui.presence(function(): string
				local s = speaker()
				return if (s.id or "") ~= "" then s.id :: string else name()
			end, function(seed: string): Node
				return ui.div {
					w = 20,
					h = 20,
					shrink = 0,
					Avatar {
						-- (A card from a bot the profile doesn't know (an old mention,
						-- mail from a bot since archived) still gets a face of its own,
						-- from the name it was given.)
						seed = seed,
						size = 20,
						label = name,
					},
				}
			end, { w = 20, h = 20, shrink = 0 }),
			ui.text {
				name,
				literal = true,
				truncate = true,
				weight = "$font.weight.medium",
				text_size = "$font.size.sm",
			},
			ui.show(function(): boolean
				return time() ~= nil
			end, ui.text {
				function(): string
					return time() or ""
				end,
				literal = true,
				shrink = 0,
				text_size = "$font.size.xs",
				color = "$text.secondary",
				opacity = ui.raw(0.55, "Crosspond's timestamp: the muted ink at 55%"),
			}),
			if props.working then props.working() else nil,
			if props.note
				then ui.text {
					props.note(),
					literal = true,
					truncate = true,
					shrink = 1,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				}
				else nil,
			ui.row { class = "message-actions", hook = "chat.message.actions", gap = "$space.2", items = "center", selectable = false },
		},
		props.body(),
	}
end)
