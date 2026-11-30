-- What a message answers (issue #64): a compact reference to the transcript
-- entry it replies to, drawn as who said it and a short excerpt of what they
-- said.
--
-- The reference is the id (`target.id`) — the entry's own, the same one the
-- transcript, the doc and the harness's reply block name. The excerpt is
-- presentation: it was taken when the reply was written and travels with it,
-- so a row still reads after a restart, on another device, and where the
-- target can't be found any more (deleted, or not here yet). Nothing here is
-- ever read back out of the excerpt.
--
-- Two shapes, one thing:
--   - a row's reference strip, under the speaker's line and over the words —
--     inside the person's own bubble (issue #111), over a bot's card —
--     quiet enough to sit above a message without competing with it, and
--     clickable to go back to what it answers;
--   - the composer's pinned preview: the same who and excerpt over the draft,
--     with the way to call the reply off.

local control = require("@self/control")
local locale = require("@self/locale")
local Icon = require("@self/icon")
local M = {}

-- An answered entry, as the row that answers it keeps it.
export type Target = {
	-- The answered entry's id: the reference itself.
	id: string,
	-- How it reads: "user", "assistant" (a bot speaking) or "system".
	role: string?,
	-- The speaker's name where the row had one (a bot's own name).
	name: string?,
	-- A short excerpt of its words, on one line, as it was taken.
	excerpt: string?,
	-- When it was said, in milliseconds: the snapshot's moment (the wire's
	-- `createdAt`), kept for the record, not read out to draw the strip.
	createdAt: number?,
}

