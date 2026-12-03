--!strict
-- A bot's row in the sidebar: who it is, how it stands, and how many of
-- its threads run. The bots sit at the top of the sidebar, above the
-- person's sessions (ADR 0009): one row each, drawn as a session's row
-- is — its avatar placeholder in the leading slot, its name, its corner —
-- with how many of its messages wait unread and the background mark that
-- counts its running threads. What state it is in is its corner's glyph
-- alone (issue #249): the word beside it said what the glyph already showed, twice over, and took the
-- width the name and the handle need.
--
-- One line tall, as an activity row is (issue #22): its `@handle` rides
-- beside its name rather than under it, and its content sits across the
-- row's middle rather than at its top.
--
-- Its name and its handle are one unit (issue #104): the handle sits
-- directly after the name, with the row's small gap and nothing else, and
-- only then does the row's free width open toward the trailing indicators
-- (where it runs, its state, its running threads, its corner). The unit
-- gives up its width before they do — the name fades as it overflows, then
-- the handle is clipped rather than laid under them — so nothing trailing
-- ever moves the handle away from the name or draws over it.
--
--   BotRow { bot = fn, selected = fn?, on_click = fn?, compact = bool?,
--            on_new_chat = fn? }
--   BotBranch { bot = fn, chats = fn?, selected = fn?, on_click = fn?,
--               compact = bool?, on_new_chat = fn?, on_chat = fn?,
--               on_archive = fn?, menu = fn?, menu_bot = fn? }
--
-- Every row here has its menu on a secondary click (issue #224): a chat's is
-- the same the person's own rows take (the shell's session menu, by id, so a
-- chat in a bot's tree and one in the Chat section are one menu, never a
-- copy), and the bot's own row's is the subset that means something for a
-- bot (`menu_bot`, given the bot).
--
-- `BotBranch` is the row and what hangs under it: the additional chats the
-- person talks to the bot in (issue #180: a bot is an identity, a chat is a
-- conversation the person has with it). The bot's main conversation is the
-- row itself — clicking the bot's row opens it — so it is never a row here
-- (issue #220): a bot with no additional chat is its row alone, and only the
-- chats its `+` makes hang under it. Its `+` makes one more chat
-- (`on_new_chat`); a chat row opens that chat. Threads are execution internals
-- and hang under no row of the sidebar (issue #211): their work is read where
-- it was asked for, in the chat that started them. A chat row's corner is its
-- state at rest and, under the pointer, its archive (`on_archive`), as a
-- session row's corner is (issue #223).
--
-- A bot with no additional chat draws its row alone (issue #212): no empty
-- branch, no line under it — also when its main conversation is here, since
-- that one is the row (issue #220). Its chats sit on the sidebar's one indent
-- grid — a step in from the bot, their glyph where a session row's under a
-- project stands — and every row's words cross the row's own middle, so no
-- row's text sits above another's (issue #212). What a row says at its end
-- ends at the line's trailing pad: a chat's state (a 16-point slot, the box
-- a session row's corner is), and the `+` that ends a bot's row. The bot's
-- own corner is the ring's 14, held in a slot of its own that is the first of
-- the marks there — the counts stand inside it and the last of them ends at
-- the `+`'s box (issue #280) — and a chat's slot is held too: a spinner comes
-- and goes without moving the unread count beside it, and neither a state
-- nor a count moves the `+` (issue #222).
--
-- `bot`: `{ id, name, handle, conversation?, device?, here?, status?,
-- unread?, subagents? }`. `status` is the conversation's own state as the
-- sidebar already knows it ("working", "waiting", "input", "approval",
-- "failed", "done": the engine's own reading, never a clock of this row's),
-- `unread` is how many of its conversation's messages the person has not
-- read, and `subagents` is how many threads of its conversation run now (its
-- subagents and its working side chats, the count beside an activity row's
-- background mark: issue #24). A bot with no conversation, or one on a
-- device that is not here, shows what it knows and nothing more.

local Avatar = require("@self/avatar")
local ContextMenu = require("@self/context_menu")
local FadeText = require("@self/fade_text")
local Icon = require("@self/icon")
local IconButton = require("@self/icon_button")
local SessionRow = require("@self/session_row")
local locale = require("@self/locale")
local status = require("@self/status")

local M = {}

export type Bot = {
	id: string,
	name: string,
	handle: string,
	conversation: string?,
	device: string?,
	here: boolean?,
	status: status.Kind?,
	-- (How many of its conversation's messages the person has not read: the
	-- numeral its row says beside its state.)
	unread: number?,
	-- (Its conversation's threads running now: its subagents and its working
	-- side chats. Its row's background mark says so, with the count beside it.)
	subagents: number?,
}

export type Props = {
	bot: () -> Bot,
	selected: (() -> boolean)?,
	on_click: (() -> ())?,
	compact: boolean?,
	-- (One more chat with this bot: the `+` at the row's end, issue #180.)
	on_new_chat: (() -> ())?,
}

-- One chat the person talks to a bot in (issue #180): its own title, state and
-- unread count, and how many of its threads run now (its background mark's
-- count, not a row of its own: issue #211).
export type Chat = {
	id: string,
	title: string?,
	status: status.Kind?,
	unread: number?,
	subagents: number?,
	-- (When it last moved: its last message, else when it was made. The
	-- branch's order is this, newest first, the id as the tiebreak.)
	updated: number?,
	created: number?,
}

export type BranchProps = {
	bot: () -> Bot,
	chats: (() -> { Chat })?,
	selected: (() -> boolean)?,
	-- (Which session is open, by id: any chat of the bot is picked out like
	-- any other row, not only the main conversation.)
	open: ((id: string) -> boolean)?,
	on_click: (() -> ())?,
	compact: boolean?,
	on_new_chat: (() -> ())?,
	-- (A chat of it opened: the chat's own conversation.)
	on_chat: ((chat: Chat) -> ())?,
	-- (A chat of it archived from its corner, as a session row's archive is:
	-- the chat's own id.)
	on_archive: ((id: string) -> ())?,
	-- (A chat's menu on a secondary click, by its id: the Chat section's
	-- own session menu, entries and all (issue #224).)
	menu: ((id: string) -> { ContextMenu.Entry }?)?,
	-- (The bot's own row's menu on a secondary click, given the bot: the
	-- items of a session's menu that mean something for a bot (issue #224).)
	menu_bot: ((bot: Bot) -> { ContextMenu.Entry }?)?,
}

-- What stands in its corner: the state's glyph, and nothing while it has
-- no state. The glyph follows the state in place (the kind is read when it
-- is drawn, not fixed as the corner is built: a row built while working
-- showed the ring forever, issue #161). It is the row's one word on its
-- state (issue #249: the text pill beside it said the same thing again).
-- Not its context: the ring read as noise in a row already dense with the
-- bot's name, handle, state and running threads (issue #59), so the bot's
-- context shows only where context has a surface of its own.
--
-- The corner is the slot a sidebar row keeps for its end, held whether or not
-- there is a state: the ring's own 14 points, the first of the marks at the
-- inside of the `+` that ends the row, so the `+` stays where it is as the
-- state comes and goes and the ring never sits on the row's rounded edge
-- (issue #222). A bot's row cannot wear `SessionRow.state`'s 16-point box: the
-- row is already at the identity it can spare at the sidebar's narrowest (issue
-- #104), and the extra points were the name's.
--
-- The corner is the first of the marks, not the last: held empty just inside
-- the `+`, it stood between the counts and the `+`, and a row with a count of
-- running threads and no state of its own ended its marks on an empty slot's
-- 14 points — a gap uneven with every row that has a state (issue #280). The
-- marks stand inside the slot now, the last of them flush with the `+`, so the
-- room right of a mark is the same whether the bot has a state or not.
--
-- The glyph is a picture, `aria_hidden`; the corner carries the state's name
-- itself, as `SessionRow.state` does (`status.KINDS[kind].long`), so a reader
-- that cannot see the ring or the check still hears which state the row is in
-- now that the pill that said it in words is gone (issue #249). A name is a
-- string where a tooltip is, not a binding, so the corner is made again for
-- the kind it now shows — its glyph and its name move together.
local function corner(bot: () -> Bot): Node
	local function corner_build(kind: string): Node
		-- (Its done check steps aside where its unread count already says the
		-- chat went unread — the same news twice — and the slot is held
		-- empty, as it is with no state at all (issue #226).)
		if kind == "none" then
			return ui.div { w = 14, h = SessionRow.SLOT, id = `bot-corner-{bot().id}` }
		end
		local name = status.KINDS[kind :: status.Kind].long
		return ui.row {
			w = 14,
			h = SessionRow.SLOT,
			items = "center",
			justify = "center",
			id = `bot-corner-{bot().id}`,
			label = name,
			tooltip = name,
			status.StatusIcon {
				kind = kind :: status.Kind,
				size = 14,
			},
		}
	end
	return ui.presence(function(): string
		local b = bot()
		if b.status == nil or (b.status == "done" and (b.unread or 0) > 0) then
			return "none"
		end
		return b.status
	end, corner_build)
end

-- Its avatar: the placeholder every bot starts with, a wash drawn from its
-- id as a person's is.
function M.avatar(id: string, name: string, size: number?): Node
	return Avatar { seed = id, size = size or 22, label = name }
end

function M.BotRow(props: Props): Node
	local bot = props.bot
	local compact = props.compact == true
	local function name(): string
		return bot().name
	end
	local function strong(): boolean
		return props.selected ~= nil and props.selected()
	end
	-- (Its words across the row's middle (issue #212): one line, centred in
	-- the row whatever the glyph beside it is tall. The leading slot is as
	-- tall as the row, so a block that merely starts at its top would sit
	-- above the text of every other row.)
	-- (Its trailing inset, as every row's line has one (`SessionRow.line`'s
	-- `pr`): what trails its words — its state, its unread count, its `+` —
	-- ends at the same 8 points from the row's edge a session row's corner
	-- does, so no mark of it stands on the row's rounded edge (issue #222).)
	local words = ui.column {
		w_full = true,
		h_full = true,
		justify = "center",
		pr = "$space.2",
		gap = "$zeron.space.hair",
		ui.row {
			w_full = true,
			items = "center",
			gap = "$zeron.space.tight",
			-- (Its identity, as one unit: its name and, directly beside it,
			-- its handle (issue #104). It is what gives way as the row
			-- narrows — its name fades first, then the handle is clipped at
			-- this box's edge — and what the trailing indicators never
			-- touch: the row's free width opens after it, in the spacer
			-- below, not between the name and the handle.)
			ui.row {
				shrink = 1,
				min_w = 0,
				overflow = "hidden",
				items = "center",
				gap = "$zeron.space.tight",
				-- (Its name, faded where it is cut: the width it can take is
				-- what the handle leaves, and no more.)
				SessionRow.label(name, strong),
				if compact
					then nil
					-- (Its handle beside its name rather than under it: the
					-- second line was mostly the name again, lowercased, and
					-- cost the row a whole line of height. It keeps its own
					-- width: the name is what fades.)
					else FadeText {
						function(): string
							return `@{bot().handle}`
						end,
						shrink = 0,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
			},
			-- (The row's free width, between the identity and what trails
			-- it: the running threads and the corner keep the row's far
			-- edge, so where they are never moves the handle.)
			ui.div { grow = 1, min_w = 0 },
			-- (What trails its identity, held at its own width: the row
			-- narrows the name and the handle before it takes any of
			-- these, so none of them is drawn over the words.)
			ui.row {
				shrink = 0,
				items = "center",
				-- (No gap of its own: one small gap stands between the marks
				-- inside, and the `+` stands flush against the last mark
				-- that shows, as the corner stood flush against it before
				-- (issue #280).)
				gap = 0,
				ui.row {
					shrink = 0,
					items = "center",
					gap = "$zeron.space.tight",
					-- (Its state in its 14-point slot, held whether or not the
					-- bot has one, and the first of its marks: the marks stand
					-- inside the slot, so the mark beside the `+` is always
					-- one of them and never an empty slot (issue #280). Held
					-- where it is, so a state coming or going moves none of
					-- them, nor the words, nor the `+` (issue #222).)
					corner(bot),
					-- (Where it runs, when it isn't here: the row says so rather
					-- than offering a conversation it cannot open.)
					if compact
						then nil
						else ui.show(function(): boolean
							return bot().here == false
						end, Icon { name = "monitor", size = 12, color = "$text.tertiary" }),
					-- (How many of its conversation's messages wait unread: the
					-- engine counts them for every device, and reading the chat
					-- anywhere clears them.)
					SessionRow.unread(function(): number
						return bot().unread or 0
					end),
					-- (How many of its conversation's threads run now, where an
					-- activity row's ring stands: what a bot's row could not say
					-- while its conversation was the only row carrying it, issue
					-- #24.)
					SessionRow.subagents(function(): number
						return bot().subagents or 0
					end),
				},
				-- (One more chat with it: the control that makes one, issue
				-- #180. The row's last box, always, after every mark the row
				-- says itself — its running threads, its unread count, its
				-- corner's glyph — so where the `+` stands never depends on
				-- which of those are showing (issue #249): its box ends at the
				-- line's trailing pad, where a chat's state ends too, the one
				-- inset every mark of a row's end shares (issue #222).)
				if compact or props.on_new_chat == nil
					then nil
					else IconButton.IconButton {
						icon = "plus",
						label = locale.t("ds.bot_row.new_chat"),
						tooltip = locale.s("ds.bot_row.new_chat"),
						size = "sm",
						tone = "quiet",
						id = `bot-new-chat-{bot().id}`,
						on_click = function()
							(props.on_new_chat :: any)()
						end,
					},
			},
		},
	}
	return SessionRow.Frame {
		name = name,
		leads = function(): boolean
			return true
		end,
		lead = M.avatar(bot().id, bot().name),
		words = words,
		-- (One line, as an activity row: the handle rides beside the name
		-- instead of under it, so the row no longer needs a second line.)
		h = function(): number
			return SessionRow.SLOT
		end,
		-- (Across the row's middle, not hugging its top: what the row holds
		-- is no taller than its leading slot.)
		center = true,
		selected = props.selected,
		on_click = props.on_click,
		class = "bot-row",
	}
end

-- Where the bots' rows start their branches: the centre of the row's leading
-- slot (a 22-point avatar in the row's 30). A branch's gutter is this plus the
-- elbow, 21 — the one indent step the sidebar's tree uses, so a chat's glyph
-- and words stand where a session row's under a project do (issue #212).
local BOT_TRUNK = SessionRow.SLOT / 2
-- (Where a row's elbow ends, a little before what starts the row — the break
-- a session row under its group keeps between the branch's tip and its mark
-- (ds/session_row's `on_tree`, `lead_at`): at a chat's 14-point glyph, centred
-- in the row's slot.)
local MARK_LEAD = (SessionRow.SLOT - 14) / 2

-- A chat's row, hung off the bot's trunk (issue #180).
local function chat_tree(last: () -> boolean): SessionRow.Tree
	return {
		trunk = function(): number
			return BOT_TRUNK
		end,
		last = last,
		through = function(): { number }
			return {}
		end,
	}
end

-- A bot's own row, and under it the additional chats the person talks to it
-- in — issue #180's tree, and chats only (issue #211). The bot's row is where
-- the bot is opened (its main conversation), a chat's where that chat is
-- (issue #220).
function M.BotBranch(props: BranchProps): Node
	local bot = props.bot
	local compact = props.compact == true
	-- (Its chats as the shell hands them over, newest first — the rule the
	-- phone's bot rows settled for the same branch (ADR 0033's #227 revision,
	-- and ADR 0043's #259 revision): by when they last moved, the id as the
	-- tiebreak. The engine lists a bot's chats in the order they were made, so
	-- kept as they came, the newest sat at the bottom of the branch, under
	-- everything the person had already read past. The rows are drawn from
	-- this list and the branch's last row is read from it, so the tree's line
	-- still ends at the bottom chat. Reordering is the list's own: a chat that
	-- moves — or a chat made now — takes its place whether or not it was here
	-- when the branch was first built.)
	local function listed(): { Chat }
		local now = props.chats
		local out: { Chat } = table.clone(if now then now() else {})
		table.sort(out, function(a: Chat, b: Chat): boolean
			local x, y = a.updated or a.created or 0, b.updated or b.created or 0
			if x ~= y then
				return x > y
			end
			return a.id < b.id
		end)
		return out
	end
	-- (Its chats, followed in place, so a chat made under the bot appears —
	-- in its own place, newest first — without the row being built again.)
	local chat_list = ui.computed(listed)
	local function current(c: Chat): Chat
		for _, now in listed() do
			if now.id == c.id then
				return now
			end
		end
		return c
	end
	local function chat_row(c: Chat, last: () -> boolean): Node
		local tree = chat_tree(last)
		-- (Its own pointer, as a session row's: what trails its words turns
		-- to its archive while it is rested on.)
		local hovered = ui.use_state(false)
		local body = SessionRow.Frame {
			name = function(): string
				return current(c).title or ""
			end,
			leads = function(): boolean
				return true
			end,
			lead = Icon { name = "chat-round-line", size = 14, color = "$text.secondary" },
			-- (Its words on the tree's one baseline, as the bot's row above: a
			-- line centred in the row, not left at its top (issue #212).)
			words = ui.column {
				w_full = true,
				h_full = true,
				justify = "center",
				-- (The row's trailing inset, as the bot's row above: its state
				-- and its unread count end 8 points in from its edge, where a
				-- session row's corner does (issue #222).)
				pr = "$space.2",
				gap = 0,
				ui.row {
					w_full = true,
					items = "center",
					gap = "$zeron.space.tight",
					SessionRow.label(function(): string
						return current(c).title or ""
					end, function(): boolean
						return current(c).status ~= nil
					end),
					ui.div { grow = 1, min_w = 0 },
					SessionRow.unread(function(): number
						return current(c).unread or 0
					end),
					-- (How many of its threads run now, as the bot's own row says it:
					-- the background mark and its count, between the unread count
					-- and the corner (issue #233).)
					SessionRow.subagents(function(): number
						return current(c).subagents or 0
					end),
					-- (Its state in the row's corner slot, the box held when it has
					-- none: the spinner is centred on the row's middle and the
					-- unread count beside it does not move as it comes and goes
					-- (issue #222). Under the pointer the corner is the chat's
					-- archive, as a session row's is (issue #223).)
					SessionRow.Corner {
						cur = function(): SessionRow.Session
							local now = current(c)
							return { id = now.id, title = now.title or "", status = now.status, unread = now.unread }
						end,
						hovered = hovered,
						action = if props.on_archive
							then SessionRow.corner_button("ds.sidebar.archive", "archive-minimalistic", function()
								(props.on_archive :: any)(c.id)
							end)
							else nil,
					},
				},
			},
			h = SessionRow.SLOT,
			hovered = hovered,
			center = true,
			indent = function(): number
				return SessionRow.gutter(tree)
			end,
			-- (Which chat is open, by id: the main conversation is no chat row
			-- here, so this asks only about the ones that hang under the bot,
			-- issue #220.)
			selected = if props.open
				then function(): boolean
					return (props.open :: any)(c.id)
				end
				else nil,
			on_click = if props.on_chat
				then function()
					(props.on_chat :: any)(current(c))
				end
				else nil,
			class = "bot-chat-row",
			id = `bot-chat-{c.id}`,
		}
		-- (Its menu on a secondary click: the shell's session menu, by id, as a
		-- person's own row takes it — the Chat section's own entries, issue
		-- #224.)
		local menu = props.menu
		if menu then
			body = ContextMenu {
				label = locale.t("ds.sidebar.session_actions"),
				ring = "$radius.md",
				w_full = true,
				shrink = 0,
				items = function(): any
					return (menu :: any)(c.id)
				end,
				body,
			}
		end
		return SessionRow.on_tree(body, function(): SessionRow.Tree
			return tree
		end, function(): number
			return MARK_LEAD
		end, 0, `bot-chat-{c.id}-line`)
	end
	local function chat_branch(c: Chat): Node
		local function is_last(): boolean
			local all = listed()
			return #all > 0 and all[#all].id == c.id
		end
		return ui.column {
			id = `bot-chat-{c.id}-branch`,
			w_full = true,
			shrink = 0,
			gap = 0,
			chat_row(c, is_last),
		}
	end
	local row: Node = M.BotRow {
		bot = bot,
		selected = props.selected,
		on_click = props.on_click,
		compact = compact,
		on_new_chat = props.on_new_chat,
	}
	-- (The bot's own menu on a secondary click, as a session row's: opened on
	-- the row it is about, at the pointer, issue #224.)
	local menu_bot = props.menu_bot
	if menu_bot then
		row = ContextMenu {
			label = locale.t("ds.bot_row.actions"),
			ring = "$radius.md",
			w_full = true,
			shrink = 0,
			items = function(): any
				return (menu_bot :: any)(bot())
			end,
			row,
		}
	end
	return ui.column {
		id = `bot-branch-{bot().id}`,
		w_full = true,
		shrink = 0,
		gap = 0,
		row,
		ui.each(chat_list, chat_branch, { key = function(c: Chat): string
			return c.id
		end, w_full = true, gap = 0 }),
	}
end

return M
