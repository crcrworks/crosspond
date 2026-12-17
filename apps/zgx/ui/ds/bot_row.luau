--!strict
-- A bot's row in the sidebar: who it is, and the way into its Dashboard. The
-- bots sit at the top of the sidebar, above the person's sessions (ADR 0009):
-- one row each, drawn as a session's row is — its avatar placeholder in the
-- leading slot, its name, and its `+`. It carries no state and no unread
-- count of its own (issue #575): every chat of the bot is a row under it
-- (#425's Phase 3), so a state or a count on the bot's row would be a second
-- reading of a row already visible. A bot with no visible chat simply shows
-- no state; its work is read on its Dashboard.
--
-- One line tall, as an activity row is (issue #22): its content sits across
-- the row's middle rather than at its top.
--
-- Its name is its whole identity (issue #349): the `@handle` that rode
-- directly after it said the same bot again — the name a person was given
-- and the handle it was made from — and took the width the name needs. What
-- the row gives way with is its name alone: it fades as the row narrows,
-- before any trailing indicator (where it runs, its `+`) gives up a point, so
-- nothing trailing ever draws over it.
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
-- `BotBranch` is the row and what hangs under it: the chats the person talks
-- to the bot in (issue #180: a bot is an identity, a chat is a conversation
-- the person has with it). Clicking the bot's row opens its Dashboard
-- (ADR 0074); every chat the person talks to it in is a row under the row
-- (issue #425's Phase 3). Its `+` makes one more chat (`on_new_chat`); a chat
-- row opens that chat. Threads are execution internals
-- and hang under no row of the sidebar (issue #211): their work is read where
-- it was asked for, in the chat that started them. A chat row's corner is its
-- state at rest and, under the pointer, its archive (`on_archive`), as a
-- session row's corner is (issue #223).
--
-- A bot with no chat draws its row alone (issue #212): no empty branch, no
-- line under it. Its chats sit on the sidebar's one indent
-- grid — a step in from the bot, their glyph where a session row's under a
-- project stands — and every row's words cross the row's own middle, so no
-- row's text sits above another's (issue #212). What a row says at its end
-- ends at the line's trailing pad: a chat's state (a 16-point slot, the box
-- a session row's corner is), and the `+` that ends a bot's row. The bot's
-- row has no corner of its own (issue #575): a chat's slot is held, so a
-- spinner comes and goes without moving anything beside it, and neither a
-- state nor a count moves the `+` (issue #222). A chat's unread count
-- stands in its leading slot in place of its chat icon (issue #728), so
-- the trailing edge keeps only its thread count and its corner, and its
-- title keeps the width the count used to take there.
--
-- `bot`: `{ id, name, handle, conversation?, device?, here? }`. Its state,
-- unread count and running threads are its chats' (issue #575): the bot's row
-- reads none of them, because every chat is a row under it and says its own.
-- A bot with no conversation, or one on a device that is not here, shows what
-- it knows and nothing more.

local Avatar = require("@self/avatar")
local ContextMenu = require("@self/context_menu")
local Icon = require("@self/icon")
local IconButton = require("@self/icon_button")
local SessionRow = require("@self/session_row")
local locale = require("@self/locale")
local status = require("@self/status")

local M = {}

-- A bot's chats, in the order its branch draws them: newest first by when
-- each last moved (its last message, else when it was made), the id as the
-- tiebreak. The same rule the sidebar's branch and the Dashboard's
-- conversations read them by (issue #259), so a step through the sidebar's
-- chats goes the way they are drawn.
function M.chats_in_order(chats: { Chat }): { Chat }
	local out: { Chat } = table.clone(chats)
	table.sort(out, function(a: Chat, b: Chat): boolean
		local x, y = a.updated or a.created or 0, b.updated or b.created or 0
		if x ~= y then
			return x > y
		end
		return a.id < b.id
	end)
	return out
end

export type Bot = {
	id: string,
	name: string,
	-- (Its handle is still the bot's — the name it is addressed by elsewhere —
	-- but its row no longer says it (issue #349).)
	handle: string,
	conversation: string?,
	device: string?,
	here: boolean?,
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
	-- (The chats under its row, hidden while the bots are being reordered so
	-- the bot rows alone stand under the pointer (issue #697).)
	show_chats: (() -> boolean)?,
	-- (Its own row as a drag source among the bots, not its chats: the
	-- sidebar keeps `row_ref` to read where the rows stand as one is dragged
	-- (issue #697).)
	row_ref: any?,
	dragging: (() -> boolean)?,
	on_drag: (() -> any)?,
	drag_preview: (() -> Node)?,
	on_drag_end: ((payload: any, accepted: boolean) -> ())?,
}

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
	-- `pr`): what trails its words — where it runs, its `+` — ends at the same
	-- 8 points from the row's edge a session row's corner does, so no mark of
	-- it stands on the row's rounded edge (issue #222).)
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
			-- (Its name, as the row's whole identity (issue #349): the
			-- handle that stood beside it took the width the name needs,
			-- and the bot's name is what the row is for. It fades where it
			-- is cut, before any of the marks after it gives up a point.)
			SessionRow.label(name, strong),
			-- (The row's free width, between the name and what trails it:
			-- where it runs and its `+` keep the row's far edge, so where they
			-- are never moves the name.)
			ui.div { grow = 1, min_w = 0 },
			-- (What trails its name, held at its own width: the row
			-- narrows the name before it takes any of these, so none of
			-- them is drawn over the words.)
			ui.row {
				shrink = 0,
				items = "center",
				-- (What trails its name: where it runs. No state, unread count
				-- or thread count of its own — the chats under it say those
				-- (issues #545, #575).)
				gap = 0,
				ui.row {
					shrink = 0,
					items = "center",
					gap = "$zeron.space.tight",
					-- (Where it runs, when it isn't here: the row says so rather
					-- than offering a conversation it cannot open.)
					if compact
						then nil
						else ui.show(function(): boolean
							return bot().here == false
						end, Icon { name = "monitor", size = 12, color = "$text.tertiary" }),
				},
				-- (One more chat with it: the control that makes one, issue
				-- #180. The row's last box, always, ending at the line's
				-- trailing pad, where a chat's state ends too, the one inset
				-- every mark of a row's end shares (issue #222).)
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
		-- (One line, as an activity row: its name alone, with what trails it
		-- at the row's far edge.)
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

-- A bot's own row, and under it the chats the person talks to it in — issue
-- #180's tree, and chats only (issue #211). The bot's row opens its Dashboard;
-- a chat's row opens that chat.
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
		return M.chats_in_order(if now then now() else {})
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
			-- (Its leading slot: the unread badge in place of the chat icon
			-- while it has unread messages (issue #728) — the badge is the
			-- mark a person scans for, and its old trailing place, beside
			-- the thread count, took width the title needs. Read, the slot
			-- keeps its chat icon, centred where the badge stood.)
			lead = ui.show(function(): boolean
				return (current(c).unread or 0) > 0
			end, SessionRow.unread(function(): number
				return current(c).unread or 0
			end), Icon { name = "chat-round-line", size = 14, color = "$text.secondary" }),
			-- (Its words on the tree's one baseline, as the bot's row above: a
			-- line centred in the row, not left at its top (issue #212).)
			words = ui.column {
				w_full = true,
				h_full = true,
				justify = "center",
				-- (The row's trailing inset, as the bot's row above: its state
				-- ends 8 points in from its edge, where a session row's
				-- corner does (issue #222); its unread count is in its
				-- leading slot instead (issue #728).)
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
					-- (How many of its threads run now: the background mark and its
					-- count, between its title and the corner (issue #233).
					-- The count is the chat's own — the bot's row above carries none
					-- (issue #545): it is this conversation that runs them.)
					SessionRow.subagents(function(): number
						return current(c).subagents or 0
					end),
					-- (Its state in the row's corner slot, the box held when it has
					-- none: the spinner is centred on the row's middle, and
					-- nothing beside it moves as it comes and goes (issue #222).
					-- Under the pointer the corner is the chat's archive, as a
					-- session row's is (issue #223).)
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
	-- (Its row, dragged among the bots: the drag lives on the row alone, not
	-- on the chats under it.)
	local row_node: Node = row
	if props.on_drag then
		local wrap: { [any]: any } = {
			ref = props.row_ref,
			w_full = true,
			shrink = 0,
			on_drag = props.on_drag,
			drag_preview = props.drag_preview,
			on_drag_end = props.on_drag_end,
			opacity = function(): number
				return if props.dragging and props.dragging() then 0.4 else 1
			end,
			row,
		}
		row_node = ui.div(wrap)
	end
	local function chat_rows(): Node
		return ui.each(chat_list, chat_branch, { key = function(c: Chat): string
			return c.id
		end, w_full = true, gap = 0 })
	end
	local chats: Node = if props.show_chats then ui.show(props.show_chats, chat_rows) else chat_rows()
	return ui.column {
		id = `bot-branch-{bot().id}`,
		w_full = true,
		shrink = 0,
		gap = 0,
		row_node,
		chats,
	}
end

return M