-- The strip's line, the air it keeps above the bubble's own, and the air
-- between it and the words it answers with. A person's bubble holds its place
-- above the text by them (issue #111, ds/user_message).
M.TOP = 10
M.LINE = 20
M.AIR = 6

-- Who a target reads as: the name the row carried (a bot's), else the role
-- it was in, said plainly — never parsed from the excerpt.
function M.who(t: Target): string
	if t.name and t.name ~= "" then
		return t.name
	end
	if t.role == "assistant" then
		return locale.s("ds.reply_ref.the_agent")
	elseif t.role == "system" then
		return locale.s("ds.reply_ref.a_notice")
	end
	return locale.s("ds.reply_ref.the_person")
end

-- The rule that marks a reference everywhere it shows: a short line in the
-- transcript's quiet ink, never the passage's own quote mark.
local function rule(h: number): Node
	return ui.div {
		w = 2,
		h = h,
		rounded = "$radius.sm",
		bg = "$border.strong",
	}
end

local function words(t: Target): string
	local said = t.excerpt or ""
	return if said ~= "" then `“{said}”` else locale.s("ds.reply_ref.its_message")
end

-- A row's reference strip: over the words of the message that answers it.
-- `on_open` takes the reader back to the answered entry (ds/transcript
-- scrolls to it and marks it a moment); `speaker` says who answers, for the
-- reader who can't see the shape.
--
-- `inline`: the strip lies inside a person's own bubble (issue #111), over
-- the words, stretched between the bubble's inside edges: its place is kept
-- by the bubble's padding, so the reference and the answer read as one
-- message box.
M.Ref = ui.component(function(props: { target: Target, on_open: (() -> ())?, inline: boolean? })
	local function open()
		if props.on_open then
			props.on_open()
		end
	end
	local inline = props.inline == true
	return ui.button {
		class = "message-reply-ref",
		label = locale.s("ds.reply_ref.answering", {
			who = M.who(props.target),
			excerpt = props.target.excerpt or "",
		}),
		tooltip = locale.s("ds.reply_ref.open"),
		h = M.LINE,
		p = 0,
		-- Its air over the words it stands before: a reference is above a
		-- message, never a part of it. (Inside the bubble its room is the
		-- bubble's own padding, above the text.)
		mb = if inline then nil else ui.raw(M.AIR, "the reference's air over the words it answers with"),
		gap = ui.raw(8, "the rule's air from who said it"),
		items = "center",
		min_w = 0,
		max_w = if inline then nil else 560,
		-- Inside a bubble it lies over the words, stretched to its inside
		-- edges and out of the flow: the reference never widens the bubble
		-- past what the words already ask for.
		absolute = if inline then true else nil,
		left = if inline then ui.raw(16, "the bubble's inside air, as its padding") else nil,
		right = if inline then ui.raw(16, "the bubble's inside air, as its padding") else nil,
		top = if inline then ui.raw(M.TOP, "the bubble's own air, above the words") else nil,
		rounded = "$radius.sm",
		bg = "#00000000",
		-- (A bubble is drawn in the secondary wash itself, so the strip under
		-- the pointer and pressed takes that wash's next step — the secondary
		-- button's, which is theme's to set.)
		hover = { bg = if inline then "$zeron.secondary.hover" else "$zeron.secondary.bg" },
		active = { bg = if inline then "$zeron.secondary.active" else "$zeron.secondary.hover" },
		focus = control.ring,
		cursor = "pointer",
		on_click = open,
		rule(14),
		ui.text {
			function(): string
				return locale.s("ds.reply_ref.replying_to", { who = M.who(props.target) })
			end,
			text_size = "$font.size.sm",
			weight = "$font.weight.medium",
			color = "$text.secondary",
			truncate = true,
			-- (Who it answers keeps its words; the excerpt gives way first.)
			shrink = 0,
			min_w = 0,
		},
		ui.text {
			function(): string
				return words(props.target)
			end,
			text_size = "$font.size.sm",
			color = "$text.tertiary",
			truncate = true,
			min_w = 0,
		},
	}
end)

-- The composer's pinned preview: what the draft will answer, held over the
-- draft until it's sent or called off.
--
-- It sits inset in the composer's surface, as the chips over the draft do
-- (the theme's chip inset beside it and above it), rather than flush to the
-- shell: a strip run out to the pill's top edge had its own corners cut by
-- the pill's rounded clip, which left two corners short of their curve. Inset
-- by as much, its corner is the pill's less its edge and that inset — the two
-- curves run parallel and neither cuts the other.
M.Preview = ui.component(function(props: { target: Target, on_cancel: (() -> ())? })
	return ui.column {
		w_full = true,
		px = "$zeron.composer.chip.inset",
		pt = "$zeron.composer.chip.top",
		ui.row {
			class = "composer-reply",
			role = "group",
			label = locale.s("ds.reply_ref.answering", {
				who = M.who(props.target),
				excerpt = props.target.excerpt or "",
			}),
			gap = ui.raw(8, "the rule's air from who said it"),
			items = "center",
			w_full = true,
			min_w = 0,
			rounded = "$zeron.composer.chip.radius",
			bg = "$zeron.secondary.bg",
			px = ui.raw(8, "a chip's inside air, as the composer's strip"),
			py = ui.raw(5, "a chip's inside air, as the composer's strip"),
			rule(14),
			ui.text {
				function(): string
					return locale.s("ds.reply_ref.replying_to", { who = M.who(props.target) })
				end,
				text_size = "$font.size.sm",
				weight = "$font.weight.medium",
				color = "$text.secondary",
				truncate = true,
			},
			ui.text {
				function(): string
					return words(props.target)
				end,
				text_size = "$font.size.sm",
				color = "$text.tertiary",
				truncate = true,
				grow = 1,
				min_w = 0,
			},
			ui.show(
				function(): boolean
					return props.on_cancel ~= nil
				end,
				ui.button {
					label = locale.t("ds.reply_ref.cancel_reply"),
					tooltip = locale.s("ds.reply_ref.cancel_reply"),
					w = 20,
					h = 20,
					p = 0,
					items = "center",
					justify = "center",
					rounded = "$radius.md",
					bg = "#00000000",
					color = "$text.tertiary",
					hover = { bg = "$zeron.secondary.hover" },
					active = { bg = "$zeron.secondary.hover" },
					focus = control.ring,
					cursor = "pointer",
					on_click = function()
						if props.on_cancel then
							props.on_cancel()
						end
					end,
					Icon { name = "close", size = 12 },
				}
			),
		},
	}
end)

return M
