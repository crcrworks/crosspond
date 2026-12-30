-- A session's page: its conversation, virtualized (ds/transcript), a reply
-- streaming into it in place, and room at its foot for the composer, which
-- docks there (screens/chat/composer: one composer for the window, its
-- height reported in `chat_dock_h`).
--
-- The session shown follows `id` (a string, a function or a state) or,
-- without one, the route's. Moving to another session watches that one
-- instead: its transcript comes, loading meanwhile, then shows from its
-- end. The page itself stays: only what shows a session's words changes.

local ds = require("@ds")
local T = require("@ds/transcript")
local store = require("@app/screens/chat/store")
local route = require("@app/screens/shell/route")
-- Its side chats and subagents, in a card at the top right (the title
-- bar's "Show session details").
local lanes = require("@app/screens/chat/lanes")
local Forks = require("@app/screens/chat/forks")
local TurnGlue = require("@app/screens/chat/turn_glue")
local shared = require("@app/screens/chat/shared")
local prefs = require("@app/screens/settings/prefs")
local ReplyImages = require("@app/screens/chat/reply_images")
local ReplyAudio = require("@app/screens/chat/audio")
local FileLinks = require("@app/screens/chat/file_links")
local TabLinks = require("@app/screens/chat/tab_links")
local LinkChips = require("@app/screens/chat/link_chips")
local LinkMenu = require("@app/screens/chat/link_menu")
local Find = require("@app/screens/chat/find")
local boundary = require("@app/screens/shell/boundary")
-- A bot's child threads: read again as this conversation moves (the right
-- sidebar's archive lists them, ADR 0009).
local BotThreads = require("@account/bot_threads")
-- The questions this conversation's bot asked and has no answer to yet
-- (issue #79): a strip above the transcript, read as the conversation moves.
local ReplyWaits = require("@account/reply_waits")
local ReplyWait = require("@ds/reply_wait")

-- The pictures replies show, read from the open chat's folder on its device.
local pictures = ReplyImages.for_session(function(): any
	local s = store.session:get()
	return if s and s.state ~= "missing" then s else nil
end)
-- The pictures sent with its messages: on another device, read from there.
local sessions = require("@account/sessions")
-- The subbot identities a thread's words are named by (issue #385), read once
-- as the page mounts: a thread shows its speaker at once, and a page that has
-- seeded its own rows keeps them.
local subbots = require("@account/subbots")
local sent_pictures = ReplyImages.for_attachments(function(): any
	local s = store.session:get()
	if not s or s.state == "missing" then
		return nil
	end
	return { id = s.id, device = s.device, cwd = s.cwd, here = sessions.here:get() }
end)
-- The audio replies name and audio sent with its messages.
local audio = ReplyAudio.for_session(function(): any
	local s = store.session:get()
	return if s and s.state ~= "missing" then s else nil
end)
local sent_audio = ReplyAudio.for_attachments(function(): any
	local s = store.session:get()
	if not s or s.state == "missing" then
		return nil
	end
	return { id = s.id, device = s.device, cwd = s.cwd, here = sessions.here:get() }
end)

export type Id = string | () -> string? | State<string?> | nil

-- The docked composer's geometry and the room the transcript keeps under
-- it (screens/chat/dock: a side chat's tab docks its composer the same).
local Dock = require("@app/screens/chat/dock")

local function resolve(id: Id): () -> string?
	if type(id) == "string" then
		return function()
			return id
		end
	elseif type(id) == "function" then
		return id :: () -> string?
	elseif id ~= nil then
		local s = id :: any
		return function()
			return s:get()
		end
	end
	return function()
		local now = route.current:get()
		return if now.name == "session" then now.session else nil
	end
end

-- Placeholder rows while a transcript comes: a prompt, a reply's lines.
-- How long a chat being read shows nothing before its skeleton: a chat
-- kept here has come by then.
local SKELETON_AFTER = 400
-- How many session pages have been made, naming each one's own state.
local made = 0

-- A new bot chat before its first message: the bot's own face and name,
-- centred over the empty transcript (mock A, no description or chips). Only
-- a bot's own conversation still empty — never a plain chat, a thread, a
-- chat still loading, or one with messages (its transcript shows instead).
local function empty_bot(): string?
	local s = store.session:get()
	if not s or s.state ~= "ready" then
		return nil
	end
	local bot = s.bot
	if not bot or bot == "" or s.bot_thread == true then
		return nil
	end
	if store.messages:len() > 0 then
		return nil
	end
	return bot
end

-- The bot's name as its row has it now (the id when no row is here yet).
local function bot_name(id: string): string
	for _, list in { sessions.bots:get(), sessions.archived_bots:get() } do
		for _, b in list do
			if b.id == id then
				return b.name
			end
		end
	end
	return id
end

-- A new bot chat's face and name, stacked at the page's centre.
local function new_bot_lockup(bot_id: string): Node
	return ui.column {
		id = "chat-bot-empty",
		absolute = true,
		left = 0,
		right = 0,
		top = 0,
		bottom = 0,
		items = "center",
		justify = "center",
		-- (Decoration over an empty transcript: the pointer and drops reach
		-- the page under it.)
		pointer_events = "none",
		ui.column {
			items = "center",
			gap = "$space.4",
			ui.div {
				id = "chat-bot-empty-avatar",
				w = 48,
				h = 48,
				shrink = 0,
				ds.Avatar {
					-- (The bot's id, as every bot face is seeded: the name is
					-- its label, never its colour.)
					seed = bot_id,
					size = 48,
					label = function(): string
						return bot_name(bot_id)
					end,
				},
			},
			ui.text {
				id = "chat-bot-empty-name",
				function(): string
					return bot_name(bot_id)
				end,
				align = "center",
				text_size = "$font.size.xl",
				line_height = "$font.line.xl",
				weight = "$font.weight.medium",
				color = "$text.primary",
				max_w = 360,
				wrap = true,
			},
		},
	}
end

local function loading(): Node
	return ui.column {
		id = "chat-session-loading",
		w_full = true,
		h_full = true,
		items = "center",
		pt = "$space.8",
		px = "$space.5",
		ui.column {
			w_full = true,
			max_w = function(): number
				return prefs.conversation_width:get()
			end,
			gap = "$space.3",
			ui.row { w_full = true, justify = "end", ds.Skeleton { w = 220, h = 36, rounded = "$zeron.prose.bubble.radius" } },
			ds.Skeleton { w = 120 },
			ds.Skeleton { w_full = true },
			ds.Skeleton { w = "80%" },
			ds.Skeleton { w = "60%" },
		},
	}
end

local function Session(id: Id?): Node
	local which = resolve(id :: any)
	-- A file a reply links or a prompt mentions: opened in the session's
	-- panel (a link outside its folder stays as it is); a chat mentioned,
	-- that chat.
	local function open_link(target: string)
		local tab = TabLinks.parse(target)
		if tab then
			local panel: any = boundary.load("@app/screens/panel")
			local id = which()
			if panel and panel.focus_browser_tab and id then
				(panel.focus_browser_tab :: any)(id, tab)
			end
			return
		end
		local chat = string.match(target, "^zeron%-chat:([%w%-_]+)$")
		if chat then
			route.open_session(chat)
			return
		end
		local s = store.session:peek()
		local r = FileLinks.resolve(target, if s then s.cwd else nil)
		local panel: any = boundary.load("@app/screens/panel")
		local id = which()
		if r and not r.outside and panel and panel.open_file and id then
			-- (Its line too, for the files pane to go to.)
			(panel.open_file :: any)(id, r.path, route.project:peek(), { line = r.line, column = r.column, end_line = r.end_line })
		end
	end
	-- Watch the session the page is on, and let it go as the page goes.
	ui.effect(function()
		store.open(which())
	end)
	-- Let go only once the route has left sessions: a page made again (a
	-- reload, a template saved) keeps watching, mid-reply included.
	ui.on_cleanup(function()
		ui.after(0, function()
			if route.current:peek().name ~= "session" then
				store.open(nil)
			end
		end)
	end)
	local offset = shared.offset
	-- A conversation's threads follow its own row and its children (the
	-- right sidebar's archive reads them; ADR 0009).
	ui.effect(function()
		local chat = which()
		if chat then
			BotThreads.follow(chat, BotThreads.stamp(chat))
		end
	end)
	-- Its reply waits, read the same way (a turn moving is a send, an answer
	-- or a decline landing).
	ui.effect(function()
		local chat = which()
		if chat then
			ReplyWaits.follow(chat, ReplyWaits.stamp(chat))
		end
	end)
	local room = Dock.room(function(): number
		return shared.dock_h:get()
	end, function(): number
		return shared.dock_target:get()
	end)
	-- Another session opened: where it was left (its place kept as the
	-- reader left it), else its latest; the one left keeps its place for
	-- coming back. (Only when the id moves: what the route reads changes as
	-- sessions do, and a page made again by a reload stays where it was.)
	-- The transcript stays; its rows' list is made anew for it (its
	-- `session`, `shown`, below), which puts the view there.
	local entering: { id: string, at_end: boolean }? = nil
	ui.effect(function()
		local s = which()
		local left = shared.shown:peek()
		if s and s ~= left then
			ui.batch(function()
				local places = table.clone(shared.places:peek())
				if left then
					places[left] = shared.anchor:peek()
				end
				local back = places[s]
				shared.places:set(places)
				entering = { id = s, at_end = back == nil }
				offset:set(T.PAST_END)
				shared.anchor:set(back)
				shared.shown:set(s)
			end)
		end
	end)
	-- The subbot identities a thread's speaker is named by (issue #385): read
	-- once as the page mounts, so a thread that runs as an implementer or a
	-- reviewer shows that name from its first frame. (A fixture's rows stand.)
	pcall(subbots.ensure)
	-- A chat still being read, for long enough to say so (`SKELETON_AFTER`):
	-- before then nothing shows at all. One kept on this device comes in a
	-- frame or two from its copy here (the engine reads it first, whatever
	-- its host's state), and shows no skeleton on its way.
	-- (A state of its own each page, made at the top level too: a page
	-- built outside a component.)
	made += 1
	local waited = ui.state(`chat_session_waited_{made}`, "")
	ui.effect(function()
		local want = which()
		waited:set("")
		if want then
			ui.after(SKELETON_AFTER, function()
				if which() == want then
					waited:set(want)
				end
			end)
		end
	end)
	-- What shows: the transcript once its session is the one asked for and
	-- has come; a word when it can't be had.
	local kind = ui.computed(function(): string
		local s = store.session:get()
		local want = which()
		if not want then
			return "missing"
		end
		if not s or s.id ~= want or s.state == "loading" then
			return if waited:get() == want then "loading" else "waiting"
		end
		return s.state
	end)
	-- The session it shows, for what lands inside the page (the transcript,
	-- the composer; a plugin's node): its id, which the host resolves.
	local session = ui.computed(function(): string?
		return which()
	end)
	-- Files carried over the page (the transcript, under the composer)
	-- attach to the composer, as a drop on it does.
	local zone = shared.drop_zone("session")
	return ui.column {
		id = "chat-session",
		provide = { session = session },
		on_file_hover = zone.on_file_hover,
		on_file_drop = zone.on_file_drop,
		drop_when = zone.drop_when,
		on_drag_over = zone.on_drag_over,
		on_drag_leave = zone.on_drag_leave,
		on_hover = zone.on_hover,
		on_drop = zone.on_drop,
		w_full = true,
		h_full = true,
		min_h = 0,
		-- A bare Escape that reached the page (nothing inside took it): the
		-- setting's "Escape stops the agent".
		on_key = function(e): boolean
			if e.key == "Escape" and not e.shift and not e.cmd and not e.alt then
				return store.escape()
			end
			return false
		end,
		ui.presence(kind, function(k: string): Node
			if k == "waiting" then
				return ui.div { w_full = true, h_full = true }
			elseif k == "loading" then
				return loading()
			elseif k == "missing" then
				return ds.EmptyState {
					icon = "chat-round-line",
					title = ui.t("chat.session.missing_title") :: any,
					body = ui.t("chat.session.missing_body") :: any,
					action = {
						label = ui.t("chat.session.new_chat") :: any,
						on_click = function()
							route.new_chat(nil)
						end,
					},
					fill = true,
				}
			elseif k == "offline" then
				return ds.EmptyState {
					icon = "wifi-off",
					title = ui.t("chat.session.offline_title") :: any,
					body = ui.t("chat.session.offline_body") :: any,
					action = {
						label = ui.t("common.retry") :: any,
						on_click = function()
							store.open(nil)
							store.open(which())
						end,
					},
					fill = true,
				}
			end
			local function content(): Node
				return ui.column {
				hook = "chat.transcript",
				w_full = true,
				h_full = true,
				min_h = 0,
				-- Under the composer, to its footer's line.
				pb = Dock.page_pad(),
				-- What this bot is waiting on (issue #79): the questions it
				-- asked and has no answer to, drawn as backstage rows
				-- (ADR 0026) in the transcript's own column and measure — not
				-- a working state, a coordination one. (Only a bot's own
				-- conversation has waits: a plain chat, a thread or a side
				-- chat reads none.)
				ReplyWait.Strip {
					-- Its column, as the transcript beside it is drawn: a wait
					-- lines up with the rows it belongs to.
					measure = function(): number
						return prefs.conversation_width:get() + 24
					end,
					side = 20,
					waits = function(): { ReplyWait.Wait }
						local out: { ReplyWait.Wait } = {}
						local s = store.session:get()
						if not s or not s.bot or s.bot == "" or s.bot_thread == true then
							return out
						end
						local names: { [string]: string } = {}
						for _, bot in sessions.bots:get() do
							names[bot.id] = bot.name
						end
						for _, wait in ReplyWaits.of(which()) do
							table.insert(out, {
								id = wait.id,
								to = names[wait.toBot] or wait.toBot,
								waiting = wait.waiting,
								subject = wait.subject,
								body = wait.body,
							})
						end
						return out
					end,
				},
				ui.column {
					w_full = true,
					grow = 1,
					min_h = 0,
					-- (The find bar floats over its top end.)
					relative = true,
					-- One for every session shown: its rows are each session's
					-- (`shown`, which the switch sets with its place), a chat
					-- switched to opening where it was left, or at its latest;
					-- the rest of it (its scrollbar, the way back to the latest,
					-- a selection's bar) stays as it is.
					T.Transcript {
						-- Settings' "Conversation width", followed as it moves.
						-- (A little wider than the composer each side, so it's
						-- seen fading as it passes behind.)
						measure = function(): number
							return prefs.conversation_width:get() + 24
						end,
						side = 20,
						fade_lead = 12,
						messages = store.messages,
						-- A fork's copied prefix stays in the session for the
						-- agent, but only its own new messages show in its
						-- lane; the transcript applies this only when the
						-- list it was handed actually has a fork seam, so
						-- an ordinary conversation keeps the very list state
						-- it had (an intermediary state flickers `at_end` on
						-- a send, #1143 follow-up).
						filter_messages = function(list: { any }): { any }
							return Forks.display_messages(list)
						end,
						offset = offset,
						-- Made again (a reload, a template saved), it comes
						-- back where it was.
						keep = shared.anchor,
						-- The session shown: another one swaps its rows.
						session = shared.shown,
						-- The bot whose own conversation this is (issue #55):
						-- its replies are speaker cards, and the machinery that
						-- wakes it is a seam, not something the person said. A
						-- thread that runs as a subbot names it instead (issue
						-- #385): its words are the implementer's or the
						-- reviewer's, never only the bot it answers to.
						speaker = function(): T.Speaker?
							local s = store.session:get()
							return sessions.chat_speaker(if s then s.bot else nil, if s then s.subbot else nil)
						end,
						-- The host bot a row may be stamped with; a subbot thread's
						-- speaker wins over that host stamp (issue #1134).
						host = function(): string?
							local s = store.session:get()
							return if s then s.bot else nil
						end,
						-- A row that names its own speaker (a collaboration
						-- thread's member, issue #159): named and given a handle
						-- from the same bot rows.
						speaker_of = sessions.speaker_by_id,
						-- A bot's own conversation is a room, not a command line
						-- (issue #56): a send appends where the conversation is
						-- instead of gliding to the top. The thread a bot started is
						-- an ordinary chat of its own (issue #33) and keeps the glide.
						bot_conversation = function(): boolean
							local s = store.session:get()
							return s ~= nil and s.bot ~= nil and s.bot ~= "" and s.bot_thread ~= true
						end,
						-- (A chat switched back to: whether it was left at its end.)
						was_at_end = function(id: string): boolean?
							return if entering and entering.id == id then entering.at_end else nil
						end,
						-- Under the docked composer: the conversation runs
						-- behind it, its end held clear of it.
						foot = room.foot,
						foot_target = room.foot_target,
						-- (Its pair with the window's composer: shared's
						-- `pill_width_of`.)
						beside = function(): number?
							return shared.pill_width_of("waiting", "window"):get()
						end,
						on_jump_width = shared.pill_teller("jump", "page"),
						draft = store.draft,
						-- Settings' compact transcript: each reply's work
						-- folded into one group.
						compact = function(): boolean
							return prefs.compact_transcript:get()
						end,
						on_mention = shared.mention,
						-- Reply in a message's menu (issue #64): its target is
						-- pinned over the composer's draft until it's sent.
						on_reply = shared.reply_to,
						-- Mark unread on a message: the host sets this chat's
						-- unread boundary at the entry and the transcript draws
						-- the separator above it (issue #709).
						unread_from = function(): string?
							local s = store.session:get()
							return if s then (s :: any).unread_from else nil
						end,
						on_unread = function(message: string)
							local s = store.session:peek()
							if s and s.id then
								sessions.mark_unread(s.id, message)
							end
						end,
						-- Fork this chat from the message (its entry id): the new
						-- branch appears as a horizontal lane beside this one.
						on_fork = function(message: string)
							local s = which()
							if s then
								lanes.fork(s, message)
							end
						end,
						on_row_pos = function(message: string, y: number, h: number, card_y: number, card_h: number)
							Forks.note_row(which(), message, y, h, card_y, card_h)
						end,
						chat_of = shared.chat_of,
						open_sender = function(chat: string, title: string)
							local s = which()
							if s then
								lanes.open(s, { kind = "side_chat", id = chat, title = title })
							end
						end,
						-- An unfinished turn whose host is gone says so, not
						-- its working word (screens/chat/turn_state).
						turn_state = TurnGlue.of(function(): any
							return store.session:get()
						end, store.messages),
						on_retry = function(message: string)
							local s = which()
							if s then
								store.retry(s, message)
							end
						end,
						on_delete = function(message: string)
							local s = which()
							if s then
								store.delete_message(s, message)
							end
						end,
						on_attach = shared.attach_quote,
						pictures = pictures,
						sent_pictures = sent_pictures,
						audio = audio,
						sent_audio = sent_audio,
						-- The threads a turn started (issue #234, #256): a chip at
						-- the foot of the bot's message that handed the work out,
						-- which opens the thread's child chat. Settled ones are
						-- chips too — the transcript is the record of what was
						-- handed out (the tray and the archive are the running
						-- lists). Read from the chat's own thread store, which the
						-- effect above follows.
						--
						-- A run's reviewer is parented to the chat that did the work
						-- (the implement → review edge, ADR 0062), whose turn is no
						-- message here; the row's own `chip_chat`/`chip_turn` says
						-- where its chip stands instead (issue #352) — the turn
						-- that started the task and handed the stage out.
						threads_of = function(turn: string): { BotThreads.Thread }
							local s = which()
							local out: { BotThreads.Thread } = {}
							if s then
								for _, t in BotThreads.of(s) do
									local here = t.turn == turn
									local anchored = t.chip_turn ~= nil
										and t.chip_turn == turn
										and (t.chip_chat == nil or t.chip_chat == s)
									if here or anchored then
										table.insert(out, t)
									end
								end
							end
							return out
						end,
						-- (A lane of the session, as the tray's child rows and the
						-- sidebar's archive open one.)
						on_open_thread = function(chat: string, title: string)
							local s = which()
							if s then
								lanes.open(s, { kind = "subagent", id = chat, title = title, data = { parent = s } })
							end
						end,
						-- A subagent's spawn opens its lane, a panel tab
						-- (the shipping app's `OpenSubagent`).
						on_open_subagent = function(sub: any)
							local s = which()
							if s then
								lanes.open_subagent(s, sub)
							end
						end,
						open_link = open_link,
						-- Their context menus (screens/chat/link_menu).
						link_chip = LinkChips(function(): any
							return store.session:peek()
						end),
						link_menu = LinkMenu(open_link, function(): any
							return store.session:peek()
						end),
						-- ⌘F's find (screens/chat/find): its matches marked.
						find = Find.marks(),
					},
					Find.Bar(),
					-- (A bot chat with nothing said yet: its face and name in the
					-- empty transcript's middle.)
					ui.presence(empty_bot, new_bot_lockup),
				},
			}
			end
			return Forks.Layout {
				session = which,
				center = content,
				on_open = function(id: string)
					route.open_session(id)
				end,
			}
		end, { w_full = true, grow = 1, min_h = 0 }),
		lanes.Overlay(),
	}
end

return Session
