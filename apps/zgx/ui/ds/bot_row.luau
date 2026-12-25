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
-- More chats than fit show as the first five and a pager row ("Show N more",
-- then "Show less" once opened, issue #797), the sidebar keeping which bots
-- are opened in its `expanded` state. A chat with unread messages or a
-- running thread stays shown past the first five (issue #989).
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
local EditorMenu = require("@self/editor_menu")
local Icon = require("@self/icon")
local IconButton = require("@self/icon_button")
local SessionRow = require("@self/session_row")
local locale = require("@self/locale")
local status = require("@self/status")

local M = {}

-- The page's split chats (screens/shell/split, which keeps these): whether a
-- chat is in the split showing (its row reads as open), and whether a chat is
-- being dragged (the split shows where it can land).
local split_grouped = ui.shared("split.grouped", {} :: { string })
local split_dragging = ui.shared("split.dragging", false)
local function in_split(id: string): boolean
	return table.find(split_grouped:get(), id) ~= nil
end

-- How many of a bot's chats show before the rest fold under "Show N more"
-- (issue #797): the same count the phone's bot rows show (BotChildRowVM).
M.SHOWN_WHEN_COLLAPSED = 5

-- The key a bot's "Show N more" fold keeps in the sidebar's `expanded` map.
function M.more_key(bot_id: string): string
	return `bot:{bot_id}`
end

-- A chat that stays in the branch past the folded limit: it has unread
-- messages or a thread running under it (issue #989).
local function kept_past_fold(c: Chat): boolean
	return (c.unread or 0) > 0 or (c.subagents or 0) > 0
end

-- A bot's chats as its branch draws them: the whole list when opened, or its
-- first few with the rest folded under the pager, keeping any chat with
-- unread messages or a running thread in its place (issue #989).
function M.shown_chats(chats: { Chat }, whole: boolean): { Chat }
	if whole or #chats <= M.SHOWN_WHEN_COLLAPSED then
		return chats
	end
	local out: { Chat } = {}
	for i, c in chats do
		if i <= M.SHOWN_WHEN_COLLAPSED or kept_past_fold(c) then
			table.insert(out, c)
		end
	end
	return out
end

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
	-- (Whether the chat `+` would open already has a draft in it (issue
	-- #800): a dot at the `+`'s top-right corner says so, out of the flow,
	-- so the `+` never moves for it.)
	new_chat_draft: (() -> boolean)?,
	-- (Whether its chats are folded away whole (issue #1086): an arrow at
	-- the row's leftmost opens them again.)
	collapsed: (() -> boolean)?,
	on_expand: (() -> ())?,
}

-- One chat the person talks to a bot in (issue #180): its own title, state and
-- unread count, and how many of its threads run now (its background mark's
-- count, not a row of its own: issue #211).
export type Chat = {
	id: string,
	title: string?,
	status: status.Kind?,
	-- (Its corner at rest when idle: nothing for when it last moved (issue
	-- #761); while asleep, when it wakes — as a session row's `time`.)
	time: (number | string)?,
	unread: number?,
	subagents: number?,
	-- (When it last moved: its last message, else when it was made. The
	-- branch's order is this, newest first, the id as the tiebreak.)
	updated: number?,
	created: number?,
	-- (The Activity view's Sleep/Wake state, as sessions carry it.)
	sleep_until: number?,
	woke: number?,
	shelf: string?,
	rank: number?,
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
	-- (Whether the chat `+` would open already has a draft in it (issue
	-- #800): the dot on the `+`, as `Props.new_chat_draft`.)
	new_chat_draft: (() -> boolean)?,
	-- (A chat of it opened: the chat's own conversation.)
	on_chat: ((chat: Chat) -> ())?,
	-- (A chat of it archived from its corner, as a session row's archive is:
	-- the chat's own id.)
	on_archive: ((id: string) -> ())?,
	-- (A chat's menu on a secondary click, by its id: the Chat section's
	-- own session menu, entries and all (issue #224).)
	menu: ((id: string) -> { ContextMenu.Entry }?)?,
	-- (The menu of several chats picked out together, by their ids in the
	-- sidebar's order.)
	menu_many: ((ids: { string }) -> { ContextMenu.Entry }?)?,
	-- (Which chats are picked out together, by id, and how a Shift-click
	-- changes that, as a session row's are.)
	marked: State<{ [string]: boolean }>?,
	mark_through: ((id: string) -> ())?,
	unmark_all: (() -> ())?,
	-- (The ids picked out, in the sidebar's order: what `menu_many` gets.)
	picked_ids: (() -> { string })?,
	-- (The chat renamed in its row (a double click starts it, as a session
	-- row's does), and where the new name goes.)
	renaming_session: State<string?>?,
	on_rename: ((id: string, title: string) -> ())?,
	-- (The chat's hover card, as a session row's: rest on it and the caller
	-- shows its card beside the row's box; a press puts it away.)
	card_rest: ((id: string, el: any) -> ())?,
	card_leave: ((id: string) -> ())?,
	card_hide: ((cold: boolean?) -> ())?,
	-- (The bot's own row's menu on a secondary click, given the bot: the
	-- items of a session's menu that mean something for a bot (issue #224).)
	menu_bot: ((bot: Bot) -> { ContextMenu.Entry }?)?,
	-- (The chats under its row, hidden while the bots are being reordered so
	-- the bot rows alone stand under the pointer (issue #697).)
	show_chats: (() -> boolean)?,
	-- (The bots whose whole branch is open, by `more_key`: shared with the
	-- sidebar so a reload keeps it and the keyboard step skips the folded
	-- chats, issue #797.)
	expanded: State<{ [string]: boolean }>?,
	-- (The bots whose chats are folded away whole, by bot id (issue #1086):
	-- kept apart from `expanded`, so folding and "Show N more" never rewrite
	-- each other's state.)
	collapsed: State<{ [string]: boolean }>?,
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
function M.avatar(id: string, name: string, size: number?, node_id: string?): Node
	return Avatar { seed = id, size = size or 22, label = name, id = node_id }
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
		-- (Past the leading slot by half a step (issue #776): its 22-point
		-- avatar centred in the 30-point slot already ends 4 points before
		-- the name could start, half the `$space.2` every other avatar and
		-- its name keep (a person's row, a speaker card, this row's own drag
		-- preview). With this the name stands 8 past the avatar, as a
		-- session row's title stands 8 past its centred mark.)
		pl = "$space.1",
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
					else ui.div {
						shrink = 0,
						relative = true,
						IconButton.IconButton {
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
						-- (A draft waits in the chat `+` would open (issue #800):
						-- a small round dot over the `+`'s top-right corner, out
						-- of the flow so the row's measures never move for it.)
						ui.show(function(): boolean
							return props.new_chat_draft ~= nil and (props.new_chat_draft :: () -> boolean)()
						end, ui.div {
							id = `bot-new-chat-draft-{bot().id}`,
							class = "bot-new-chat-draft-dot",
							absolute = true,
							top = 1,
							right = 1,
							w = 6,
							h = 6,
							rounded = "$radius.full",
							bg = "$accent",
							pointer_events = "none",
						}),
					},
			},
		},
	}
	-- (Folded away, a quiet 12-point arrow at the row's very left says so
	-- and opens the chats again (issue #1086), as the pager's chevron does;
	-- not folded, the row is as it was.)
	local before: Node? = nil
	if props.collapsed and props.on_expand then
		local closed = props.collapsed
		local expand = props.on_expand
		before = ui.show(closed, IconButton.IconButton {
			label = function(): string
				return locale.s("ds.bot_row.expand_chats", { name = bot().name })
			end,
			tooltip = false,
			size = "sm",
			tone = "quiet",
			id = `bot-expand-{bot().id}`,
			on_click = function()
				(expand :: any)()
			end,
			Icon { name = "alt-arrow-right", size = 12 },
		})
	end
	return SessionRow.Frame {
		name = name,
		leads = function(): boolean
			return true
		end,
		lead = M.avatar(bot().id, bot().name, nil, `bot-avatar-{bot().id}`),
		before = before,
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
-- (The whole branch gutter, the trunk and its margins: the tree line's hit
-- band and the left inset of a chat's wash (issue #1086).)
local BOT_GUTTER = BOT_TRUNK + SessionRow.BEND + SessionRow.REACH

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
	-- (The chat renamed in its row, and the chat being dragged: the caller's
	-- state where it has one, else the branch's own.)
	local renaming: State<string?> = props.renaming_session or ui.use_state(nil :: string?)
	local dragging_chat = ui.use_state(nil :: string?)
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
	-- (Whether this bot's whole branch is open, past the first few chats.)
	local expanded: State<{ [string]: boolean }> = props.expanded or ui.use_state({} :: { [string]: boolean })
	local function whole(): boolean
		return expanded:get()[M.more_key(bot().id)] == true
	end
	local function hidden(): number
		local all = listed()
		return #all - #M.shown_chats(all, false)
	end
	local function paged(): boolean
		return hidden() > 0
	end
	local function toggle_whole()
		local key = M.more_key(bot().id)
		local next = table.clone(expanded:peek())
		next[key] = if whole() then nil else true
		expanded:set(next)
	end
	-- (Whether this bot's chats are folded away whole (issue #1086). Its own
	-- state, not the pager's: folding leaves `expanded` alone, so opening
	-- brings back the same five or all of them it had before.)
	local collapsed: State<{ [string]: boolean }> = props.collapsed or ui.use_state({} :: { [string]: boolean })
	local function closed(): boolean
		return collapsed:get()[bot().id] == true
	end
	local function fold(on: boolean)
		local id = bot().id
		local next = table.clone(collapsed:peek())
		next[id] = if on then true else nil
		collapsed:set(next)
	end
	-- (The line follows the pointer across the whole branch, so every row's
	-- branch draws a breath firmer while the hit band is rested on; quiet,
	-- as the band's own wash is, so the wide gutter does not shout.)
	local tree_hover = ui.use_state(false)
	local function tree_ink(): string
		return if tree_hover:get() then "$zeron.tree_fold.ink" else "$zeron.tree"
	end
	local function collapse()
		tree_hover:set(false)
		fold(true)
	end
	local function expand()
		tree_hover:set(false)
		fold(false)
	end
	-- (Its chats, followed in place, so a chat made under the bot appears —
	-- in its own place, newest first — without the row being built again.
	-- Folded away whole, none shows; the pager's state is untouched.)
	local chat_list = ui.computed(function(): { Chat }
		if closed() then
			return {}
		end
		return M.shown_chats(listed(), whole())
	end)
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
		local marked = props.marked
		local function is_open(): boolean
			return (props.open ~= nil and (props.open :: any)(c.id)) or in_split(c.id)
		end
		local function picked(): boolean
			return marked ~= nil and marked:get()[c.id] == true
		end
		local function any_marked(): boolean
			return marked ~= nil and next(marked:get()) ~= nil
		end
		local function strong(): boolean
			local now = current(c)
			return now.status ~= nil or is_open() or picked()
		end
		-- (What gives the row a highlight pill: picked out, open quieter, or
		-- under the pointer. The branch stops at the gutter while one shows.)
		local function selected_now(): boolean
			if marked ~= nil and any_marked() then
				return picked()
			end
			return is_open()
		end
		local function washed(): boolean
			return selected_now() or is_open() or hovered:get()
		end
		-- (Its title, or (renamed in its row) a field over it: the title
		-- selected, ↩ or leaving it keeps a changed name, Esc keeps the old.)
		local function editing(): boolean
			return renaming:get() == c.id
		end
		local draft = ui.use_state(c.title or "")
		local function rename_done(keep: boolean)
			if renaming:peek() ~= c.id then
				return
			end
			renaming:set(nil)
			local v = string.match(draft:peek(), "^%s*(.-)%s*$") or ""
			if keep and v ~= (current(c).title or "") and props.on_rename then
				(props.on_rename :: any)(c.id, v)
			end
		end
		local title: Node = ui.show(
			editing,
			ui.input(EditorMenu.on({
				value = draft,
				label = locale.t("ds.sidebar.session_name"),
				placeholder = locale.t("ds.sidebar.session_name"),
				grow = 1,
				min_w = 0,
				h = 20,
				px = 0,
				border = 0,
				bg = "#00000000",
				focus = { border = 0, outline = 0 },
				text_size = "$font.size.md",
				weight = "$font.weight.medium",
				color = "$text.primary",
				select_on_focus = true,
				on_key = function(e): boolean
					if e.key == "Enter" then
						rename_done(true)
						return true
					elseif e.key == "Escape" then
						rename_done(false)
						return true
					end
					return false
				end,
				on_blur = function()
					rename_done(true)
				end,
				on_mount = function(el)
					draft:set(current(c).title or "")
					if el:focus() then
						return
					end
					local tries = 0
					local function take()
						if renaming:peek() ~= c.id then
							return
						end
						tries += 1
						if not el:focus() and tries < 10 then
							ui.after(16, take)
						end
					end
					ui.after(16, take)
				end,
			})),
			SessionRow.label(function(): string
				return current(c).title or ""
			end, strong)
		)
		-- (Its card, as the pointer rests on it or leaves: the sidebar's own
		-- card rules, so a bot's chat shows the same card a session does.)
		local card_ref = ui.ref()
		if props.card_rest or props.card_leave then
			local was = false
			ui.effect(function()
				local on = hovered:get()
				if on and not was then
					if props.card_rest then
						(props.card_rest :: any)(c.id, card_ref)
					end
				elseif was and not on then
					if props.card_leave then
						(props.card_leave :: any)(c.id)
					end
				end
				was = on
			end)
			ui.on_cleanup(function()
				if props.card_leave then
					(props.card_leave :: any)(c.id)
				end
			end)
		end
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
					title,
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
							return { id = now.id, title = now.title or "", status = now.status, unread = now.unread, time = now.time or now.updated }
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
			-- (The gutter is the wrapper's left padding, not an indent inside:
			-- the row's wash starts past the tree line, never over it, issue
			-- #1086.)
			-- (Some picked out: they're what's selected, the one open quieter;
			-- otherwise open by its own id, or because it is in the split.)
			selected = selected_now,
			current = if marked then is_open else nil,
			on_click = function(e: any)
				if marked ~= nil and e ~= nil and e.shift and props.mark_through then
					(props.mark_through :: any)(c.id)
					return
				end
				if props.unmark_all then
					(props.unmark_all :: any)()
				end
				if props.on_chat then
					(props.on_chat :: any)(current(c))
				end
			end,
			class = "bot-chat-row",
			id = `bot-chat-{c.id}`,
		}
		-- (A press puts its card away and starts an inline rename on a double
		-- click (not with ⇧ held, which picks it out), as a session row's
		-- does; the field opens once the click is over.)
		body = ui.div {
			ref = card_ref,
			w_full = true,
			shrink = 0,
			relative = true,
			-- (The tree's gutter stays outside the row, so selection and hover
			-- light up to the right of the line and leave it visible, issue
			-- #1086.)
			pl = ui.raw(BOT_GUTTER, "under the tree's gutter, past the line"),
			on_press = function(e: PointerEvent)
				if props.card_hide then
					(props.card_hide :: any)(true)
				end
				if e.clicks == 2 and not e.shift and props.on_rename then
					ui.after(0, function()
						renaming:set(c.id)
					end)
				end
			end,
			body,
		}
		-- (Its menu on a secondary click: the shell's session menu, by id, as a
		-- person's own row takes it — the Chat section's own entries, issue
		-- #224. On one of several picked out, theirs; on another, its own and
		-- they're let go.)
		local menu, menu_many = props.menu, props.menu_many
		if menu then
			body = ContextMenu {
				label = locale.t("ds.sidebar.session_actions"),
				ring = "$radius.md",
				w_full = true,
				shrink = 0,
				items = function(): any
					if marked and menu_many then
						local all = marked:peek()
						if all[c.id] then
							local ids: { string } = {}
							if props.picked_ids then
								ids = (props.picked_ids :: any)()
							else
								for id in all do
									table.insert(ids, id)
								end
							end
							if #ids > 1 then
								return (menu_many :: any)(ids)
							end
						elseif props.unmark_all then
							(props.unmark_all :: any)()
						end
					end
					return (menu :: any)(c.id)
				end,
				body,
			}
		end
		local with_tree = SessionRow.on_tree(body, function(): SessionRow.Tree
			return tree
		end, function(): number
			return MARK_LEAD
		end, 0, `bot-chat-{c.id}-line`, tree_ink, washed)
		-- (Dragged by its row: a chat joins a session tab or a split pane,
		-- carrying `{ session = c.id }` as a session row does; its preview is
		-- the row it lifted from.)
		local row_ref = ui.ref()
		local function dragged(): boolean
			return dragging_chat:get() == c.id
		end
		return ui.div {
			ref = row_ref,
			w_full = true,
			shrink = 0,
			opacity = function(): number
				return if dragged() then 0 else 1
			end,
			on_drag = function(): any
				dragging_chat:set(c.id)
				split_dragging:set(true)
				return { session = c.id }
			end,
			drag_preview = function(): Node
				local r = row_ref:peek()
				local now = current(c)
				local w = if r and r.width and r.width > 0 then r.width else 220
				return ui.row {
					w = w,
					h = SessionRow.SLOT,
					shrink = 0,
					items = "start",
					rounded = "$radius.md",
					bg = "$background",
					shadow = "$shadow.sm",
					ui.div {
						w = SessionRow.SLOT,
						h = SessionRow.SLOT,
						shrink = 0,
						items = "center",
						justify = "center",
						color = "$text.secondary",
						Icon { name = "chat-round-line", size = 14, color = "$text.secondary" },
					},
					SessionRow.line(SessionRow.label(function(): string
						return now.title or ""
					end)),
				}
			end,
			on_drag_end = function(_payload: any, _accepted: boolean)
				dragging_chat:set(nil)
				split_dragging:set(false)
			end,
			with_tree,
		}
	end
	local function chat_branch(c: Chat): Node
		local function is_last(): boolean
			if paged() then
				return false
			end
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
		new_chat_draft = props.new_chat_draft,
		collapsed = closed,
		on_expand = expand,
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
	-- (The rest of the branch folded behind "Show N more" (issue #797): a
	-- quiet row on the bot's own trunk, as a group's pager under its
	-- project's.)
	local function more_row(): Node
		local says = SessionRow.pager_says(whole, hidden)
		local tree = chat_tree(function(): boolean
			return true
		end)
		local hovered = ui.use_state(false)
		local body = SessionRow.Frame {
			name = says,
			leads = function(): boolean
				return true
			end,
			lead = SessionRow.pager_lead(whole),
			words = SessionRow.pager_words(says),
			h = SessionRow.SLOT,
			hovered = hovered,
			center = true,
			on_click = toggle_whole,
			class = "bot-more-row",
			id = `bot-more-{bot().id}`,
		}
		local padded = ui.div {
			w_full = true,
			shrink = 0,
			pl = ui.raw(BOT_GUTTER, "under the tree's gutter, past the line"),
			body,
		}
		return SessionRow.on_tree(padded, function(): SessionRow.Tree
			return tree
		end, function(): number
			return MARK_LEAD
		end, 0, `bot-more-{bot().id}-line`, tree_ink, function(): boolean
			return hovered:get()
		end)
	end
	local function chat_rows(): Node
		return ui.column {
			relative = true,
			w_full = true,
			shrink = 0,
			gap = 0,
			ui.each(chat_list, chat_branch, { key = function(c: Chat): string
				return c.id
			end, w_full = true, gap = 0 }),
			ui.show(paged, more_row),
			-- (The trunk's hit band (issue #1086): the whole gutter beside the
			-- chats, not the one-point line itself, so the pointer does not
			-- have to aim at it. Rested on, the band takes a whisper of ink
			-- and every branch draws a breath firmer; a click folds all its
			-- chats away.)
			ui.show(function(): boolean
				return #listed() > 0
			end, ui.div {
				id = `bot-tree-{bot().id}`,
				class = "bot-tree-hit",
				role = "button",
				label = function(): string
					return locale.s("ds.bot_row.collapse_chats", { name = bot().name })
				end,
				absolute = true,
				left = 0,
				top = 0,
				bottom = 0,
				w = ui.raw(BOT_GUTTER, "the whole gutter around the trunk"),
				rounded = "$radius.sm",
				bg = "#00000000",
				hover = { bg = "$zeron.tree_fold.hover" },
				active = { bg = "$zeron.tree_fold.pressed" },
				cursor = "pointer",
				on_hover = function(inside: boolean)
					tree_hover:set(inside)
				end,
				on_click = collapse,
			}),
		}
	end
	local show_chats = props.show_chats
	local function chats_shown(): boolean
		if closed() then
			return false
		end
		return show_chats == nil or show_chats()
	end
	local chats: Node = ui.show(chats_shown, chat_rows())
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
