-- The main window's shell on its own, with sessions made up here and no
-- engine: what tests/shell_*.test.luau drive. The host's calls
-- (@account/sessions) are stubbed to change this data as the engine would;
-- `ui.command`s stand in for what the engine does on its own (a session
-- starting to work, finishing, renamed on another device, a new one
-- arriving, many at once). Here, beside app.luau, as a mounted script loads
-- modules from its own directory down.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
-- Settings' and the terminal's host calls, answered as the host would
-- (answered at once, as the host's calls do a beat later).
local function answered(value: any): any
	return {
		after = function(_, ok: (any) -> ())
			ui.after(0, function()
				ok(value)
			end)
		end,
	}
end
-- (The browser host's one-way actions are not registered in this fixture:
-- stand them in as no-ops, as panel_home_fixture does.)
local browser_api = require("@app/screens/panel/browser_api") :: any
browser_api.host_call = function(_name: string, _arg: any) end
-- (A terminal's host and zgx's terminal, stood in for: an engine terminal
-- a number, its view a column saying which, as ui/panel_fixture's.)
local tapi = require("@app/screens/panel/terminal_api") :: any
local terms = ui.state("fixture_terms", 0)
local term_sessions: { [string]: any } = {}
tapi.start = function(_target: any): any
	terms:add(1)
	return answered({ command = `bridge term-{terms:peek()}`, claim = `claim-{terms:peek()}` })
end
tapi.claimed = function(claim: string): any
	return answered(`term-{string.match(claim, "%d+")}`)
end
tapi.command = function(id: string): any
	return answered(`bridge {id}`)
end
tapi.status = function(): any
	return answered({ busy = false, exited = false })
end
tapi.close = function(): any
	return answered(nil)
end
tapi.write = function(): any
	return answered(nil)
end
tapi.term = function(key: string, options: any?): any
	local s = term_sessions[key]
	if not s and options then
		s = { title = nil, close = function()
			term_sessions[key] = nil
		end, focus = function() end }
		term_sessions[key] = s
	end
	return s
end
tapi.view = function(props: any): Node
	return ui.column { grow = 1, label = "Terminal", ui.text { `terminal {props.label}`, literal = true } }
end
-- (Before Settings' stand-ins, which put theirs over these: the
-- registry's sign-in terminal, every other one as here.)
-- Settings' host calls, answered as the host would (settings_stub.luau).
-- (Loaded before the shell's modules: the sidebar asks for the paired hosts
-- as it mounts, which is one of these calls.)
require("./settings_stub")
-- Addresses plain to start (hiding is the app's default): the tests read
-- them, and private_text's turn hiding on themselves.
ds.PrivateText.hidden:set(false)
local sessions = require("@account/sessions")
local subbots = require("@account/subbots")
-- (Its start as it is, a new chat: not the launch's jump to the latest
-- session, which its tests drive themselves.)
require("@app/screens/shell/route").launched:set(true)
-- (The sidebar these tests were written on: grouped by project, Activity
-- off, empty projects listed. The app opens with Activity, by project then
-- device and no empty projects (tests/sidebar_defaults.test.luau); a test
-- of those views turns them on itself. Each set once, to what it stays: a
-- reload runs this again, and a value set and then changed back here moves
-- the sidebar still showing (its list crossfading out takes the keyboard
-- from its row before the reload can keep it there).)
require("@app/screens/shell/activity").on:set(false)
local sidebar_options = require("@app/screens/shell/sidebar").options
sidebar_options.organize:set("project")
sidebar_options.details.empty_projects:set(true)
local actions = require("@screens/onboarding/actions")
local store = require("@app/screens/chat/store")
-- The host's chats, as the engine has them: one record a chat (its session,
-- its messages, its reply streaming), shown by every view watching it: the
-- window's open chat (screens/chat/store) and each lane (a split's chats).
-- A test changes a chat by setting `fixture.chats` (`{ [id]: { session?,
-- messages?, draft? } }`); what's watched is kept in `split_lanes`. A chat
-- with no record shows its own words, "This is <id>", in a lane.
local lanes = require("@app/screens/chat/lanes")
local split_lanes = ui.state("split_lanes", {} :: { [string]: string })
local fixture_chats = ui.shared("fixture.chats", {} :: { [string]: any })
local open_chat = ui.state("fixture_open_chat", "")
local function project(view: any, id: string, lane: boolean)
	local c = fixture_chats:peek()[id]
	if not c then
		if lane then
			-- (Asked again for the chat it has, as a reload asks, it keeps
			-- what it has, as the host does.)
			local first = view.messages:peek()[1]
			if not (first and first.id == `{id}-m`) then
				view.messages:set({ { id = `{id}-m`, role = "assistant", text = `This is {id}` } })
			end
		end
		return
	end
	view.messages:set(c.messages or { { id = `{id}-m`, role = "assistant", text = `This is {id}` } })
	view.draft:set(c.draft or { id = "", text = "" })
	view.session:set(c.session)
end
local stub_lanes = lanes :: any
stub_lanes.watch = function(slot: string, id: string?)
	split_lanes:set_key(slot, id)
	if id then
		project(lanes.view(slot), id, true)
	end
end
-- (The window's open chat: in place of the store's, below.)
local function open_store(id: string?)
	open_chat:set(id or "")
	if id then
		project(store, id, false)
	end
end
ui.effect(function()
	fixture_chats:get()
	for slot, id in split_lanes:peek() do
		if id then
			project(lanes.view(slot), id, true)
		end
	end
	local id = open_chat:peek()
	if id ~= "" then
		project(store, id, false)
	end
end)
-- The update card's host actions (screens/shell/updates), answered by the
-- settings stub's host as its own calls are, so they show in
-- `settings_stub_calls` (tests/updates_card).
local updates_module = require("@app/screens/shell/updates") :: any
updates_module.call = function(name: string, arg: any?): any
	return require("@app/screens/settings/host").call(name, arg)
end

-- No window chrome to restyle headless, and no chat to open (the chat
-- page's own fixture drives that).
local stub_actions = actions :: any
stub_actions.apply_scheme = function() end
-- (Its look set by hand, for captures in either scheme.)
for _, scheme in { "light", "dark" } do
	ui.command {
		id = `fixture.{scheme}`,
		title = `Fixture: {scheme}`,
		menu = "Fixture",
		run = function()
			ui.theme.follow_system(false)
			ui.theme.current:set(`zeron-{scheme}`)
		end,
	}
end
-- (A headless host draws no WebP: a new chat on no picture.)
local appearance = require("@app/screens/shell/appearance")
appearance.wallpaper:set("none")
-- A wallpaper chosen, for what stands over a new chat's art (v2's
-- title-bar island): its picture needn't draw.
ui.command {
	id = "fixture.wallpaper",
	title = "Fixture: a wallpaper",
	menu = "Fixture",
	run = function()
		appearance.image:set({ path = "/fixture/wallpaper.png", name = "wallpaper.png", w = 1600, h = 1000, x = 0.5, y = 0.5, zoom = 1 })
		appearance.choose("image")
	end,
}
-- The files pane's host calls (its own fixture drives them): a folder of
-- one file, a beat later, as the host settles.
local files_api = require("@app/screens/files/api") :: any
local function settle(value: any): any
	return {
		after = function(_, ok: (any) -> ())
			ui.after(0, function()
				ok(value)
			end)
		end,
	}
end
local README = { name = "README.md", path = "README.md", dir = false, kind = "file", size = 7, ignored = false, readonly = false, rev = "r1" }
for name, f in files_api do
	if type(f) == "function" then
		files_api[name] = function()
			return settle(nil)
		end
	end
end
files_api.list = function(): any
	return settle({ checkout = "c1", can_move = false, can_delete = false, truncated = false, entries = { README } })
end
files_api.read = function(): any
	return settle({ text = "# Atlas", rev = "r1", kind = "text" })
end
-- (Watching answers whether what was read is still current: nothing kept.)
files_api.watch = function(): any
	return settle(nil)
end
files_api.unwatch = function() end
-- (What's in the files: one line found, for anything.)
files_api.search_content = function(): any
	return settle({
		matches = { { path = "README.md", line = 1, column = 3, text = "# Atlas", ranges = { { from = 2, to = 7 } } } },
		truncated = false,
		indexing = false,
	})
end
-- (The workspace's search: what's found for anything, best first.)
files_api.search = function(): any
	return settle({
		{ path = "README.md", dir = false },
		{ path = "docs/GUIDE.md", dir = false },
		{ path = "docs", dir = true },
	})
end
local chat_store = store :: any
for name, f in chat_store do
	-- (A sent prompt's id is the store's own: its row is keyed by it; the
	-- catalog lookups read the fixture's catalog, not a host's.)
	if type(f) == "function" and name ~= "new_id" and name ~= "catalog_key" and name ~= "catalog_for" and name ~= "catalog_device" then
		chat_store[name] = function() end
	end
end
-- (Its open chat shown as the host's chats have it, above.)
chat_store.open = open_store
-- A message sent, answered as the host would (taken); each kept in
-- `fixture_sent`, for a test to read. The engine's unarchive-on-send is
-- mirrored below once the model is in scope.
local sent = ui.state("fixture_sent", {} :: { any })
local revive_on_send: any = nil
chat_store.send = function(req: any): any
	local now = table.clone(sent:peek())
	table.insert(now, req)
	sent:set(now)
	if revive_on_send then
		revive_on_send(req)
	end
	return {
		after = function(_, ok: (any) -> ())
			ui.after(0, function()
				ok(nil)
			end)
		end,
	}
end
store.catalog:set({
	state = "ready",
	harnesses = {
		{ id = "claude-code", label = "Claude", mark = "claude" },
		{ id = "pi", label = "Pi", mark = "pi" },
	},
	models = {
		{ value = "opus", label = "Opus", harness = "claude-code" },
		{ value = "claude-code/opus-4.5", label = "Opus 4.5", harness = "claude-code", efforts = {} },
		{ value = "claude-code/sonnet-5", label = "Sonnet 5", harness = "claude-code", efforts = {} },
		{ value = "pi/plan", label = "Plan", harness = "pi", efforts = {} },
	},
} :: any)

-- This profile's subbots (issues #241 and #687): two shared specialists so a
-- preset's or a bot's role picker has someone to choose besides the bot itself.
subbots.seed({
	{ id = "s1", name = "implementer", description = "Builds the change and runs the tests.", scope = "shared", device = "mac", model = { inherit = true }, memory = "own", readOnly = false, done = false, worker = false },
	{ id = "s2", name = "reviewer", description = "Reviews a diff, never the author.", scope = "shared", device = "mac", model = { inherit = true }, memory = "own", readOnly = true, done = false, worker = false },
})

local HOUR = 3600
local DAY = 24 * HOUR
local NOW = os.time()

-- The registry icons the app has heard of (src/agents.rs `agent_icons`).
ui.shared("agent_icons", {} :: { [string]: string }):set({
	["acp.factory-droid"] = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path fill="currentColor" d="M8 1l2 5 5 2-5 2-2 5-2-5-5-2 5-2z"/></svg>',
})

-- (`fixture.places_delayed`: chats are ready, but the sidebar-preferences
-- watch has not answered yet; `fixture.places_arrive` lets it. Kept across a
-- mount so a test can start a fresh launch in the delayed state.)
local places_delayed = ui.persist("fixture_places_delayed", false)
local model = {
	here = "mac",
	devices = {
		{ id = "mac", name = "MacBook Pro", platform = "macos", here = true },
		{ id = "box", name = "devbox", platform = "linux", here = false },
	} :: { any },
	projects = {
		{ id = "atlas", name = "Atlas", device = "mac", path = "/work/atlas", git = true },
		{ id = "borealis", name = "Borealis", device = "box", path = "/srv/borealis", git = true },
	},
	chats = {
		{ id = "a1", title = "Fix the build", summary = "Repairs the failing build and explains the fix.", project = "atlas", device = "mac", branch = "fix/build", status = "working", updated = NOW - 60, created = NOW - 2 * HOUR, agent = "claude" },
		{ id = "a2", title = "Write the docs", project = "atlas", device = "mac", branch = "docs", updated = NOW - HOUR, created = NOW - 3 * HOUR, agent = "openai", harness = "codex", harness_session = "th 7/a" },
		{ id = "a3", title = "Tidy the tests", project = "atlas", device = "mac", updated = NOW - 2 * HOUR, created = NOW - 5 * HOUR, agent = "claude" },
		{ id = "b1", title = "Ship the release", project = "borealis", device = "box", status = "input", updated = NOW - 3 * HOUR, created = NOW - 6 * HOUR, agent = "claude" },
		{ id = "b2", title = "Answer the review", project = "borealis", device = "box", updated = NOW - 24 * HOUR, created = NOW - 30 * HOUR, agent = "cursor" },
	} :: { any },
	archived = {
		{ id = "z1", title = "Old experiment", project = "atlas", device = "mac", updated = NOW - 48 * HOUR, created = NOW - 50 * HOUR, agent = "claude" },
	} :: { any },
	places = if places_delayed:peek()
		then { pinned = {}, sections = {}, bots = { "sora", "umi" } }
		else { pinned = {}, sections = {}, bots = {} } :: any,
	-- (The registry's bots, as `WatchBots` lists them: none until a command
	-- says the engine has some. A bot made while the app runs is added
	-- later.)
	bots = {} :: { any },
	-- (The archived bots, as WatchBots lists them with `archivedAt`.)
	archived_bots = {} :: { any },
}

-- (`fixture.sessions_loading`: an engine that hasn't answered yet, nothing heard.)
local unheard = false
-- (`fixture.engine_offline`: no engine to ask, nothing heard.)
local no_engine = false
local function publish()
	local chats = {}
	for _, c in model.chats do
		table.insert(chats, table.clone(c))
	end
	local archived = {}
	for _, c in model.archived do
		table.insert(archived, table.clone(c))
	end
	local sections = {}
	for _, s in model.places.sections do
		table.insert(sections, { id = s.id, name = s.name, sessions = table.clone(s.sessions), collapsed = s.collapsed == true })
	end
	sessions.now:set({
		state = if no_engine then "offline" elseif unheard then "loading" else "ready",
		here = model.here,
		devices = model.devices,
		projects = model.projects,
		chats = chats,
		archived = archived,
		places = if places_delayed:peek()
			then { pinned = {}, sections = {}, bots = {} }
			else { pinned = table.clone(model.places.pinned), sections = sections, bots = table.clone(model.places.bots or {}) },
		places_ready = not places_delayed:peek(),
		connection = (model :: any).connection,
		-- Side chats, by their session (`side_chats`).
		children = (model :: any).children,
		-- (The bots above the sessions: ADR 0009's section, as `WatchBots`
		-- streams them.)
		bots = model.bots,
		archived_bots = model.archived_bots or {},
	} :: any)
end

local function find(id: string): any
	for _, c in model.chats do
		if c.id == id then
			return c
		end
	end
	return nil
end

-- The engine's unarchive-on-send (doc_host::unarchive_on_send): the chat
-- leaves `archived`, and when it is a bot's own conversation the bot leaves
-- `archived_bots` too. No calls are noted: this is the host's write, not the
-- UI's.
revive_on_send = function(req: any)
	local id = req.session
	if not id then
		return
	end
	local changed = false
	for i, c in model.archived do
		if c.id == id then
			table.insert(model.chats, table.remove(model.archived, i))
			changed = true
			break
		end
	end
	local chat: any = nil
	for _, c in model.chats do
		if c.id == id then
			chat = c
			break
		end
	end
	if chat and chat.bot then
		local is_user = chat.bot_kind == "chat"
		if chat.bot_kind == nil then
			for _, list in { model.bots, model.archived_bots or {} } do
				for _, b in list do
					if b.id == chat.bot and b.conversation == id then
						is_user = true
					end
				end
			end
		end
		if is_user then
			for i, b in model.archived_bots or {} do
				if b.id == chat.bot then
					local row = table.remove(model.archived_bots, i)
					row.archived_at = nil
					table.insert(model.bots, row)
					changed = true
					break
				end
			end
		end
	end
	-- Only an archived chat or bot changes the snapshot; a plain send in a
	-- live chat belongs to the fixture that owns that chat's transcript.
	if changed then
		publish()
	end
end

-- What the shell asked of the host, in order (`calls`).
local said: { string } = {}
local calls = ui.state("calls", "")
local function note(what: string)
	table.insert(said, what)
	calls:set(table.concat(said, ","))
end

-- An engine that answers a place when told (`hold_echo`, then `echo`).
local holding = false
local held: any = nil
local stub = sessions :: any
stub.place = function(p: any)
	-- (The same places again is nothing: the host sends only changes.)
	local before = model.places
	local same = #before.pinned == #p.pinned and #before.sections == #p.sections
		and #(before.bots or {}) == #(p.bots or {})
	if same then
		for i, id in p.pinned do
			same = same and before.pinned[i] == id
		end
		for i, s in p.sections do
			local o = before.sections[i]
			same = same and o ~= nil and o.id == s.id and o.name == s.name and #o.sessions == #s.sessions
		end
		for i, id in p.bots or {} do
			same = same and (before.bots or {})[i] == id
		end
	end
	if same then
		return
	end
	note(`place:{table.concat(p.pinned, "+")}`)
	-- (Held: the engine answers when told, `echo`, as a real one answers a
	-- beat later.)
	if holding then
		held = p
		return
	end
	-- (A section's fold is the host's: kept.)
	for _, s in p.sections do
		for _, o in before.sections do
			if o.id == s.id then
				s.collapsed = o.collapsed
			end
		end
	end
	model.places = p
	publish()
end
stub.archive = function(id: string)
	note(`archive:{id}`)
	for i, c in model.chats do
		if c.id == id then
			table.insert(model.archived, 1, table.remove(model.chats, i))
			break
		end
	end
	publish()
end
stub.unarchive = function(id: string)
	note(`unarchive:{id}`)
	for i, c in model.archived do
		if c.id == id then
			table.insert(model.chats, table.remove(model.archived, i))
			break
		end
	end
	publish()
end
-- (`archived_delete_fails`: the host refuses those it names.)
local refused: { [string]: boolean } = {}
stub.delete = function(id: string): any
	note(`delete:{id}`)
	if refused[id] then
		return {
			after = function(_, _ok: any, failed: any)
				if failed then
					failed("refused")
				end
			end,
		}
	end
	for _, list in { model.chats, model.archived } do
		for i, c in list do
			if c.id == id then
				table.remove(list, i)
				break
			end
		end
	end
	publish()
	return {
		after = function(_, ok: any)
			if ok then
				ok(nil)
			end
		end,
	}
end
-- What a delete takes with it, as the host counts it (`tidy_side_chats`).
stub.deleted_with = function(id: string): any
	return settle(((model :: any).deleted_with or {})[id] or { subagents = 0, sides = 0 })
end
-- (A link as the host makes it: its workspace hashed there.)
stub.link = function(id: string): any
	note(`link:{id}`)
	return {
		after = function(_, ok: (any) -> ())
			ok(`zeron://open/chat/{id}?workspace=0123456789abcdef`)
		end,
	}
end
stub.collapse = function(id: string, folded: boolean)
	note(`collapse:{id}:{tostring(folded)}`)
	for _, s in model.places.sections do
		if s.id == id then
			s.collapsed = folded
		end
	end
	publish()
end
-- The name the engine generates for a chat with none of its own (issue #267):
-- a bot's additional chat reads its bot's name and its number ("Umi 2",
-- issue #225) — the chat's own place among the bot's chats, in the order they
-- were made, not how many the bot has now — and every other chat has no name
-- at all, which the host reads as its own word for an untitled chat — what
-- `stub.rename` with "" writes.
local function generated_title(c: any): string
	if c.bot then
		for _, b in model.bots or {} do
			if b.id == c.bot and b.conversation ~= c.id and (c.bot_kind or "chat") == "chat" then
				local nth = 0
				for _, o in model.chats or {} do
					if o.bot == c.bot and (o.bot_kind or "chat") == "chat" then
						nth = nth + 1
						if o.id == c.id then
							return `{b.name} {nth}`
						end
					end
				end
				return `{b.name} {nth}`
			end
		end
	end
	return "New chat"
end

stub.rename = function(id: string, title: string)
	note(`rename:{id}:{title}`)
	local c = find(id)
	if c then
		c.title = if title == "" then generated_title(c) else title
	end
	publish()
end
-- A bot renamed from its row's menu (issue #224), as the engine's `RenameBot`
-- answers: the bot's row reads the new name.
stub.rename_bot = function(bot: string, name: string): any
	note(`rename_bot:{bot}:{name}`)
	for _, b in model.bots do
		if b.id == bot then
			b.name = name
		end
	end
	publish()
	return settle(nil)
end
-- A bot archived or brought back (`SetBotArchived`): its row moves between
-- the live list and the archived one, as WatchBots delivers it.
stub.set_bot_archived = function(bot: string, archived: any): any
	local flag = archived == true or archived == "true"
	note(`bot_archive:{bot}:{tostring(flag)}`)
	if flag then
		for i, b in model.bots do
			if b.id == bot then
				local row = table.remove(model.bots, i)
				row.archived_at = os.time()
				table.insert(model.archived_bots, row)
				break
			end
		end
	else
		for i, b in model.archived_bots do
			if b.id == bot then
				local row = table.remove(model.archived_bots, i)
				row.archived_at = nil
				table.insert(model.bots, row)
				break
			end
		end
	end
	publish()
	return answered(nil)
end
-- A subbot archived or brought back: its row stays, `done`/`archived` moves.
subbots.archive = function(id: string, archived: any): any
	local flag = archived == true or archived == "true"
	note(`subbot_archive:{id}:{tostring(flag)}`)
	local rows = {}
	for _, s in subbots.now:peek().rows do
		local row = table.clone(s)
		if row.id == id then
			row.done = flag
			row.archived = flag
		end
		table.insert(rows, row)
	end
	subbots.now:set({ state = "ready", rows = rows })
	return answered(nil)
end
-- Sleep, as the engine keeps it: until a time (none, awake).
stub.sleep = function(id: string, until_at: number?): any
	note(`sleep:{id}:{tostring(until_at)}`)
	local c = find(id)
	if c then
		c.sleep_until = until_at
		c.woke = nil
	end
	publish()
	return { after = function(_, ok: any)
		if ok then
			ok(nil)
		end
	end }
end
-- Stop waiting: the processes it waited on no longer hold it; with nothing
-- else to wait on, its turn's end stands (finished, unseen).
stub.stop_waiting = function(id: string): any
	note(`stop_waiting:{id}`)
	local c = find(id)
	if c and c.waiting then
		local kept = {}
		for _, w in c.waiting do
			if w.kind ~= "process" then
				table.insert(kept, w)
			end
		end
		c.waiting = if #kept > 0 then kept else nil
		if not c.waiting then
			c.status = "done"
		end
	end
	publish()
	return { after = function(_, ok: any)
		if ok then
			ok(nil)
		end
	end }
end
stub.seen = function(id: string)
	note(`seen:{id}`)
	local c = find(id)
	if c and c.status == "done" then
		c.status = nil
		publish()
	end
end
stub.create = function(): any
	return ui.call("sessions.create", {})
end
-- One more chat with a bot, as `NewBotChat` makes it (issue #180): the
-- sidebar's `+`. The chat is the bot's own — its identity, its device — and
-- its id comes back for the shell to open.
local bots_chatted = 0
stub.new_bot_chat = function(bot: string, title: string?, targetDeviceId: string?): any
	note(`new_bot_chat:{bot}`)
	bots_chatted += 1
	local id = `bot-{bot}-new-{bots_chatted}`
	-- (Named as the engine names it: the bot's own name and which chat it is.)
	local name = bot
	local device: string? = targetDeviceId
	for _, b in model.bots do
		if b.id == bot then
			name = b.name or bot
			device = device or b.device
			break
		end
	end
	table.insert(model.chats, {
		id = id,
		title = if title and title ~= "" then title else `{name} {bots_chatted + 1}`,
		project = "atlas",
		device = device or "mac",
		updated = NOW,
		created = NOW,
		agent = "claude",
		bot = bot,
		bot_kind = "chat",
		-- (Nothing said in it yet, as the host reads it off a chat row with
		-- no `lastMessageAt` (issue #212): a `+` pressed again opens this one.)
		empty = true,
	})
	publish()
	return { after = function(_, ok: any)
		if ok then
			ok(id)
		end
	end }
end
stub.rename_project = function(id: string, name: string)
	note(`rename_project:{id}:{name}`)
	for _, p in model.projects do
		if p.id == id then
			p.name = name
		end
	end
	publish()
end
-- (`fixture.icons_outdated`: refused as an engine from before project
-- icons refuses it.)
local icons_refused: string? = nil
-- Cloud's machines among the devices, as the engine lists them: two
-- sessions' (their platform, id and capability say Cloud's), never a device
-- to pick.
ui.command {
	id = "fixture.sessions_loading",
	title = "Fixture: an engine that hasn't answered, no chats heard",
	run = function()
		unheard = true
		model.chats = {}
		model.projects = {}
		model.places.pinned = {}
		publish()
	end,
}
ui.command {
	id = "fixture.no_sessions",
	title = "Fixture: an engine that answered, with no chats",
	run = function()
		unheard = false
		model.chats = {}
		model.projects = {}
		model.places.pinned = {}
		publish()
	end,
}
-- The registry's bots, as `WatchBots` streams them at start: two, each with
-- its own conversation (one working, one asking).
ui.command {
	id = "fixture.bots",
	title = "Fixture: two bots, from the engine's WatchBots",
	run = function()
		model.bots = {
			-- (Sora works in Atlas (ADR 0013, issue #305): the bot's row names the
			-- project by id, and Projects lists it under the name.)
			{ id = "sora", name = "Sora", handle = "sora", device = "mac", here = true, conversation = "bot-sora", projects = { { spaceId = "atlas", linkedAt = "2026-01-02T03:04:05Z" } } },
			{ id = "umi", name = "Umi", handle = "umi", device = "mac", here = true, conversation = "bot-umi" },
		}
		table.insert(model.chats, { id = "bot-sora", title = "Sora's conversation", project = "atlas", device = "mac", status = "working", updated = NOW, created = NOW, agent = "claude", bot = "sora", bot_kind = "chat" })
		table.insert(model.chats, { id = "bot-umi", title = "Umi's conversation", project = "atlas", device = "mac", status = "input", updated = NOW, created = NOW, agent = "claude", bot = "umi", bot_kind = "chat" })
		publish()
	end,
}
-- A bot linked to a project (ADR 0013, issue #305): Umi works in Atlas, so
-- a plugin widget on its Dashboard can resolve the bot's repository.
ui.command {
	id = "fixture.bot_project",
	title = "Fixture: a bot linked to the Atlas project",
	run = function()
		for _, b in model.bots do
			if b.id == "umi" then
				b.projects = { { spaceId = "atlas", linkedAt = "2026-01-02T03:04:05Z" } }
			end
		end
		publish()
	end,
}
-- A bot made while the app runs, as `CreateBot` + `OpenBotConversation`
-- leave it on the bots' list (working at once).
ui.command {
	id = "fixture.new_bot",
	title = "Fixture: a bot made while the app runs",
	run = function()
		table.insert(model.bots, { id = "kite", name = "Kite", handle = "kite", device = "mac", here = true, conversation = "bot-kite" })
		table.insert(model.chats, { id = "bot-kite", title = "Kite's conversation", project = "atlas", device = "mac", status = "working", updated = NOW, created = NOW, agent = "claude", bot = "kite", bot_kind = "chat" })
		publish()
	end,
}
-- Bots of each shape a row must read (issues #104, #349): one working and
-- counting its threads, one idle with nothing trailing it, one whose name is
-- longer than a narrow sidebar's row can hold.
ui.command {
	id = "fixture.bot_rows",
	title = "Fixture: an idle bot, a working one with threads, a long name",
	run = function()
		model.bots = {
			{ id = "sora", name = "Sora", handle = "sora", device = "mac", here = true, conversation = "bot-sora" },
			{ id = "umi", name = "Umi", handle = "umi", device = "mac", here = true, conversation = "bot-umi" },
			{ id = "nimbus", name = "Nimbus Collective Archive Assistant", handle = "nimbus-collective", device = "mac", here = true, conversation = "bot-nimbus" },
		}
		local chats = {
			{ id = "bot-sora", title = "Sora's conversation", status = "working", running_subagents = 2, working_side_chats = 1 },
			-- (No state: an idle bot, with no badge and no count of threads.)
			{ id = "bot-umi", title = "Umi's conversation" },
			{ id = "bot-nimbus", title = "Nimbus's conversation" },
		}
		for _, c in chats do
			if not find(c.id) then
				c.project = "atlas"
				c.device = "mac"
				c.updated = NOW
				c.created = NOW
				c.agent = "claude"
				table.insert(model.chats, c)
			end
		end
		publish()
	end,
}
-- A bot with two chats, each with a thread it started (issue #180): the
-- sidebar's tree — the bot's row, and its chats under it. Since issue #425's
-- Phase 3 there is no main conversation: both `bot-umi` and `bot-umi-2` are
-- chats the person talks to Umi in, and neither leads by rule.
-- The threads are seeded as the engine has them and appear under no row
-- (issue #211: chats only). Neither of Umi's chats is empty, because `+`
-- reuses any empty one of them, not only a "main" one (issue #212).
ui.command {
	id = "fixture.bot_chats",
	title = "Fixture: a bot with two chats, each with a thread",
	run = function()
		model.bots = {
			{ id = "sora", name = "Sora", handle = "sora", device = "mac", here = true, conversation = "bot-sora" },
			{ id = "umi", name = "Umi", handle = "umi", device = "mac", here = true, conversation = "bot-umi" },
		}
		local chats = {
			{ id = "bot-sora", title = "Sora's conversation", bot = "sora", bot_kind = "chat", status = "working", running_subagents = 1 },
			-- (A chat the person talks to Umi in: its own transcript, and no
			-- "main" mark — the row is the bot, the chats hang under it.)
			{ id = "bot-umi", title = "Umi's conversation", bot = "umi", bot_kind = "chat", status = "input" },
			-- (A second chat the person talks to Umi in: its own transcript,
			-- its own unread count, without being Sora's or the list's.)
			{ id = "bot-umi-2", title = "Wiki articles", bot = "umi", bot_kind = "chat", unread = 2 },
		}
		for _, c in chats do
			if not find(c.id) then
				c.project = "atlas"
				c.device = "mac"
				c.updated = NOW
				c.created = NOW
				c.agent = "claude"
				table.insert(model.chats, c)
			end
		end
		local threads = {
			{ id = "bot-sora-t1", parent = "bot-sora", title = "Audit the parser", device = "mac", updated = NOW - 30, created = NOW - HOUR, agent = "claude", bot = "sora", bot_kind = "thread", status = "working" },
			{ id = "bot-umi-2-t1", parent = "bot-umi-2", title = "Ingest the wiki", device = "mac", updated = NOW - 20, created = NOW - HOUR, agent = "claude", bot = "umi", bot_kind = "thread" },
			-- (A thread an automation started: the bot's work, listed on its
			-- Dashboard, under no chat row.)
			{ id = "bot-umi-bg-t1", parent = "bot-umi", title = "Morning report", device = "mac", updated = NOW - 10, created = NOW - HOUR, agent = "claude", bot = "umi", bot_kind = "thread", status = "done" },
		}
		-- (A thread is a chat too — the engine keeps it as one, `parentChatId`
		-- and all — so opening it from the chat that started it finds it. It is
		-- not a row of this tree, either chat's or the person's.)
		for _, t in threads do
			if not find(t.id) then
				t.project = "atlas"
				table.insert(model.chats, t)
			end
		end
		(model :: any).children = {
			["bot-sora"] = { threads[1] },
			["bot-umi-2"] = { threads[2] },
		}
		publish()
	end,
}
-- A live bot beside an archived one whose own chat is itself archived:
-- choosing that chat (from the palette, a link) reveals the archived bot
-- and the chat in the Bots tab until the chat is left, without restoring
-- either (the bot stays in `archived_bots`, the chat in `archived`).
ui.command {
	id = "fixture.archived_bot_chat",
	title = "Fixture: an archived bot's archived chat beside a live bot",
	run = function()
		model.bots = {
			{ id = "umi", name = "Umi", handle = "umi", device = "mac", here = true, conversation = "bot-umi" },
		}
		if not find("bot-umi") then
			table.insert(model.chats, { id = "bot-umi", title = "Umi's conversation", project = "atlas", device = "mac", updated = NOW, created = NOW, agent = "claude", bot = "umi", bot_kind = "chat" })
		end
		model.archived_bots = {
			{ id = "oldbot", name = "Old bot", handle = "oldbot", device = "mac", here = true, conversation = "bot-old" },
		}
		if not find("bot-old") then
			table.insert(model.archived, { id = "bot-old", title = "Old draft", project = "atlas", device = "mac", updated = NOW - HOUR, created = NOW - 2 * HOUR, agent = "claude", bot = "oldbot", bot_kind = "chat" })
		end
		publish()
	end,
}
-- The built-in Settings bot beside the ordinary ones (issue #666): id
-- `settings` on every device, named as the engine names it. Its row's menu
-- is the one bot menu with no Archive.
ui.command {
	id = "fixture.settings_bot",
	title = "Fixture: the built-in Settings bot as one more bot row",
	run = function()
		for _, b in model.bots do
			if b.id == "settings" then
				return
			end
		end
		table.insert(model.bots, { id = "settings", name = "Settings", handle = "settings", device = "mac", here = true })
		publish()
	end,
}
-- A bot thread with its own checkout branch (issue #787): one child chat of
-- Write the docs, with the records and lane surfaces its pull request chip
-- attaches to.
ui.command {
	id = "fixture.thread_pr",
	title = "Fixture: a thread with its own branch for pull request surfaces",
	run = function()
		local at = NOW
		local kids = (model :: any).children or {}
		kids.a2 = {
			{
				id = "t-pr", parent = "a2", title = "Ship the thread PR", device = "mac",
				project = "atlas", branch = "zeron/thread-pr", source_branch = "zeron/thread-pr",
				cwd = "/work/atlas/.worktrees/thread-pr", status = "working",
				updated = at - 10, created = at - HOUR, agent = "claude",
				child_kind = "subagent", bot = "sora", subbot = "s1", since = at - 10,
			},
		}
		;(model :: any).children = kids
		ui.shared("fixture.chats", {} :: { [string]: any }):set_key("a2", {
			session = {
				id = "a2", state = "ready", title = "Write the docs", project = "atlas",
				device = "mac", branch = "docs", cwd = "/work/atlas", harness = "claude-code",
				model = "claude-code/opus-4.5", effort = "high", access = "full",
			},
			messages = {
				{ id = "m1", role = "user", text = "Open a thread PR" },
				{ id = "m2", role = "assistant", text = "Opening it now." },
			},
		})
		publish()
		local threads = require("@account/bot_threads")
		threads.seed("a2", {
			{
				id = "bt-pr", bot = "sora", subbot = "s1", chat = "t-pr", parent = "a2",
				turn = "x1", title = "Ship the thread PR", brief = "Open the pull request and watch its checks",
				device = "mac", status = "running", created = at - HOUR, updated = at - 10, settled = 0,
			},
		})
		require("@app/screens/panel").open_lane_tab("a2", {
			kind = "subagent", id = "t-pr", title = "Ship the thread PR", data = { parent = "a2" },
		})
	end,
}
-- A Task holding the thread above, with its GitHub issue linked (issue #861):
-- the Tasks tray's row aggregates the issue and the thread's PR.
ui.command {
	id = "fixture.task_pr",
	title = "Fixture: a task holding the PR thread, with a linked issue",
	run = function()
		local tasks = require("@account/tasks")
		tasks.seed("a2", {
			{
				id = "tk-pr",
				bot = "sora",
				chat = "a2",
				title = "Ship the thread PR",
				status = "inProgress",
				open = true,
				issue = { url = "https://github.com/zeronsh/zgx/issues/861", number = 861 },
				criteria = {},
				threads = { { id = "bt-pr", chat = "t-pr", added = NOW - HOUR } },
				created = NOW - 120,
				updated = NOW - 10,
				closed = 0,
			},
		})
	end,
}
-- A task whose reviewer thread still stands in the project's shared
-- checkout (its own branch has an unrelated PR), beside the implementer
-- thread on the task's branch (issue #950).
ui.command {
	id = "fixture.task_reviewer_pr",
	title = "Fixture: a task with an implementer PR and a reviewer thread in the shared checkout",
	run = function()
		local at = NOW
		local kids = (model :: any).children or {}
		kids.a2 = {
			{
				id = "t-work", parent = "a2", title = "Ship the task PR", device = "mac",
				project = "atlas", branch = "zeron/task-pr", source_branch = "zeron/task-pr",
				cwd = "/work/atlas/.worktrees/task-pr", status = "working",
				updated = at - 10, created = at - HOUR, agent = "claude",
				child_kind = "subagent", bot = "sora", subbot = "s1", since = at - 10,
			},
			{
				id = "t-review", parent = "t-work", title = "Review · review · Ship the task PR", device = "mac",
				project = "atlas", branch = "zeron/shared-checkout", source_branch = "zeron/shared-checkout",
				cwd = "/work/atlas", status = "working",
				updated = at - 5, created = at - 5, agent = "claude",
				child_kind = "subagent", bot = "sora", subbot = "s2", since = at - 5,
			},
		}
		;(model :: any).children = kids
		publish()
		local tasks = require("@account/tasks")
		tasks.seed("a2", {
			{
				id = "tk-pr",
				bot = "sora",
				chat = "a2",
				title = "Ship the thread PR",
				status = "inProgress",
				open = true,
				workflow = "development",
				stage = "review",
				run = {
					id = "workflow-tk-pr",
					chatId = "t-work",
					stage = "review",
					summary = "review (development)",
					mergeMode = "auto",
					terminal = "done",
					nextStages = { "merge-proposal" },
					decisions = { advance = false, loopBack = false, escalate = false },
					certification = nil,
					decision = nil,
					attention = nil,
					proposal = nil,
					threads = {
						{ role = "implementer", chatId = "t-work" },
						{ role = "reviewer", chatId = "t-review" },
					},
				},
				criteria = {},
				threads = {
					{ id = "bt-work", chat = "t-work", added = at - 900 },
					{ id = "bt-review", chat = "t-review", added = at - 300 },
				},
				created = at - 120,
				updated = at - 10,
				closed = 0,
			},
		})
	end,
}
-- A bot's own Dashboard script (issue #425, Phase 2): the three shapes the
-- page can be in, and the page's own tree for the ready one. A fixture has no
-- host behind it, so the calls a page makes are answered here, as
-- `GetBotDashboard` and the sandbox would answer them: `fixture.dashboard_page`
-- a script that draws, `fixture.dashboard_broken` one that does not compile,
-- `fixture.dashboard_missing` (the default) no file at all.
local dashboards = require("@account/dashboards")
local page_state = ui.state("fixture_dashboard_page", "missing" :: string)
local function dashboard_ready_tree(): any
	-- (The sandbox's tree, as `dashboards.get` hands it over: kinds, texts,
	-- one button that opens a chat, one that makes a chat, one that asks to
	-- run a turn — which the seam refuses.)
	return {
		k = "column",
		p = "0",
		gap = 10,
		rig = "start",
		src = "start",
		wrap = false,
		children = {
			{ k = "text", p = "0.0", spans = { { t = "Umi, at a glance" } }, size = "lg", weight = "semibold", mono = false, italic = false, align = "start", truncate = false },
			{ k = "text", p = "0.1", spans = { { t = "2 chats" } }, size = "body", weight = "regular", mono = false, italic = false, align = "start", truncate = false },
			{ k = "text", p = "0.2", spans = { { t = "Read the wiki" } }, size = "body", weight = "regular", mono = false, italic = false, align = "start", truncate = false },
			{ k = "text", p = "0.3", spans = { { t = "open" } }, size = "body", weight = "regular", mono = false, italic = false, align = "start", truncate = false },
			{ k = "button", p = "0.4", label = "Open a chat", click = 0, primary = false },
			{ k = "button", p = "0.5", label = "New chat", click = 1, primary = false },
			{ k = "button", p = "0.6", label = "Run a turn", click = 2, primary = false },
		},
	}
end
local page_asks: { any } = {}
-- (Every ask bumps a revision, as the host's shared record does: the
-- Dashboard reads them where it draws.)
local page_rev = 0
local page_shown = ui.shared("dashboards", {} :: { [string]: any })
local function page_published(state: string, rev: number)
	page_shown:set_key({ "umi" }, { stamp = state, rev = rev })
end
dashboards.follow = function() end
dashboards.data = function() end
dashboards.of = function(bot: string?): any
	local state = page_state:get()
	if bot ~= "umi" or state == "missing" then
		return { state = "missing", stamp = "" }
	end
	if state == "broken" then
		return { state = "broken", stamp = "broken-1", error = "dashboard.luau does not compile: line 3" }
	end
	return { state = "ready", stamp = "ready-1", tree = dashboard_ready_tree() }
end
dashboards.revision = function(bot: string?): number
	if bot ~= "umi" then
		return -1
	end
	local now = page_shown:get()[bot]
	return if now then now.rev or -1 else -1
end
dashboards.generation = function(): number
	return 0
end
dashboards.event = function(_bot: string?, handler: number?, _arg: any?): ()
	if handler == 0 then
		page_asks = { { what = "chat", id = "bot-umi-2" } }
	elseif handler == 1 then
		page_asks = { { what = "new-chat" } }
	else
		page_asks = { { what = "send" } }
	end
	page_rev += 1
	page_published(page_state:get(), 3 + page_rev)
end
dashboards.asks = function(): { any }
	local asks = page_asks
	page_asks = {}
	return asks
end
dashboards.release = function() end
ui.command {
	id = "fixture.dashboard_missing",
	title = "Fixture: a bot home with no dashboard.luau",
	run = function()
		page_state:set("missing")
		page_published("missing", 1)
	end,
}
ui.command {
	id = "fixture.dashboard_broken",
	title = "Fixture: a bot home whose dashboard.luau does not compile",
	run = function()
		page_state:set("broken")
		page_published("broken", 2)
	end,
}
-- (A page that asks for a chat while it draws: the sandbox refuses the ask
-- (`crates/visual`: `ui.open` is heard only in a handler), so the Dashboard
-- hears nothing — the reviewer's probe, end to end. Mounting it makes no
-- call and opens nothing.)
ui.command {
	id = "fixture.dashboard_ask_at_mount",
	title = "Fixture: a bot whose dashboard.luau asks while rendering",
	run = function()
		page_state:set("ready")
		page_published("ready", 3 + page_rev)
	end,
}
ui.command {
	id = "fixture.dashboard_page",
	title = "Fixture: a bot home whose dashboard.luau draws its own Dashboard",
	run = function()
		page_state:set("ready")
		page_published("ready", 3 + page_rev)
	end,
}
-- Shared Bot v1 (PR 4): the local replica of a Shared Bot linked to Umi,
-- with active, invited, and revoked members, one member whose model has not
-- been reported, and one profile old enough to be marked stale. The engine's
-- `WatchSharedBots` stream would publish this same shape.
ui.command {
	id = "fixture.shared_members",
	title = "Fixture: Umi's Shared Bot members and profiles",
	run = function()
		local shared_bots = require("@account/shared_bots")
		local function stamp(seconds: number): string
			return os.date("!%Y-%m-%dT%H:%M:%SZ", seconds)
		end
		local at = NOW
		local owner_user = "uid:" .. string.rep("1", 64)
		local mei_user = "uid:" .. string.rep("2", 64)
		local ren_user = "uid:" .. string.rep("3", 64)
		shared_bots.seed({
			{
				id = "team-notes",
				title = "Team notes",
				ownerMemberId = "owner",
				ownerDeviceId = "mac",
				status = "active",
				shareMessages = true,
				shareMemory = true,
				members = {
					{ sharedBotId = "team-notes", memberId = "owner", peerDeviceId = "mac", userId = owner_user, role = "owner", state = "active", joinedAt = stamp(at - 30 * 24 * HOUR) },
					{ sharedBotId = "team-notes", memberId = "mei", peerDeviceId = "box", userId = mei_user, role = "member", state = "active", joinedAt = stamp(at - 5 * 24 * HOUR) },
					{ sharedBotId = "team-notes", memberId = "ren", peerDeviceId = "studio", userId = ren_user, role = "member", state = "active", joinedAt = stamp(at - 12 * 24 * HOUR) },
					{ sharedBotId = "team-notes", memberId = "newbie", peerDeviceId = "pending", role = "member", state = "invited" },
					{ sharedBotId = "team-notes", memberId = "old", peerDeviceId = "old-box", role = "member", state = "revoked", revokedAt = stamp(at - 2 * 24 * HOUR) },
				},
				devices = {
					{ sharedBotId = "team-notes", memberId = "owner", userId = owner_user, deviceId = "mac", state = "active", linkedAt = stamp(at - 30 * 24 * HOUR), approvedByDeviceId = nil, legacy = false },
					{ sharedBotId = "team-notes", memberId = "owner", userId = owner_user, deviceId = "mac-mini", state = "active", linkedAt = stamp(at - 10 * 24 * HOUR), approvedByDeviceId = "mac", legacy = false },
					{ sharedBotId = "team-notes", memberId = "mei", userId = mei_user, deviceId = "box", state = "active", linkedAt = stamp(at - 5 * 24 * HOUR), approvedByDeviceId = "mac", legacy = false },
					{ sharedBotId = "team-notes", memberId = "mei", userId = mei_user, deviceId = "mei-laptop", state = "active", linkedAt = stamp(at - 3 * 24 * HOUR), approvedByDeviceId = "box", legacy = false },
					{ sharedBotId = "team-notes", memberId = "ren", userId = ren_user, deviceId = "studio", state = "active", linkedAt = stamp(at - 12 * 24 * HOUR), approvedByDeviceId = "mac", legacy = false },
					{ sharedBotId = "team-notes", memberId = "newbie", deviceId = "pending", state = "invited", legacy = true },
					{ sharedBotId = "team-notes", memberId = "old", deviceId = "old-box", state = "revoked", linkedAt = stamp(at - 20 * 24 * HOUR), revokedAt = stamp(at - 2 * 24 * HOUR), legacy = true },
				},
				rooms = {
					{ id = "shared", sharedBotId = "team-notes", title = "Shared", createdAt = stamp(at - 30 * 24 * HOUR), updatedAt = stamp(at - 30 * 24 * HOUR) },
				},
				profiles = {
					{ memberId = "owner", displayName = "Mina", model = "claude-sonnet-4", harness = "claude", updatedAt = stamp(at - HOUR) },
					{ memberId = "mei", displayName = "Mei", model = "gpt-5.1", harness = "codex", updatedAt = stamp(at - 2 * HOUR) },
					{ memberId = "ren", displayName = "Ren", updatedAt = stamp(at - 10 * 24 * HOUR) },
					{ memberId = "old", displayName = "Old member", model = "claude-sonnet-4", harness = "claude", updatedAt = stamp(at - 20 * 24 * HOUR) },
				},
				links = {
					{ sharedBotId = "team-notes", localBotId = "umi", followedAt = stamp(at - 30 * 24 * HOUR) },
				},
				memoryEntries = {
					{ key = "notes", body = "Owner guidance v2\nKeeps decisions in one shared place.", revision = 2, updatedAt = stamp(at - HOUR) },
				},
				memoryRevisions = {
					{ key = "notes", body = "Owner guidance v1\nDecisions start here.", revision = 1, updatedAt = stamp(at - 2 * HOUR) },
					{ key = "notes", body = "Owner guidance v2\nKeeps decisions in one shared place.", revision = 2, updatedAt = stamp(at - HOUR) },
				},
				memoryProposals = {
					{
						id = "shared-proposal-1",
						key = "notes",
						body = "Owner guidance v3\nDecisions and links live together.\nSee https://example.com for the template.",
						baseRevision = 1,
						note = "Keep the template link next to the decision log.",
						authorMemberId = "mei",
						authorDeviceId = "box",
						state = "open",
						createdAt = stamp(at - 30 * 60),
					},
				},
				localMembership = { sharedBotId = "team-notes", ownerDeviceId = "mac", memberId = "owner", deviceId = "mac", userId = owner_user, state = "active" },
				replica = false,
			},
		})
	end,
}
-- Shared Bot v1 (PR 6): the owner's Shared Bot with shared memory entries and
-- retained revision history, so the owner diff-approval and rollback UI can be
-- exercised. The same document shape `WatchSharedBots` publishes.
ui.command {
	id = "fixture.shared_memory",
	title = "Fixture: an owner's editable Shared Bot memory with history",
	run = function()
		local shared_bots = require("@account/shared_bots")
		local function stamp(seconds: number): string
			return os.date("!%Y-%m-%dT%H:%M:%SZ", seconds)
		end
		local at = NOW
		shared_bots.seed({
			{
				id = "team-notes",
				title = "Team notes",
				ownerMemberId = "owner",
				status = "active",
				shareMessages = true,
				shareMemory = true,
				members = {
					{ sharedBotId = "team-notes", memberId = "owner", peerDeviceId = "mac", role = "owner", state = "active", joinedAt = stamp(at - 30 * 24 * HOUR) },
					{ sharedBotId = "team-notes", memberId = "mei", peerDeviceId = "box", role = "member", state = "active", joinedAt = stamp(at - 5 * 24 * HOUR) },
				},
				profiles = {
					{ memberId = "owner", displayName = "Mina", model = "claude-sonnet-4", harness = "claude", updatedAt = stamp(at - HOUR) },
					{ memberId = "mei", displayName = "Mei", model = "gpt-5.1", harness = "codex", updatedAt = stamp(at - 2 * HOUR) },
				},
				links = {
					{ sharedBotId = "team-notes", localBotId = "umi", followedAt = stamp(at - 30 * 24 * HOUR) },
				},
				messages = {
					{
						id = "shared-message-1",
						seq = 1,
						roomId = "shared",
						authorMemberId = "owner",
						authorDeviceId = "mac",
						kind = "user",
						text = "Welcome to the shared room.",
						createdAt = stamp(at - 3 * HOUR),
					},
				},
				memoryEntries = {
					{ key = "notes", body = "Owner guidance v2\nKeeps decisions in one shared place.", revision = 2, updatedAt = stamp(at - HOUR) },
				},
				memoryRevisions = {
					{ key = "notes", body = "Owner guidance v1\nDecisions start here.", revision = 1, updatedAt = stamp(at - 2 * HOUR) },
					{ key = "notes", body = "Owner guidance v2\nKeeps decisions in one shared place.", revision = 2, updatedAt = stamp(at - HOUR) },
				},
				memoryProposals = {
					{
						id = "shared-proposal-1",
						key = "notes",
						body = "Owner guidance v3\nDecisions and links live together.\nSee https://example.com for the template.",
						baseRevision = 1,
						note = "Keep the template link next to the decision log.",
						authorMemberId = "mei",
						authorDeviceId = "box",
						state = "open",
						createdAt = stamp(at - 30 * 60),
					},
				},
				localMembership = { sharedBotId = "team-notes", ownerDeviceId = "mac", memberId = "owner", state = "active" },
				replica = false,
			},
		})
	end,
}
-- Shared Bot v1 (PR 5): a member's local replica with the append-only shared
-- log already fetched, one pending outbox row from an offline owner, and a
-- SharedBotLink to Umi. The same document shape `WatchSharedBots` publishes.
ui.command {
	id = "fixture.shared_log",
	title = "Fixture: an append-only Shared Bot log, outbox, and link",
	run = function()
		local shared_bots = require("@account/shared_bots")
		local function stamp(seconds: number): string
			return os.date("!%Y-%m-%dT%H:%M:%SZ", seconds)
		end
		local at = NOW
		shared_bots.seed({
			{
				id = "team-notes",
				title = "Team notes",
				ownerMemberId = "owner",
				status = "active",
				shareMessages = true,
				shareMemory = true,
				members = {
					{ sharedBotId = "team-notes", memberId = "owner", peerDeviceId = "mac", role = "owner", state = "active", joinedAt = stamp(at - 30 * 24 * HOUR) },
					{ sharedBotId = "team-notes", memberId = "mei", peerDeviceId = "box", role = "member", state = "active", joinedAt = stamp(at - 5 * 24 * HOUR) },
				},
				profiles = {
					{ memberId = "owner", displayName = "Mina", model = "claude-sonnet-4", harness = "claude", updatedAt = stamp(at - HOUR) },
					{ memberId = "mei", displayName = "Mei", model = "gpt-5.1", harness = "codex", updatedAt = stamp(at - 2 * HOUR) },
				},
				links = {
					{ sharedBotId = "team-notes", localBotId = "umi", followedAt = stamp(at - 30 * 24 * HOUR) },
				},
				rooms = {
					{ id = "shared", sharedBotId = "team-notes", title = "Shared", createdAt = stamp(at - 30 * 24 * HOUR), updatedAt = stamp(at - 30 * 24 * HOUR) },
					{ id = "design", sharedBotId = "team-notes", title = "Design", createdAt = stamp(at - 10 * 24 * HOUR), updatedAt = stamp(at - 10 * 24 * HOUR) },
				},
				messages = {
					{
						id = "shared-message-1",
						seq = 1,
						roomId = "shared",
						authorMemberId = "owner",
						authorDeviceId = "mac",
						kind = "user",
						text = "Welcome to the shared room.",
						createdAt = stamp(at - 3 * HOUR),
					},
					{
						id = "shared-message-2",
						seq = 2,
						roomId = "shared",
						authorMemberId = "owner",
						authorDeviceId = "mac",
						kind = "bot_final",
						text = "Here is the plan: check https://example.com and run ls.",
						createdAt = stamp(at - 2 * HOUR),
					},
					{
						id = "shared-message-3",
						seq = 3,
						roomId = "design",
						authorMemberId = "owner",
						authorDeviceId = "mac",
						kind = "user",
						text = "Design room note.",
						createdAt = stamp(at - HOUR),
					},
				},
				outbox = {
					{
						idempotencyKey = "key-pending-1",
						sharedBotId = "team-notes",
						roomId = "shared",
						kind = "user",
						payload = { roomId = "shared", kind = "user", text = "Still waiting to send this note." },
						state = "pending",
					},
				},
				memoryEntries = {
					{ key = "notes", body = "Data https://example.com literal.", revision = 2, updatedAt = stamp(at - HOUR) },
				},
				memoryRevisions = {
					{ key = "notes", body = "Shared rule: review before posting.", revision = 1, updatedAt = stamp(at - 2 * HOUR) },
					{ key = "notes", body = "Data https://example.com literal.", revision = 2, updatedAt = stamp(at - HOUR) },
				},
				memoryProposals = {
					{
						id = "shared-proposal-1",
						key = "notes",
						body = "Data https://example.com literal.\nKeep the shared rule next to it.",
						baseRevision = 2,
						note = "Add the rationale to the notes entry.",
						authorMemberId = "mei",
						authorDeviceId = "box",
						state = "open",
						createdAt = stamp(at - 30 * 60),
					},
				},
				localMembership = {
					sharedBotId = "team-notes",
					ownerDeviceId = "mac",
					memberId = "mei",
					state = "active",
					syncSource = "peer",
					syncPeerDeviceId = "box",
					lastVerifiedEpoch = 2,
					lastVerifiedGeneration = 7,
					lastVerifiedAt = stamp(at - 2 * 60),
				},
				replica = true,
			},
		})
	end,
}
-- Shared Bot v2 (PR 6): the same member replica after an owner-sourced
-- verification that is now ten days old, so the sync UI shows the owner as
-- the source and marks the copy stale.
ui.command {
	id = "fixture.shared_sync_stale",
	title = "Fixture: a stale owner-sourced Shared Bot replica",
	run = function()
		local shared_bots = require("@account/shared_bots")
		local doc = shared_bots.get("team-notes")
		if doc then
			local at = NOW
			local next_doc = {}
			for key, value in pairs(doc) do
				next_doc[key] = value
			end
			next_doc.localMembership = {
				sharedBotId = "team-notes",
				ownerDeviceId = "mac",
				memberId = "mei",
				state = "active",
				syncSource = "owner",
				lastVerifiedEpoch = 1,
				lastVerifiedGeneration = 3,
				lastVerifiedAt = os.date("!%Y-%m-%dT%H:%M:%SZ", at - 10 * DAY),
			}
			next_doc.replica = true
			shared_bots.seed({ next_doc })
		end
	end,
}
-- Shared Bot v2 (PR 7): an incoming invitation this device has not answered:
-- the Bot Dashboard shows the owner's short User ID and Accept/Decline.
ui.command {
	id = "fixture.shared_invite_incoming",
	title = "Fixture: an incoming Shared Bot invitation",
	run = function()
		local shared_bots = require("@account/shared_bots")
		local function stamp(seconds: number): string
			return os.date("!%Y-%m-%dT%H:%M:%SZ", seconds)
		end
		local at = NOW
		local owner_user = "uid:" .. string.rep("4", 64)
		shared_bots.seed({
			{
				id = "studio-shared",
				title = "Studio shared",
				ownerMemberId = "owner",
				ownerDeviceId = "mac-mini",
				status = "active",
				shareMessages = true,
				shareMemory = false,
				members = {
					{ sharedBotId = "studio-shared", memberId = "owner", peerDeviceId = "mac-mini", userId = owner_user, role = "owner", state = "active", joinedAt = stamp(at - 2 * DAY) },
					{ sharedBotId = "studio-shared", memberId = "me", peerDeviceId = "mac", role = "member", state = "invited" },
				},
				devices = {
					{ sharedBotId = "studio-shared", memberId = "owner", userId = owner_user, deviceId = "mac-mini", state = "active", linkedAt = stamp(at - 2 * DAY), legacy = false },
					{ sharedBotId = "studio-shared", memberId = "me", deviceId = "mac", state = "invited", legacy = true },
				},
				rooms = {
					{ id = "shared", sharedBotId = "studio-shared", title = "Shared", createdAt = stamp(at - 2 * DAY), updatedAt = stamp(at - 2 * DAY) },
				},
				localMembership = {
					sharedBotId = "studio-shared",
					ownerDeviceId = "mac-mini",
					ownerUserId = owner_user,
					memberId = "me",
					state = "invited",
					deviceId = "mac",
				},
				replica = true,
			},
		})
	end,
}
-- The engine's title for a bot's additional chat lands on its row (issue
-- #225): a chat's row reads the title the engine gave it, whenever it got it,
-- and the UI makes up no "bot name N" of its own.
ui.command {
	id = "fixture.bot_chat_titled",
	title = "Fixture: a bot's chat named by its first turn",
	run = function()
		local c = find("bot-umi-2")
		if c then
			c.title = "Sort the invoices by client"
		end
		publish()
	end,
}
-- A bot with no chat this device knows (issue #212): its conversation lives
-- elsewhere and has not arrived, so the sidebar has its row and nothing under
-- it — no branch, no line, no empty state. Beside it, a bot whose only chat
-- is its main conversation (the row itself, issue #220) and one with several
-- additional chats, so the rows' grid can be read at every depth.
ui.command {
	id = "fixture.bot_tree_shapes",
	title = "Fixture: bots with no chat, one chat and several",
	run = function()
		model.bots = {
			{ id = "nova", name = "Nova", handle = "nova", device = "box", here = false, conversation = "bot-nova" },
			{ id = "sora", name = "Sora", handle = "sora", device = "mac", here = true, conversation = "bot-sora" },
			{ id = "umi", name = "Umi", handle = "umi", device = "mac", here = true, conversation = "bot-umi" },
		}
		local chats = {
			-- (A chat the person talks to the bot in: issue #425's Phase 3
			-- lists every one of them under the bot's row — there is no main
			-- conversation for the row itself to stand for.)
			{ id = "bot-sora", title = "Sora's conversation", bot = "sora", bot_kind = "chat", status = "working" },
			{ id = "bot-umi", title = "Umi's conversation", bot = "umi", bot_kind = "chat", status = "input" },
			{ id = "bot-umi-2", title = "Wiki articles", bot = "umi", bot_kind = "chat", unread = 2 },
			{ id = "bot-umi-3", title = "Changelog draft", bot = "umi", bot_kind = "chat", status = "input" },
		}
		for _, c in chats do
			if not find(c.id) then
				c.project = "atlas"
				c.device = "mac"
				c.updated = NOW
				c.created = NOW
				c.agent = "claude"
				table.insert(model.chats, c)
			end
		end
		publish()
	end,
}
-- A bot's chats in the order the engine lists them (issue #259): made one
-- after another, so the list arrives oldest first — what the sidebar kept
-- before it read the branch newest first. Two of them moved at the same
-- moment, so the id is the tiebreak; the last one in the list is not even the
-- newest, so neither the list's order nor a chat's place in it stands for
-- when it moved. The oldest chat's id is the lexicographically smallest and
-- the newest is not (issue #575), and they carry different states and unread
-- counts, so a bot row that copied whichever chat sorted first would say the
-- wrong one.
ui.command {
	id = "fixture.bot_chat_order",
	title = "Fixture: a bot's chats in the order they were made",
	run = function()
		model.bots = {
			{ id = "umi", name = "Umi", handle = "umi", device = "mac", here = true, conversation = "bot-umi" },
		}
		local chats = {
			-- (The id-smallest chat is the oldest and idle with unread
			-- messages; the newest asks. A bot row copying `row.chats[1]`
			-- would say the old chat's state and count — issue #575.)
			{ id = "bot-umi", title = "Umi's conversation", bot = "umi", bot_kind = "chat", status = "working", unread = 7 },
			{ id = "bot-umi-1", title = "Q&A 2", bot = "umi", bot_kind = "chat", updated = NOW - 3 * HOUR, created = NOW - 3 * HOUR },
			{ id = "bot-umi-2", title = "Q&A 3", bot = "umi", bot_kind = "chat", updated = NOW - 2 * HOUR, created = NOW - 2 * HOUR },
			{ id = "bot-umi-3", title = "Q&A 6", bot = "umi", bot_kind = "chat", updated = NOW - HOUR, created = NOW - HOUR, status = "input", unread = 3 },
			{ id = "bot-umi-4", title = "Q&A 9", bot = "umi", bot_kind = "chat", updated = NOW - 2 * HOUR, created = NOW - 4 * HOUR },
		}
		for _, c in chats do
			if not find(c.id) then
				c.project = "atlas"
				c.device = "mac"
				c.agent = "claude"
				table.insert(model.chats, c)
			end
		end
		publish()
	end,
}
-- The oldest chat of that branch written in now (issue #259): a chat's place
-- is when it last moved, so an existing one takes the top where a chat made
-- now would stand, the rows around it moving down.
-- A tall bot tree for the narrow-sidebar scroll regression: one bot with
-- forty additional chats, enough to extend past the viewport while leaving
-- the normal Chats section visible below it.
ui.command {
	id = "fixture.bot_many_chats",
	title = "Fixture: one bot with forty chats",
	run = function()
		model.bots = {
			{ id = "umi", name = "Umi", handle = "umi", device = "mac", here = true, conversation = "bot-umi" },
		}
		for i = 0, 40 do
			local id = if i == 0 then "bot-umi" else `bot-umi-{i}`
			local c = find(id)
			if not c then
				c = { id = id, project = "atlas", device = "mac", agent = "claude" }
				table.insert(model.chats, c)
			end
			c.title = if i == 0 then "Umi's conversation" else `Umi chat {i}`
			c.bot = "umi"
			c.bot_kind = "chat"
			c.updated = NOW - i * 60
			c.created = NOW - i * 60
		end
		publish()
	end,
}
-- A chat of Umi's past the first five has unread messages and another runs a
-- thread (issue #989): both stay shown while the rest still fold.
ui.command {
	id = "fixture.bot_many_chats_flagged",
	title = "Fixture: chats past five with unread messages and a running thread",
	run = function()
		local unread = find("bot-umi-7")
		if unread then
			unread.unread = 2
		end
		local running = find("bot-umi-9")
		if running then
			running.running_subagents = 1
		end
		publish()
	end,
}
ui.command {
	id = "fixture.bot_many_chats_unflagged",
	title = "Fixture: those chats read and their thread done",
	run = function()
		local unread = find("bot-umi-7")
		if unread then
			unread.unread = 0
		end
		local running = find("bot-umi-9")
		if running then
			running.running_subagents = 0
		end
		publish()
	end,
}
ui.command {
	id = "fixture.bot_chat_order_moved",
	title = "Fixture: the oldest of a bot's chats moved now",
	run = function()
		local c = find("bot-umi-1")
		if c then
			c.updated = NOW + 60
			publish()
		end
	end,
}
-- The empty chat a `+` made has a message now (issue #212): it counts as
-- used, so the next `+` makes a fresh chat rather than reopening it.
ui.command {
	id = "fixture.bot_chat_used",
	title = "Fixture: the empty chat a `+` made has a message",
	run = function()
		for _, c in model.chats do
			if c.empty then
				c.empty = nil
				c.updated = NOW + 1
			end
		end
		publish()
	end,
}
-- A bot renamed from its row's menu while its Dashboard is open (issue
-- #425's review): `RenameBot` moves the bot's row, and the Dashboard's head
-- reads the row.
ui.command {
	id = "fixture.bot_renamed",
	title = "Fixture: a bot renamed from its row",
	run = function()
		stub.rename_bot("umi", "Juno")
	end,
}
-- A bot's chats, as `ListBots` would stream them again: an empty chat under
-- Umi, for the Dashboard's `+` and the sidebar's to agree on (issue #212).
ui.command {
	id = "fixture.bot_empty_chat",
	title = "Fixture: a bot with an empty chat it made",
	run = function()
		table.insert(model.chats, {
			id = "bot-umi-empty",
			title = "Umi 4",
			project = "atlas",
			device = "mac",
			updated = NOW,
			created = NOW,
			agent = "claude",
			bot = "umi",
			bot_kind = "chat",
			empty = true,
		})
		publish()
	end,
}
-- An empty chat a bot opened (`new_bot_conversation`: `createdByChatId`
-- stamped, nothing said in it yet) under Umi (issue #894): unlike a
-- person's empty `+` chat, it takes a row in the sidebar and the
-- Dashboard's Conversations, so the person can find what the bot opened.
ui.command {
	id = "fixture.bot_opened_empty_chat",
	title = "Fixture: a bot with an empty chat it opened",
	run = function()
		if not find("bot-umi-opened") then
			table.insert(model.chats, {
				id = "bot-umi-opened",
				title = "Umi opened",
				project = "atlas",
				device = "mac",
				updated = NOW,
				created = NOW,
				agent = "claude",
				bot = "umi",
				bot_kind = "chat",
				empty = true,
				created_by_chat = "bot-umi",
			})
		end
		publish()
	end,
}
-- A draft put away in Umi's empty chat (issue #800): typed there, then
-- left for another chat, as the composer's drafts are kept
-- (screens/chat/shared's `show`): the `+` on Umi's row would reopen that
-- chat, draft and all.
ui.command {
	id = "fixture.bot_empty_chat_draft",
	title = "Fixture: a draft put away in Umi's empty chat",
	run = function()
		local shared = require("@app/screens/chat/shared")
		shared.show("bot-umi-empty")
		shared.text:set("a draft for later")
		shared.show("")
	end,
}
-- The same draft, taken out and cleared (issue #800): the empty chat is
-- left with nothing in it, as sending its draft or deleting its words
-- would leave it.
ui.command {
	id = "fixture.bot_empty_chat_draft_clear",
	title = "Fixture: Umi's empty chat draft cleared",
	run = function()
		local shared = require("@app/screens/chat/shared")
		shared.show("bot-umi-empty")
		shared.text:set("")
		shared.cargo:set({})
		shared.chosen:set({})
		shared.reply:set(nil)
		shared.show("")
	end,
}
-- Umi's empty chat showing with its draft out (issue #800): typed in it
-- and not yet left, so nothing is put away anywhere.
ui.command {
	id = "fixture.bot_empty_chat_draft_showing",
	title = "Fixture: Umi's empty chat showing, draft out",
	run = function()
		local shared = require("@app/screens/chat/shared")
		shared.show("bot-umi-empty")
		shared.text:set("being typed")
	end,
}
-- Another device's empty, archived chat under Umi (issue #605): the Settings
-- bot's shape — one bot id on two devices — where the other device's chat
-- must never be the one this device's `+` opens. Umi's row here is on "mac";
-- the chat sits on "box", archived, with nothing said in it.
ui.command {
	id = "fixture.bot_foreign_empty_chat",
	title = "Fixture: a bot with another device's empty archived chat",
	run = function()
		table.insert(model.archived, {
			id = "bot-umi-foreign-empty",
			title = "Umi 9",
			project = "atlas",
			device = "box",
			updated = NOW,
			created = NOW,
			agent = "claude",
			bot = "umi",
			bot_kind = "chat",
			empty = true,
		})
		publish()
	end,
}
-- This device's own empty, archived chat under Umi (issue #605): an archived
-- empty chat is not reused by `+` (issue #863) — archiving one retires it, so
-- a `+` makes a new chat rather than pulling the archived one back up.
ui.command {
	id = "fixture.bot_own_archived_empty_chat",
	title = "Fixture: a bot with its own device's empty archived chat",
	run = function()
		table.insert(model.archived, {
			id = "bot-umi-own-archived-empty",
			title = "Umi 8",
			project = "atlas",
			device = "mac",
			updated = NOW,
			created = NOW,
			agent = "claude",
			bot = "umi",
			bot_kind = "chat",
			empty = true,
		})
		publish()
	end,
}
-- Another device's non-empty chat under the same bot id (issue #618): the
-- Settings shape — one bot id on two devices — where the other device's chat
-- and its work must not appear in this device's sidebar branch, Dashboard
-- Conversations or work scope. Umi's row here is on "mac"; the chat and the
-- thread and task it carries sit on "box".
ui.command {
	id = "fixture.bot_foreign_chat",
	title = "Fixture: a bot with another device's non-empty chat",
	run = function()
		if not find("bot-umi-foreign") then
			table.insert(model.chats, {
				id = "bot-umi-foreign",
				title = "Foreign device chat",
				project = "borealis",
				device = "box",
				status = "input",
				updated = NOW,
				created = NOW,
				agent = "claude",
				bot = "umi",
				bot_kind = "chat",
			})
		end
		local threads = require("@account/bot_threads")
		local tasks = require("@account/tasks")
		threads.seed("bot-umi-foreign", {
			{ id = "t-foreign", bot = "umi", chat = "bot-umi-foreign-t1", parent = "bot-umi-foreign", turn = "xf", title = "Foreign thread", brief = "From box", device = "box", status = "running", created = NOW - 600, updated = NOW - 30, settled = 0 },
		})
		tasks.seed("bot-umi-foreign", {
			{ id = "k-foreign", bot = "umi", chat = "bot-umi-foreign", title = "Foreign task", status = "open", open = true, criteria = {}, threads = {}, created = NOW - 400, updated = NOW - 300, closed = 0 },
		})
		publish()
	end,
}
-- A legacy bot row with no device (issue #618): a row written before bots
-- carried a device keeps the unscoped read, so its chats still list.
ui.command {
	id = "fixture.bot_legacy_row",
	title = "Fixture: a legacy bot row with no device",
	run = function()
		for _, b in model.bots do
			if b.id == "umi" then
				b.device = ""
			end
		end
		publish()
	end,
}
-- A bot created after issue #425's Phase 3: `CreateBot` makes no chat, and
-- `OpenBotConversation` no longer mints one, so its row has no `conversation`
-- at all. Its automations still have to be read — they use an existing chat
-- chat — so this also records the automations read and serves the rows the
-- real host would, which is the one thing the seeded fixtures skip.
local automations_followed = ui.state("fixture_automations_followed", "" :: string)
-- What the settings' skills read targeted (the chat), so a test can see it is
-- one of the bot's own rather than the legacy conversation id.
local skills_target = ui.state("fixture_skills_target", "" :: string)
-- The settings' skills read, which needs a chat: record what it targeted and
-- answer as the host does. A bot's skills read must target a chat the bot
-- actually has — a kind-marked one or its legacy conversation — never "".
local function stub_skills_read()
	local info = require("@app/screens/panel/bot_info")
	info.invocations = function(_harness: string, chat: string)
		skills_target:set(chat)
		return { after = function(_, ok: any)
			if ok then
				ok({ rows = { { kind = "skill", name = "wiki-reading" } } })
			end
		end }
	end
end
ui.command {
	id = "fixture.bot_without_conversation",
	title = "Fixture: a bot made with no chat, as Phase 3 leaves it",
	run = function()
		local automations = require("@account/automations")
		local at = NOW
		for _, b in model.bots do
			if b.id == "umi" then
				b.conversation = nil
				-- (A real bot's row carries its binding; the skills read is
				-- keyed on the harness its agent declares.)
				b.backend = { harness = "claude-code", model = "opus-4.5" }
			end
		end
		automations.follow = function(bot: string?, stamp: string)
			automations_followed:set(`{bot}:{stamp}`)
			automations.seed(bot, {
				{ id = "a9", bot = bot, name = "Nightly without a chat", trigger = "Every day at 09:00", status = "active", paused = false, keepRunning = false, next = at + 3600, lastAt = 0 },
			})
		end
		stub_skills_read()
		publish()
	end,
}
-- A bot written before `botChatKind` existed (issue #425's Phase 3, review
-- round 3): its row names its conversation and the chat carries no kind, which
-- the rest of the UI keeps working. Its skills read must find that chat.
ui.command {
	id = "fixture.bot_with_legacy_conversation",
	title = "Fixture: a bot whose only chat is its pre-kind conversation",
	run = function()
		for _, b in model.bots do
			if b.id == "umi" then
				b.conversation = "bot-umi"
				b.backend = { harness = "claude-code", model = "opus-4.5" }
			end
		end
		-- (Rows from before kinds: no chat of Umi's carries one, so the only
		-- chat it "has" is the conversation its row names.)
		for _, c in model.chats do
			if (c :: any).bot == "umi" then
				c.bot_kind = nil
			end
		end
		stub_skills_read()
		publish()
	end,
}
-- One of those bots' conversations moving, as its chat's row does.
for _, word in { "working", "waiting", "input", "approval", "failed", "done" } do
	ui.command {
		id = `fixture.sora_{word}`,
		title = `Fixture: Sora's conversation is {word}`,
		run = function()
			local c = find("bot-sora")
			if not c then
				table.insert(model.chats, { id = "bot-sora", title = "Sora's conversation", project = "atlas", device = "mac", status = word, updated = NOW, created = NOW, agent = "claude" })
			else
				c.status = word
			end
			publish()
		end,
	}
end
ui.command {
	id = "fixture.sora_threads",
	title = "Fixture: Sora's conversation runs three threads",
	run = function()
		-- (Its subagents and its working side chats, as the chat row counts
		-- them: what the bot's row pill shows, issue #24.)
		local c = find("bot-sora")
		if c then
			c.running_subagents = 2
			c.working_side_chats = 1
			c.side_chats = 1
		end
		publish()
	end,
}
-- The same threads running while its conversation is at rest (issue #280):
-- the row carries the count and its corner's slot stands empty, so the count's
-- gap to the `+` can be read with no state's glyph between them.
ui.command {
	id = "fixture.sora_resting_threads",
	title = "Fixture: Sora runs three threads at rest",
	run = function()
		local c = find("bot-sora")
		if c then
			c.status = nil
			c.running_subagents = 2
			c.working_side_chats = 1
			c.side_chats = 1
		end
		publish()
	end,
}
-- A bot's additional chat runs a thread (issue #233): its own row carries the
-- background mark and the count, as the bot's row does, between its unread
-- count and its corner.
ui.command {
	id = "fixture.umi_chat_threads",
	title = "Fixture: Umi's wiki chat runs a thread",
	run = function()
		local c = find("bot-umi-2")
		if c then
			c.status = "working"
			c.running_subagents = 1
		end
		publish()
	end,
}
-- A bot's additional chat starts working (issue #222): its row's spinner
-- comes and goes beside the unread count, and the count must not move.
ui.command {
	id = "fixture.umi_chat_working",
	title = "Fixture: Umi's wiki chat is working",
	run = function()
		local c = find("bot-umi-2")
		if c then
			c.status = "working"
		end
		publish()
	end,
}
ui.command {
	id = "fixture.umi_chat_resting",
	title = "Fixture: Umi's wiki chat is at rest",
	run = function()
		local c = find("bot-umi-2")
		if c then
			c.status = nil
		end
		publish()
	end,
}
-- A bot's additional chat finished with messages nobody has read (issue #226):
-- its unread count already says the chat went unread, so its corner's done
-- check must not say it again.
ui.command {
	id = "fixture.umi_chat_done",
	title = "Fixture: Umi's wiki chat is done, with unread messages",
	run = function()
		local c = find("bot-umi-2")
		if c then
			c.status = "done"
		end
		publish()
	end,
}
-- The same chat with nothing unread (issue #226): the done check is the only
-- mark that says it, so it keeps the corner.
ui.command {
	id = "fixture.umi_chat_all_read",
	title = "Fixture: Umi's wiki chat is done, all read",
	run = function()
		local c = find("bot-umi-2")
		if c then
			c.status = "done"
			c.unread = nil
		end
		publish()
	end,
}
-- A bot's row at rest and at work (issue #222): its main conversation is the
-- bot's row, so its state is the row's own corner — which comes and goes
-- beside the `+`, and must not move the `+`.
ui.command {
	id = "fixture.umi_main_working",
	title = "Fixture: Umi works",
	run = function()
		local c = find("bot-umi")
		if c then
			c.status = "working"
		end
		publish()
	end,
}
ui.command {
	id = "fixture.umi_main_resting",
	title = "Fixture: Umi is at rest",
	run = function()
		local c = find("bot-umi")
		if c then
			c.status = nil
		end
		publish()
	end,
}
-- A bot's own row with its conversation done and unread (issue #226): the
-- unread count already says the chat went unread, so its corner's check steps
-- aside and the `+` beside it stays put.
ui.command {
	id = "fixture.umi_main_done_unread",
	title = "Fixture: Umi is done, with unread messages",
	run = function()
		local c = find("bot-umi")
		if c then
			c.status = "done"
			c.unread = 2
		end
		publish()
	end,
}
-- The same, all read (issue #226): the check is the only mark that says the
-- turn ended unseen, so it keeps the bot's corner.
ui.command {
	id = "fixture.umi_main_done_read",
	title = "Fixture: Umi is done, all read",
	run = function()
		local c = find("bot-umi")
		if c then
			c.status = "done"
			c.unread = nil
		end
		publish()
	end,
}
ui.command {
	id = "fixture.unread",
	title = "Fixture: messages nobody has read",
	run = function()
		-- (The engine's count on a chat's row: what its row says unread, issue
		-- #161. A person's chat and a bot's conversation, so both rows' pills
		-- are read.)
		local fixed = find("a1")
		if fixed then
			fixed.unread = 3
		end
		local sora = find("bot-sora")
		if sora then
			sora.unread = 120
		end
		publish()
	end,
}
ui.command {
	id = "fixture.sora_context",
	title = "Fixture: Sora's conversation reported its context",
	run = function()
		-- (The open conversation's own session, as the chat's row carries it:
		-- the numbers a bot's row once drew a ring from, issue #59.)
		local now = table.clone(fixture_chats:peek())
		now["bot-sora"] = {
			session = {
				id = "bot-sora",
				state = "ready",
				harness = "claude-code",
				model = "claude/sonnet-5",
				effort = "medium",
				access = "edits",
				project = "atlas",
				device = "mac",
				branch = "main",
				cwd = "/proj/atlas",
				running = false,
				steers = true,
				context_tokens = 152000,
				context_window = 200000,
			},
		}
		fixture_chats:set(now)
	end,
}
ui.command {
	id = "fixture.cloud_machines",
	title = "Fixture: Cloud sessions' machines among the devices",
	run = function()
		table.insert(model.devices, { id = "cloud-s1", name = "Cloud session", platform = "cloud", here = false, online = false, cloud = true })
		table.insert(model.devices, { id = "cloud-s2", name = "Cloud session", platform = "cloud", here = false, online = false, cloud = true })
		publish()
	end,
}
-- Cloud chats' machines, each with its own copy of the repository's
-- project (as the engine stamps them, one repository identity), as Wing's
-- beta.5 had them: zeronsh/zeron on three, acme/app on a fourth, and a
-- clone of zeronsh/zeron on this Mac too.
ui.command {
	id = "fixture.cloud_projects",
	title = "Fixture: Cloud machines, each with a copy of a repository's project",
	run = function()
		for i = 1, 4 do
			table.insert(model.devices, { id = `cloud-m{i}`, name = "Cloud session", platform = "cloud", here = false, online = false, cloud = true })
		end
		local zeron = { github = "zeronsh/zeron", repository = "github.com/zeronsh/zeron", path = "/home/user/zeron", git = true }
		for i, created in { 100, 300, 200 } do
			table.insert(model.projects, { id = `zc{i}`, name = "zeron", device = `cloud-m{i}`, path = zeron.path, git = true, github = zeron.github, repository = zeron.repository, created = created })
		end
		table.insert(model.projects, { id = "app1", name = "app", device = "cloud-m4", path = "/home/user/app", git = true, github = "acme/app", repository = "github.com/acme/app", created = 150 })
		table.insert(model.projects, { id = "zmac", name = "zeron", device = "mac", path = "/work/zeron", git = true, github = "zeronsh/zeron", repository = "github.com/zeronsh/zeron", created = 50 })
		table.insert(model.chats, { id = "zc1a", title = "Cloud fix", project = "zc1", device = "cloud-m1", status = "working", updated = NOW - 120, created = NOW - HOUR, agent = "claude" })
		table.insert(model.chats, { id = "zc2a", title = "Cloud docs", project = "zc2", device = "cloud-m2", updated = NOW - 2 * HOUR, created = NOW - 3 * HOUR, agent = "claude" })
		table.insert(model.archived, { id = "zc3a", title = "Cloud old", project = "zc3", device = "cloud-m3", updated = NOW - 30 * HOUR, created = NOW - 31 * HOUR, agent = "claude" })
		publish()
	end,
}
ui.command { id = "fixture.icons_outdated", title = "Fixture: an engine without project icons", menu = "Fixture", run = function()
	icons_refused = "outdated"
end }
stub.set_project_icon = function(id: string, icon: any): any
	local i = icon or {}
	if icons_refused then
		local word = icons_refused
		note(`set_project_icon_refused:{id}`)
		return {
			after = function(_, _ok: any, fail: ((any) -> ())?)
				ui.after(0, function()
					if fail then
						fail({ message = word })
					end
				end)
			end,
		}
	end
	note(`set_project_icon:{id}:{i.emoji or ""}:{i.image or ""}:{i.hue or ""}`)
	for _, p in model.projects do
		if p.id == id then
			p.icon = if i.emoji or i.image or i.hue then { emoji = i.emoji, image = i.image, hue = i.hue } else nil
		end
	end
	publish()
	return {
		after = function(_, ok: (any) -> (), _fail: any)
			ui.after(0, function()
				ok(nil)
			end)
		end,
	}
end

-- Adding a project (@account/projects), as the engine answers: each
-- device's home a folder of three (one a repository, one hidden), a drive,
-- and the project made arriving a beat after the answer, as the engine
-- tells the sessions.
local projects_stub = require("@account/projects") :: any
-- How long the engine takes to answer (`fixture.slow_folders`: as a real
-- one listing a big folder, long enough for a page's loading rows to show).
local answer_ms = 0
ui.command {
	id = "fixture.slow_folders",
	title = "Fixture: an engine slow to list folders",
	run = function()
		answer_ms = 600
	end,
}
local function answer(value: any): any
	return {
		after = function(_, ok: (any) -> (), fail: ((any) -> ())?)
			ui.after(answer_ms, function()
				if type(value) == "table" and value.refused then
					if fail then
						fail(value.refused)
					end
				else
					ok(value)
				end
			end)
		end,
	}
end
local HOMES = { mac = "/Users/me", box = "/home/me" }
projects_stub.folders = function(device: string, path: string?): any
	note(`folders:{device}:{path or "~"}`)
	local at = path or HOMES[device]
	if path == "/gone" then
		return answer({ refused = "No such file or directory (os error 2)" })
	end
	if at == HOMES[device] then
		return answer({
			path = at,
			truncated = false,
			entries = {
				{ name = "code", is_dir = true, is_repo = false },
				{ name = "notes", is_dir = true, is_repo = true },
				{ name = ".cache", is_dir = true, is_repo = false },
				{ name = "todo.txt", is_dir = false, is_repo = false },
			},
		})
	end
	-- (A system folder: one folder, and one a link to a folder, which the
	-- engine lists as no folder.)
	if at == "/var" then
		return answer({
			path = at,
			truncated = false,
			entries = { { name = "folders", is_dir = true, is_repo = false }, { name = "run", is_dir = false, is_repo = false } },
		})
	end
	-- (A drive with a project in it already.)
	if at == "/work" then
		return answer({ path = at, truncated = false, entries = { { name = "atlas", is_dir = true, is_repo = true } } })
	end
	return answer({ path = at, truncated = false, entries = { { name = "zephyr", is_dir = true, is_repo = true } } })
end
projects_stub.drives = function(device: string): any
	note(`drives:{device}`)
	return answer({ { name = "Work", path = "/work" } })
end
-- (Home's index: still scanning at a query's first ask, then two found,
-- one of them a folder Home lists already.)
local searched: { [string]: number } = {}
projects_stub.search_home = function(device: string, query: string): any
	note(`search_home:{device}:{query}`)
	searched[query] = (searched[query] or 0) + 1
	if query == "" or searched[query] == 1 then
		return answer({ matches = {}, indexing = query ~= "" })
	end
	local home = HOMES[device]
	return answer({
		matches = {
			{ path = `{home}/code/zephyr`, relative = "code/zephyr", is_repo = true },
			{ path = `{home}/code`, relative = "code", is_repo = false },
		},
		indexing = false,
	})
end
projects_stub.release_home = function(device: string)
	note(`release_home:{device}`)
end
projects_stub.clone = function(device: string, url: string, parent: string): any
	note(`clone:{device}:{url}:{parent}`)
	local name = string.match(url, "([^/]+)%.git$") or string.match(url, "([^/]+)$") or "repo"
	return answer({ path = `{parent}/{name}`, name = name })
end
local made = 0
projects_stub.add_url = function(device: string, url: string): any
	note(`add_url:{device}:{url}`)
	local owner, name = string.match(url, "github%.com/([^/]+)/([^/]+)")
	if not owner then
		owner, name = string.match(url, "^([^/]+)/([^/]+)$")
	end
	if not owner or not name then
		return answer({ refused = { message = "not a GitHub repository URL" } })
	end
	name = string.gsub(name, "%.git$", "")
	local repo = `{owner}/{name}`
	for _, p in model.projects do
		if p.github and string.lower(p.github) == string.lower(repo) then
			return answer({ id = p.id, name = p.name, path = p.path, alreadyRegistered = true, cloned = false })
		end
	end
	made += 1
	local id = `new{made}`
	local path = `{HOMES[device] or "/Users/me"}/repos/{name}`
	ui.after(0, function()
		table.insert(model.projects, { id = id, name = name, device = device, path = path, git = true, github = repo })
		publish()
	end)
	return answer({ id = id, name = name, path = path, alreadyRegistered = false, cloned = true })
end
projects_stub.create = function(device: string, path: string, git: boolean, repo: string?): any
	-- (A Cloud project's repository after it.)
	note(`create:{device}:{path}:{tostring(git)}{if repo then `:{repo}` else ""}`)
	made += 1
	local id = `new{made}`
	ui.after(0, function()
		local name = string.match(path, "([^/\\]+)$") or path
		table.insert(model.projects, { id = id, name = name, device = device, path = path, git = git, github = repo })
		publish()
	end)
	return answer(id)
end
-- A project's icon (@account/projects): no repository artwork here (the
-- initials show), a picture's size as the host reads it, the upload
-- answered with an edge URL, and that URL's file the picture itself.
local uploaded: { [string]: string } = {}
projects_stub.artwork = function(_p: any, done: (string?) -> ())
	ui.after(0, function()
		done(nil)
	end)
end
projects_stub.picture_size = function(path: string): any
	note(`picture_size:{path}`)
	-- (The captures' photo, at its own size.)
	if string.find(path, "plate-3-sunrise", 1, true) then
		return answer({ w = 2100, h = 700 })
	end
	return answer({ w = 64, h = 64 })
end
projects_stub.upload_icon = function(path: string, crop: any): any
	note(`upload_icon:{path}:{math.floor(crop.side + 0.5)}`)
	if string.find(path, "offline", 1, true) then
		return answer({ refused = { message = "offline" } })
	end
	-- (An edge without images of yours, as production's before its deploy.)
	if string.find(path, "unavailable", 1, true) then
		return answer({ refused = { message = "unavailable" } })
	end
	local url = `https://edge.test/auth/avatars/{string.rep("a", 32)}`
	uploaded[url] = path
	return answer(url)
end
projects_stub.forget_icon = function(url: string)
	note(`forget_icon:{url}`)
end
projects_stub.icon_file = function(url: string): any
	return answer(uploaded[url] or "assets/favicons/zeron.png")
end
projects_stub.delete = function(id: string): any
	note(`delete_project:{id}`)
	for i, p in model.projects do
		if p.id == id then
			table.remove(model.projects, i)
			break
		end
	end
	for i = #model.chats, 1, -1 do
		if model.chats[i].project == id then
			table.remove(model.chats, i)
		end
	end
	publish()
	return answer(nil)
end
-- Settings → Devices' Remove and Projects' rename, as the engine answers:
-- this device and one online refused, in the host's words.
stub.remove_device = function(id: string): any
	note(`remove_device:{id}`)
	for i, d in model.devices do
		if d.id == id then
			if d.here then
				return answer({ refused = "here" })
			elseif d.online then
				return answer({ refused = "online" })
			end
			table.remove(model.devices, i)
			break
		end
	end
	publish()
	return answer(nil)
end
stub.rename_project_or_say = function(id: string, name: string): any
	stub.rename_project(id, name)
	return answer(nil)
end
-- (Settings → Projects' Show in Finder.)
files_api.reveal = function(target: any, path: string): any
	note(`reveal:{target.space or target.chat or ""}:{target.root or ""}:{path}`)
	return settle(nil)
end
-- What a child chat answers (a task's held thread's card, issue #424): the
-- store's `respond_child`, which `lanes.answer_task` calls.
local store_stub = require("@app/screens/chat/store") :: any
store_stub.respond_child = function(chat: string, request: string, decision: string, option: string?): any
	note(`respond_child:{chat}:{request}:{option or decision}`)
	return settle(nil)
end
-- A session's turn stopped (Remove project stops those running first).
stub.stop = function(id: string): any
	note(`stop:{id}`)
	local c = find(id)
	if c then
		c.status = nil
	end
	publish()
	return answer(nil)
end
ui.command {
	id = "fixture.engine_offline",
	title = "Fixture: no engine to ask",
	run = function()
		no_engine = true
		model.devices = {}
		model.projects = {}
		model.chats = {}
		publish()
	end,
}
-- Sessions running in projects: two of Atlas's, and Solo's only one.
ui.command {
	id = "fixture.running_projects",
	title = "Fixture: Atlas busy twice, and Solo's one session running",
	run = function()
		local c = find("a2")
		if c then
			c.status = "working"
		end
		table.insert(model.projects, { id = "solo", name = "Solo", device = "mac", path = "/work/solo", git = true })
		table.insert(model.chats, { id = "s1", title = "Only one", project = "solo", device = "mac", status = "working", updated = NOW - 60, created = NOW - HOUR, agent = "claude" })
		publish()
	end,
}
ui.command {
	id = "fixture.nothing_heard",
	title = "Fixture: an engine that hasn't answered, nothing heard at all",
	run = function()
		unheard = true
		model.devices = {}
		model.projects = {}
		model.chats = {}
		publish()
	end,
}
ui.command {
	id = "fixture.no_devices",
	title = "Fixture: an engine that answered, with no devices",
	run = function()
		model.devices = {}
		publish()
	end,
}
ui.command {
	id = "fixture.box_online",
	title = "Fixture: devbox online now",
	run = function()
		for _, d in model.devices do
			if d.id == "box" then
				d.online = true
			end
		end
		publish()
	end,
}
-- More computers, as a long-lived account has: an old laptop not seen in
-- weeks, and a desktop on today; and a project on each.
ui.command {
	id = "fixture.more_devices",
	title = "Fixture: an old laptop and a desktop too",
	run = function()
		for _, d in model.devices do
			if d.id == "mac" then
				d.version = "0.2.140"
			elseif d.id == "box" then
				d.version = "0.2.139"
				d.seen = NOW - 3 * HOUR
			end
		end
		table.insert(model.devices, { id = "studio", name = "Mac Studio", platform = "macos", here = false, online = true, version = "0.2.140" })
		table.insert(model.devices, { id = "air", name = "Old MacBook Air", platform = "macos", here = false, seen = NOW - 41 * DAY, version = "0.2.88" })
		table.insert(model.projects, { id = "cartography", name = "Cartography", device = "studio", path = "/Users/ada/src/cartography", git = true })
		table.insert(model.projects, { id = "notes", name = "notes", device = "mac", path = "/Users/ada/Documents/notes", git = false })
		table.insert(model.projects, { id = "thesis", name = "Thesis", device = "air", path = "/Users/ada/thesis", git = true })
		publish()
	end,
}

-- What opens tabs in the panel, as plugins, links and the panel home do:
-- each its own tab (a PR from the GitHub plugin's board, a file, a page, a
-- terminal), named by a count.
local opened_tabs = ui.state("fixture_opened_tabs", 0)
local function panel_screen(): any
	return require("@app/screens/panel")
end
local function here(): string?
	local s = require("@app/screens/shell/route").session:peek()
	return if s then s.id else nil
end
for _, source in { "pr", "file", "url", "terminal" } do
	ui.command {
		id = `fixture.open_{source}`,
		title = `Fixture: open a {source} in the panel`,
		run = function()
			opened_tabs:add(1)
			local n, p = opened_tabs:peek(), panel_screen()
			if source == "pr" then
				p.open_plugin_tab(here(), { plugin = "github", kind = "pr", title = `PR #{n}`, data = { key = `pr{n}` } })
			elseif source == "file" then
				p.open_file(here(), `src/file{n}.rs`)
			elseif source == "url" then
				p.open_url(here(), `https://example.com/{n}`)
			else
				local state = require("@app/screens/panel/state")
				local k = state.key(here(), nil)
				if k then
					state.open(k, "terminal")
				end
			end
		end,
	}
end

-- What changes on the engine's side.
-- The engine's Waiting: Write the docs ends its turn waiting on its tests.
ui.command {
	id = "wait_on_tests",
	title = "Write the docs waits on its tests",
	run = function()
		local c = find("a2")
		c.status = "waiting"
		c.waiting = { { id = "bn1", kind = "process", label = "cargo test" } }
		publish()
	end,
}
ui.command {
	id = "activity_view",
	title = "The sidebar shows Activity",
	run = function()
		local act = require("@app/screens/shell/activity")
		act.on:set(true)
	end,
}
-- Write the docs delegated, ended its turn and waits: two subagents, one on
-- another device.
ui.command {
	id = "delegate",
	title = "Write the docs waits on its subagents",
	run = function()
		local c = find("a2")
		c.status = "waiting"
		c.waiting_since = os.time() - 4 * 60 - 5
		c.waiting = {
			{ id = "t1", kind = "chat", label = "Check the code samples", chat = "k1", device = model.devices[#model.devices].id, harness_name = "Codex" },
			{ id = "t2", kind = "chat", label = "Read the old guide", chat = "k2", device = c.device, harness_name = "Cursor" },
		}
		publish()
	end,
}
-- One of them asks to be allowed something (the chat's host says which).
ui.command {
	id = "delegate_asks",
	title = "A subagent of Write the docs asks for approval",
	run = function()
		local now = table.clone(sessions.now:peek() :: any)
		now.children = { a2 = {
			{ id = "k1", parent = "a2", title = "Check the code samples", device = model.devices[#model.devices].id, status = "input", updated = 20, created = 20, child_kind = "subagent", harness_name = "Codex" },
		} }
		sessions.now:set(now)
		ui.shared("chat.asks", {} :: { [string]: string }):set({ k1 = "approval" })
	end,
}
-- A bot's conversation with a thread under a thread, and the reviewer under it
-- asking (issue #382): a workflow opens its review thread under the implement
-- thread (`open_review` in crates/engine/src/rpc/workflows.rs), so the ask is a
-- grandchild's — which the conversation's own children do not carry, and which
-- its row must still raise. `deep_ask` is the approval; `deep_question` the
-- reviewer's question instead; `deep_cycle` names two chats as each other's
-- parent (only a hand-written list can), which the walk must not loop over.
-- The chat page says what an agent asks (`chat.asks`): an approval, a question.
local ask_kinds = ui.shared("chat.asks", {} :: { [string]: string })
local function deep_ask(kind: string?)
	local at = NOW
	local kids = (model :: any).children or {}
	kids["bot-sora"] = {
		{ id = "dfs", parent = "bot-sora", title = "Fix the invoice import", device = "mac", status = "done", updated = at - 600, created = at - 900, agent = "claude", child_kind = "subagent" },
	}
	kids["dfs"] = {
		{ id = "dfsr", parent = "dfs", title = "Review · review · Fix the invoice import", device = "mac", status = "input", since = at - 30, updated = at - 30, created = at - 300, agent = "claude", child_kind = "subagent" },
	}
	;(model :: any).children = kids
	local c = find("bot-sora")
	if c then
		c.status = "waiting"
	end
	publish()
	ask_kinds:set(if kind then { dfsr = kind } else {})
end
ui.command {
	id = "deep_approval",
	title = "A reviewer under Sora's implement thread asks for approval",
	run = function()
		deep_ask("approval")
	end,
}
ui.command {
	id = "deep_question",
	title = "A reviewer under Sora's implement thread asks a question",
	run = function()
		deep_ask("question")
	end,
}
-- The same ask under a task the conversation holds, open or closed (issue
-- #1041): a closed task's threads no longer raise their ask on the row above.
local function deep_task(status: string)
	deep_ask("approval")
	local at = NOW
	local tasks = require("@account/tasks")
	tasks.seed("bot-sora", {
		{
			id = "task-dfs",
			bot = "sora",
			chat = "bot-sora",
			title = "Fix the invoice import",
			status = status,
			open = status ~= "done" and status ~= "cancelled",
			criteria = {},
			threads = {
				{ id = "dfs", chat = "dfs", added = at - 900 },
				{ id = "dfsr", chat = "dfsr", added = at - 600 },
			},
			created = at - 900,
			updated = at - 30,
			closed = if status == "done" or status == "cancelled" then at - 30 else 0,
		},
	})
end
ui.command {
	id = "deep_task_open",
	title = "A reviewer under an open task asks for approval",
	run = function()
		deep_task("inProgress")
	end,
}
ui.command {
	id = "deep_cancelled_task",
	title = "A reviewer under a cancelled task asks for approval",
	run = function()
		deep_task("cancelled")
	end,
}
ui.command {
	id = "deep_done_task",
	title = "A reviewer under a done task asks for approval",
	run = function()
		deep_task("done")
	end,
}
ui.command {
	id = "deep_answered",
	title = "The reviewer's ask is answered",
	run = function()
		ask_kinds:set({})
	end,
}
-- A chat the person started under the implement thread (no `child_kind`), asking:
-- a side chat of the person's, which raises nothing on the conversation above it
-- at any depth, as a direct one doesn't.
ui.command {
	id = "deep_own_side",
	title = "A side chat of Sora's implement thread asks for approval",
	run = function()
		deep_ask(nil)
		local kids = (model :: any).children or {}
		kids["dfs"] = {
			{ id = "dfso", parent = "dfs", title = "My own side chat", device = "mac", status = "input", updated = NOW - 20, created = NOW - 60, agent = "claude" },
		}
		;(model :: any).children = kids
		publish()
		ask_kinds:set({ dfso = "approval" })
	end,
}
ui.command {
	id = "deep_cycle",
	title = "Two chats name each other as parents, one asking under them",
	run = function()
		local at = NOW
		local kids = (model :: any).children or {}
		kids["bot-sora"] = {
			{ id = "cyc1", parent = "bot-sora", title = "Overlap one", device = "mac", status = "working", updated = at - 20, created = at - 200, agent = "claude", child_kind = "subagent" },
		}
		kids["cyc1"] = {
			{ id = "cyc2", parent = "cyc1", title = "Overlap two", device = "mac", status = "working", updated = at - 20, created = at - 100, agent = "claude", child_kind = "subagent" },
		}
		kids["cyc2"] = {
			{ id = "cyc1", parent = "cyc2", title = "Overlap one", device = "mac", status = "working", updated = at - 20, created = at - 200, agent = "claude", child_kind = "subagent" },
			{ id = "cyc3", parent = "cyc2", title = "Overlap three", device = "mac", status = "input", updated = at - 10, created = at - 50, agent = "claude", child_kind = "subagent" },
		}
		;(model :: any).children = kids
		local c = find("bot-sora")
		if c then
			c.status = "working"
		end
		publish()
		ask_kinds:set({ cyc3 = "approval" })
	end,
}
-- Put to sleep for two hours and a minute (its corner: "3h").
ui.command {
	id = "sleep_a3",
	title = "Tidy the tests sleeps",
	run = function()
		stub.sleep("a3", os.time() + 2 * 3600 + 60)
	end,
}
-- A bot chat put to sleep, and woken from sleep (its corner counts down, then
-- wears the alarm): bot chat rows read the same state as a session's.
ui.command {
	id = "sleep_bot_umi",
	title = "Umi's wiki chat sleeps",
	run = function()
		stub.sleep("bot-umi-2", os.time() + 2 * 3600 + 60)
	end,
}
ui.command {
	id = "woke_bot_umi",
	title = "Umi's wiki chat woke from sleep",
	run = function()
		local c = find("bot-umi-2")
		if c then
			c.sleep_until = nil
			c.woke = os.time() - 30
			c.updated = os.time() - 30
			publish()
		end
	end,
}
-- Woken from sleep (its time came), not looked at since.
ui.command {
	id = "woke",
	title = "Tidy the tests woke from sleep",
	run = function()
		local c = find("a3")
		c.sleep_until = nil
		c.woke = os.time() - 30
		c.updated = os.time() - 30
		publish()
	end,
}
ui.command {
	id = "work",
	title = "Write the docs starts working",
	run = function()
		find("a2").status = "working"
		find("a2").updated = os.time()
		publish()
	end,
}
ui.command {
	id = "finish",
	title = "Fix the build finishes",
	run = function()
		find("a1").status = "done"
		publish()
	end,
}
ui.command {
	id = "rename_elsewhere",
	title = "Tidy the tests renamed on another device",
	run = function()
		find("a3").title = "Tidy every test"
		publish()
	end,
}
-- The engine's connection, as the host says it (`connection_<word>`:
-- unsaved, offline, reconnecting; `connection_fine`, healthy).
for _, word in { "unsaved", "offline", "reconnecting", "fine" } do
	ui.command {
		id = `connection_{word}`,
		title = `Connection: {word}`,
		run = function()
			(model :: any).connection = if word == "fine" then nil else word
			publish()
		end,
	}
end
-- Archived over the days (Settings → Archived): 37, by when each last
-- moved (today, yesterday, this week, earlier; anchored to today's start,
-- so a run near midnight groups them the same), two on Cloud machines of
-- their own.
local function day_start(at: number): number
	local d = os.date("*t", at) :: any
	d.hour, d.min, d.sec = 0, 0, 0
	return os.time(d)
end
ui.command {
	id = "archived_days",
	title = "Archived: 37 sessions over the days, two on Cloud",
	run = function()
		local titles = { "Port the sidebar fold", "Fix flaky login test", "Draft release notes", "Investigate memory spike", "Refactor engine RPC", "Theme picker polish", "Cloud machine warmup", "Update onboarding copy", "Bisect the scroll bug", "Rename settings keys", "Wire the panel home", "Audit the icon set" }
		local now = os.time()
		local today = day_start(now)
		local function at(i: number): number
			if i <= 3 then
				return math.max(today, now - i)
			elseif i <= 6 then
				return day_start(today - 43200) + 43200 + i
			elseif i <= 10 then
				return day_start(today - 3 * 86400) + 43200 + i
			end
			return day_start(today - (10 + i) * 86400) + 43200
		end
		model.archived = {}
		for i = 1, 37 do
			local p = if i % 3 == 0 then "borealis" else "atlas"
			local cloud = i == 4 or i == 20
			table.insert(model.archived, {
				id = `ar{i}`,
				title = if i <= #titles then titles[i] else `{titles[(i - 1) % #titles + 1]} {i}`,
				project = p,
				device = if cloud then `cloud-ar{i}` elseif p == "borealis" then "box" else "mac",
				updated = at(i),
				created = at(i) - 3 * HOUR,
				agent = if i % 4 == 1 then "openai" else "claude",
				harness = if i % 4 == 1 then "codex" else nil,
			})
		end
		publish()
	end,
}
-- One archived session, on a Cloud machine of its own.
ui.command {
	id = "archived_one_cloud",
	title = "Archived: one session, on Cloud",
	run = function()
		model.archived = { { id = "solo", title = "On a machine of its own", project = "atlas", device = "cloud-solo", updated = os.time() - 60, created = os.time() - HOUR, agent = "claude" } }
		publish()
	end,
}
ui.command {
	id = "archived_none",
	title = "Archived: none",
	run = function()
		model.archived = {}
		publish()
	end,
}
-- Restored elsewhere (another device): the first archived session.
-- Archived bots and subbots beside sessions, as Settings → Archived lists
-- them: name-level rows in their own cards, restored from there.
ui.command {
	id = "archived_bots_subbots",
	title = "Archived: bots and subbots beside sessions",
	run = function()
		model.archived_bots = {
			{ id = "oldbot", name = "Old bot", handle = "oldbot", device = "mac", archived_at = NOW - 3600 },
			{ id = "oldbot2", name = "Old bot two", handle = "oldbot2", device = "box", archived_at = NOW - 7200 },
		}
		subbots.seed({
			{ id = "s1", name = "implementer", description = "Builds the change.", scope = "shared", device = "mac", model = { inherit = true }, memory = "own", readOnly = false, done = false, worker = false },
			{ id = "oldsub", name = "Old subbot", description = "", scope = "shared", device = "mac", model = { inherit = true }, memory = "off", readOnly = true, done = true, worker = false },
		})
		publish()
	end,
}
ui.command {
	id = "archived_restored_elsewhere",
	title = "Archived: the first restored on another device",
	run = function()
		local c = table.remove(model.archived, 1)
		if c then
			table.insert(model.chats, c)
		end
		publish()
	end,
}
ui.command {
	id = "archived_delete_fails",
	title = "Archived: the host refuses to delete two",
	run = function()
		refused.ar2 = true
		refused.ar3 = true
	end,
}
ui.command {
	id = "session_delete_fails",
	title = "The host refuses to delete “Tidy the tests”",
	run = function()
		refused.a3 = true
	end,
}
ui.command {
	id = "archive_many",
	title = "Thirty sessions archived elsewhere",
	run = function()
		for i = 1, 30 do
			table.insert(model.archived, { id = `old{i}`, title = `Old {i}`, project = "atlas", device = "mac", updated = NOW - (100 + i) * HOUR, created = NOW - (200 + i) * HOUR, agent = "claude" })
		end
		publish()
	end,
}
-- Thousands archived (Settings → Archived builds what it shows): `Chat <n>`,
-- each seventh with no project nor a device still known, so nothing under
-- its name. (Kept across a reload, as the host's sessions are.)
local thousands = ui.state("fixture_archive_thousands", false)
local function archive_thousands()
	for i = 1, 2000 do
		local plain = i % 7 == 0
		table.insert(model.archived, {
			id = `many{i}`,
			title = `Chat {i}`,
			project = if plain then nil else "atlas",
			device = if plain then "gone" else "mac",
			updated = NOW - (200 + i) * HOUR,
			created = NOW - (300 + i) * HOUR,
			agent = "claude",
		})
	end
	publish()
end
if thousands:peek() then
	archive_thousands()
end
ui.command {
	id = "archive_thousands",
	title = "Two thousand sessions archived",
	run = function()
		thousands:set(true)
		archive_thousands()
	end,
}
-- Subagents running under Fix the build (`subagents_<n>`).
for _, n in { 0, 3, 120 } do
	ui.command {
		id = `subagents_{n}`,
		title = `Fix the build runs {n} subagents`,
		run = function()
			for _, c in model.chats do
				if c.id == "a1" then
					(c :: any).running_subagents = n
				end
			end
			publish()
		end,
	}
end
ui.command {
	id = "none_left",
	title = "Every session archived elsewhere",
	run = function()
		for _, c in model.chats do
			table.insert(model.archived, 1, c)
		end
		model.chats = {}
		publish()
	end,
}
ui.command {
	id = "no_projects",
	title = "No projects yet (a first launch)",
	run = function()
		model.projects = {}
		model.chats = {}
		model.archived = {}
		publish()
	end,
}
-- A session on an agent from the ACP registry, named by its harness alone
-- (its icon among `agent_icons`).
ui.command {
	id = "registry_session",
	title = "A session on Factory Droid",
	run = function()
		table.insert(model.chats, { id = "reg1", title = "Moved to Factory Droid", project = "atlas", device = "mac", updated = NOW - 3 * HOUR, created = NOW - 6 * HOUR, agent = "acp.factory-droid", harness = "acp.factory-droid" })
		publish()
	end,
}
-- A message in a chat that's running: the third most recent comes to the
-- top, as the engine's list says once a reply moves (src/slide_bench_tests.rs
-- sends one every two seconds). Its time by a count, not the clock, so every
-- run moves the same rows at the same frames.
local messages = 0
ui.command {
	id = "message",
	title = "A message lands in a running chat",
	run = function()
		local live = {}
		for _, c in model.chats do
			table.insert(live, c)
		end
		table.sort(live, function(a: any, b: any): boolean
			return a.updated > b.updated
		end)
		local c = live[math.min(3, #live)]
		if c then
			messages += 1
			c.updated = NOW + messages
			publish()
		end
	end,
}
ui.command {
	id = "arrive",
	title = "A new session arrives",
	run = function()
		table.insert(model.chats, 1, { id = "a4", title = "Brand new", project = "atlas", device = "mac", updated = os.time(), created = os.time(), agent = "claude" })
		publish()
	end,
}
ui.command {
	id = "many",
	title = "Four hundred sessions",
	run = function()
		for i = 1, 400 do
			table.insert(model.chats, { id = `m{i}`, title = `Many {i}`, project = "borealis", device = "box", updated = NOW - 100 * HOUR - i, created = NOW - 100 * HOUR - i, agent = "claude" })
		end
		publish()
	end,
}
-- Five hundred repositories on this computer and fifteen hundred sessions in
-- them, three each on branches of their own (`r<i>-<k>`): fifty touched in
-- the last day, four hundred and fifty in the last fortnight, the rest
-- older (GitHub's watch at scale: examples_tests' github_scale).
ui.command {
	id = "scale",
	title = "Five hundred repositories, fifteen hundred sessions",
	run = function()
		model.chats = {}
		for i = 1, 500 do
			table.insert(model.projects, { id = `r{i}`, name = `Repo {i}`, device = "mac", path = `/work/r{i}`, git = true })
			for k = 1, 3 do
				local n = (i - 1) * 3 + k
				local age = if n <= 50 then n * 60 elseif n <= 500 then DAY + n * 600 else 30 * DAY + n * 60
				table.insert(model.chats, { id = `s{n}`, title = `Session {n}`, project = `r{i}`, device = "mac", branch = `r{i}-{k}`, updated = os.time() - age, created = os.time() - age - HOUR, agent = "claude" })
			end
		end
		publish()
	end,
}
-- One of them, out of sight and old, starts working (the active tier).
ui.command {
	id = "scale_work",
	title = "An old session starts working",
	run = function()
		local s = find("s900")
		s.status = "working"
		s.updated = os.time()
		publish()
	end,
}
-- A plugin's page open (route `plugin`, a page of its own with a panel of
-- its own; no plugin draws it here): its panel's width beside a session's
-- (tests/panel_widths).
ui.command {
	id = "plugin_page",
	title = "A plugin's page",
	run = function()
		require("@app/screens/shell/route").plugin_page("fixture", "board")
	end,
}
-- Six more projects on this computer, a session each, older than Atlas's (Proj 1
-- the newest): by device then project, MacBook Pro holds seven project
-- groups, its first five then "Show 2 more" (tests/sidebar_tree).
ui.command {
	id = "many_projects",
	title = "Six more projects on this computer",
	run = function()
		for i = 1, 6 do
			table.insert(model.projects, { id = `p{i}`, name = `Proj {i}`, device = "mac", path = `/work/p{i}`, git = true })
			table.insert(model.chats, { id = `q{i}`, title = `Work in Proj {i}`, project = `p{i}`, device = "mac", updated = NOW - (10 + i) * HOUR, created = NOW - (20 + i) * HOUR, agent = "claude" })
		end
		publish()
	end,
}
-- Three more projects on this computer: Cobalt and Dune with every session
-- archived (empty: folded into the sidebar's "2 empty projects"), and Ember,
-- just added, with none at all (not empty: a new chat is about to start
-- in it) (tests/sidebar_empty_projects).
ui.command {
	id = "empty_projects",
	title = "Two projects with only archived sessions, one just added",
	run = function()
		table.insert(model.projects, { id = "cobalt", name = "Cobalt", device = "mac", path = "/work/cobalt", git = true })
		table.insert(model.projects, { id = "dune", name = "Dune", device = "box", path = "/srv/dune", git = true })
		table.insert(model.projects, { id = "ember", name = "Ember", device = "mac", path = "/work/ember", git = true })
		table.insert(model.archived, { id = "c1", title = "Old Cobalt work", project = "cobalt", device = "mac", updated = NOW - 72 * HOUR, created = NOW - 80 * HOUR, agent = "claude" })
		table.insert(model.archived, { id = "d1", title = "Old Dune work", project = "dune", device = "box", updated = NOW - 96 * HOUR, created = NOW - 100 * HOUR, agent = "claude" })
		publish()
	end,
}
-- Sixty projects with every session archived (Gone 1…60): the fold opened
-- is a long run of headers, built only as they show.
ui.command {
	id = "many_empty_projects",
	title = "Sixty projects with only archived sessions",
	run = function()
		for i = 1, 60 do
			table.insert(model.projects, { id = `g{i}`, name = `Gone {i}`, device = "mac", path = `/work/g{i}`, git = true })
			table.insert(model.archived, { id = `ga{i}`, title = `Gone work {i}`, project = `g{i}`, device = "mac", updated = NOW - (200 + i) * HOUR, created = NOW - (210 + i) * HOUR, agent = "claude" })
		end
		publish()
	end,
}
-- Links clicked in a chat: a pull request's, an issue's, another site's
-- (tests/plugin_links).
for id, url in {
	click_pr_link = "https://github.com/acme/atlas/pull/12/files",
	click_issue_link = "https://github.com/acme/atlas/issues/12",
	click_other_link = "https://example.com/acme/atlas/pull/12",
} do
	ui.command {
		id = id,
		title = id,
		run = function()
			require("@ds/links").take(url)
		end,
	}
end
-- Atlas cloned on the devbox too, with a session there (tests/sidebar_repository).
ui.command {
	id = "atlas_cloned_on_box",
	title = "Atlas is cloned on devbox",
	run = function()
		for _, p in model.projects do
			if p.id == "atlas" then
				p.repository, p.created = "commit:atlas", 100
			end
		end
		table.insert(model.projects, { id = "atlas-clone", name = "atlas-clone", device = "box", path = "/srv/atlas-clone", git = true, repository = "commit:atlas", created = 200 })
		table.insert(model.chats, { id = "cl1", title = "On the clone", project = "atlas-clone", device = "box", updated = NOW - 30 * HOUR, created = NOW - 30 * HOUR })
		publish()
	end,
}
-- A chat beside each of the five, to compose tabs from (tests/session_tabs).
ui.command {
	id = "partner_chats",
	title = "Five more chats",
	run = function()
		for i = 1, 5 do
			table.insert(model.chats, { id = `p{i}`, title = `Partner {i}`, project = "atlas", device = "mac", updated = NOW - 40 * HOUR - i, created = NOW - 40 * HOUR - i })
		end
		publish()
	end,
}
-- Two chats' titles long enough that each one's tab is as wide as its title may
-- go (tests/session_tabs).
ui.command {
	id = "long_titles",
	title = "Two chats with long titles",
	run = function()
		find("a1").title = "Desktop app performance investigation, first pass"
		find("a2").title = "Desktop app performance investigation, second pass"
		publish()
	end,
}
-- A session starts in Cobalt (another device's, say): it has one again.
ui.command {
	id = "cobalt_arrives",
	title = "A session starts in Cobalt",
	run = function()
		table.insert(model.chats, 1, { id = "c2", title = "Back in Cobalt", project = "cobalt", device = "mac", status = "working", updated = os.time(), created = os.time(), agent = "claude" })
		publish()
	end,
}
-- Proj 6's session (its oldest group) asks you something.
ui.command {
	id = "proj6_asks",
	title = "Work in Proj 6 waits on you",
	run = function()
		find("q6").status = "input"
		publish()
	end,
}
-- Atlas on two devices: a session of it on devbox, so
-- by project then device Atlas holds two device groups (tests/
-- sidebar_tree).
ui.command {
	id = "atlas_on_box",
	title = "Atlas has a session on devbox",
	run = function()
		table.insert(model.chats, { id = "a5", title = "Profile on the box", project = "atlas", device = "box", updated = NOW - 30 * 60, created = NOW - 40 * 60, agent = "claude" })
		publish()
	end,
}
-- Atlas's folder on devbox too, a project of its own there (the same
-- repository on another computer): a new chat in Atlas on devbox starts in
-- it (tests/sidebar_device_new_chat).
ui.command {
	id = "atlas_twin_on_box",
	title = "Atlas has a folder on devbox too",
	run = function()
		table.insert(model.projects, { id = "atlas-box", name = "Atlas", device = "box", path = "/srv/atlas", git = true })
		publish()
	end,
}
-- Fix the build's side chats, on this computer as Tidy the tests is (no branch):
-- the panel home's rows to set beside the sidebar's (tests/
-- sidebar_panel_parity). One moved last and made first, one the other way.
ui.command {
	id = "side_chats",
	title = "Fix the build has two side chats",
	run = function()
		(model :: any).children = {
			a1 = {
				{ id = "s1", parent = "a1", title = "Look into the flake", device = "mac", updated = NOW - 30, created = NOW - 5 * HOUR, agent = "claude" },
				{ id = "s2", parent = "a1", title = "Write the changelog", device = "mac", updated = NOW - 2 * HOUR, created = NOW - HOUR, agent = "openai" },
			},
		}
		publish()
	end,
}
-- Tidy the tests' side chats, one with a side chat of its own, and a Cloud
-- delegate (a computer's chat keeps that one when it's deleted): what its
-- delete says goes with it, as the host counts it (tests/
-- sidebar_delete_children; the counting is src/sessions.rs `deleted_with`).
ui.command {
	id = "tidy_side_chats",
	title = "Tidy the tests has three side chats",
	run = function()
		(model :: any).deleted_with = { a3 = { subagents = 0, sides = 3 } };
		(model :: any).children = {
			a3 = {
				{ id = "t1", parent = "a3", title = "Split the slow suite", device = "mac", updated = NOW - 40, created = NOW - HOUR, agent = "claude" },
				{ id = "t2", parent = "a3", title = "Drop the dead fixtures", device = "mac", updated = NOW - 50, created = NOW - HOUR, agent = "claude", child_kind = "side" },
				{ id = "t3", parent = "a3", title = "Run it on Cloud", device = "cloud-t3", updated = NOW - 60, created = NOW - HOUR, agent = "claude", child_kind = "subagent" },
			},
			t1 = {
				{ id = "t4", parent = "t1", title = "Time each test", device = "mac", updated = NOW - 70, created = NOW - HOUR, agent = "claude" },
			},
		}
		publish()
	end,
}
-- And a subagent of its own besides.
ui.command {
	id = "tidy_subagent",
	title = "Tidy the tests has a subagent",
	run = function()
		local kids = (model :: any).children or {}
		kids.a3 = kids.a3 or {}
		table.insert(kids.a3, { id = "t5", parent = "a3", title = "Find the flaky one", device = "mac", updated = NOW - 80, created = NOW - HOUR, agent = "claude", child_kind = "subagent" })
		;(model :: any).children = kids
		local with = (model :: any).deleted_with or {}
		with.a3 = { subagents = 1, sides = if with.a3 then with.a3.sides else 0 };
		(model :: any).deleted_with = with
		publish()
	end,
}
-- Atlas crowded: six more sessions under its three, older than them
-- ("Atlas 1" the newest), so it shows its first five and "Show 4 more".
ui.command {
	id = "crowd_atlas",
	title = "Six more sessions in Atlas",
	run = function()
		for i = 1, 6 do
			table.insert(model.chats, { id = `x{i}`, title = `Atlas {i}`, project = "atlas", device = "mac", updated = NOW - (3 + i) * HOUR, created = NOW - (10 + i) * HOUR, agent = "claude" })
		end
		publish()
	end,
}
-- Atlas's oldest asks you something (past its first five).
ui.command {
	id = "atlas_asks",
	title = "Atlas 6 waits on you",
	run = function()
		find("x6").status = "input"
		publish()
	end,
}
ui.command {
	id = "atlas_answered",
	title = "Atlas 6 answered",
	run = function()
		find("x6").status = nil
		publish()
	end,
}
-- Atlas taller than the list: fifty more sessions under its three, older
-- than them, "Atlas 45" working among the last of them (far past the
-- list's foot, idle ones before it and after).
ui.command {
	id = "tall_atlas",
	title = "Fifty more sessions in Atlas, one near its foot working",
	run = function()
		for i = 1, 50 do
			table.insert(model.chats, { id = `y{i}`, title = `Atlas {i}`, project = "atlas", device = "mac", status = if i == 45 then "working" else nil, updated = NOW - (3 + i) * HOUR, created = NOW - (60 + i) * HOUR, agent = "claude" })
		end
		publish()
	end,
}
-- Answer the review moves (Borealis, on devbox, the newest).
ui.command {
	id = "borealis_moves",
	title = "Answer the review moves",
	run = function()
		find("b2").updated = os.time() + 5
		publish()
	end,
}
ui.command {
	id = "ask",
	title = "Write the docs asks for approval",
	run = function()
		find("a2").status = "input"
		publish()
		ask_kinds:set({ a2 = "approval" })
	end,
}
-- A plugin narrowing the sidebar (`sidebar.filter`): to working sessions,
-- and to nonsense (a plugin's mistake, read as none). The host names the
-- plugin allowed to (`sidebar.filter_by`), as src/plugins does.
local sidebar_filter = ui.shared("sidebar.filter", nil :: any)
local sidebar_filter_by = ui.shared("sidebar.filter_by", nil :: any)
ui.command {
	id = "focus",
	title = "Focus shows working sessions only",
	run = function()
		sidebar_filter_by:set("Focus")
		sidebar_filter:set({ statuses = { "working", "nonsense" }, by = "Focus" })
	end,
}
ui.command {
	id = "focus_garbled",
	title = "A filter of the wrong shape",
	run = function()
		sidebar_filter:set({ statuses = "working", by = 7 })
	end,
}
-- The engine reconnecting: the sessions not there yet, then back.
ui.command {
	id = "reconnect",
	title = "The sessions go loading, then arrive",
	run = function()
		sessions.now:set({ state = "loading", devices = {}, projects = {}, chats = {}, archived = {}, places = { pinned = {}, sections = {} }, places_ready = false } :: any)
		ui.after(0, publish)
	end,
}
-- Chats ready before the engine's sidebar preferences: the places watch has
-- not arrived yet.
ui.command {
	id = "fixture.places_delayed",
	title = "Fixture: chats ready, places watch delayed",
	run = function()
		places_delayed:set(true)
		model.places = { pinned = {}, sections = {}, bots = { "sora", "umi" } }
		publish()
	end,
}
ui.command {
	id = "fixture.places_arrive",
	title = "Fixture: the engine's places watch arrives",
	run = function()
		places_delayed:set(false)
		publish()
	end,
}
-- Write the docs pinned (on another device).
ui.command {
	id = "pin",
	title = "Write the docs pinned",
	run = function()
		model.places = { pinned = { "a2" }, sections = model.places.sections }
		publish()
	end,
}
-- A section made, and folded on another device.
ui.command {
	id = "section",
	title = "A section of yours",
	run = function()
		model.places = { pinned = {}, sections = { { id = "later", name = "Later", sessions = { "b2" } } } }
		publish()
	end,
}
-- A section named longer than the sidebar is wide.
ui.command {
	id = "long_section",
	title = "A section with a long name",
	run = function()
		model.places = { pinned = {}, sections = { { id = "later", name = "Everything to read again before the release goes out on Friday", sessions = { "b2" } } } }
		publish()
	end,
}
ui.command {
	id = "fold_elsewhere",
	title = "Later folded on another device",
	run = function()
		local later = model.places.sections[1]
		if later then
			later.collapsed = true
			publish()
		end
	end,
}
ui.command {
	id = "hold_echo",
	title = "The engine answers places only when told",
	run = function()
		holding = true
	end,
}
ui.command {
	id = "tick",
	title = "A session's state moves (the places as the engine has them)",
	run = function()
		local c = model.chats[1]
		c.updated += 1
		publish()
	end,
}
ui.command {
	id = "echo",
	title = "The engine answers the places held",
	run = function()
		if held then
			for _, s in held.sections do
				for _, o in model.places.sections do
					if o.id == s.id then
						s.collapsed = o.collapsed
					end
				end
			end
			model.places = held
			held = nil
			publish()
		end
	end,
}
ui.command {
	id = "project_arrives",
	title = "A project arrives",
	run = function()
		table.insert(model.projects, { id = "cosmos", name = "Cosmos", device = "mac", path = "/work/cosmos", git = false })
		table.insert(model.chats, { id = "c1", title = "First in Cosmos", project = "cosmos", device = "mac", updated = os.time(), created = os.time(), agent = "claude" })
		publish()
	end,
}

local typed = ui.state("fixture_settings_query", "")
ui.command {
	id = "settings_typed",
	title = "Something typed in the settings search",
	run = function()
		typed:set("theme")
	end,
}
ui.command {
	id = "grouped_pages",
	title = "Settings pages under headings, a search over them",
	run = function()
		local settings = require("@app/screens/shell/settings")
		settings.head(function(): Node
			return ui.text { id = "settings-search", "Search settings" }
		end, { replaces = function(): boolean
			return typed:get() ~= ""
		end })
		settings.add { id = "profile", title = "Profile", group = "Personal", before = "general", view = function(): Node
			return ui.text { "Your profile" }
		end }
		settings.add { id = "devices", title = "This computer", group = "Devices", before = "archived", view = function(): Node
			return ui.text { "This computer" }
		end }
	end,
}

-- Edit project, opened on each kind of icon, and projects wearing icons
-- of their own (an emoji, a picture), for captures.
local function editor(): any
	return require("@app/screens/shell/project_editor")
end
ui.command { id = "fixture.edit_project", title = "Fixture: edit project", menu = "Fixture", run = function()
	editor().open("borealis")
end }
-- (Each copy of Atlas after `atlas_cloned_on_box`: tests/project_default.)
ui.command { id = "fixture.edit_project_atlas", title = "Fixture: edit Atlas", menu = "Fixture", run = function()
	editor().open("atlas")
end }
ui.command { id = "fixture.edit_project_atlas_clone", title = "Fixture: edit Atlas's clone", menu = "Fixture", run = function()
	editor().open("atlas-clone")
end }
ui.command { id = "fixture.edit_project_emoji", title = "Fixture: edit project, emoji", menu = "Fixture", run = function()
	editor().open("borealis", { kind = "emoji", emoji = "🚀", hue = "amber" })
end }
ui.command { id = "fixture.edit_project_image", title = "Fixture: edit project, image", menu = "Fixture", run = function()
	editor().open("borealis", {
		kind = "image",
		picture = { path = "assets/art/plate-3-sunrise.jpg", w = 2100, h = 700 },
		zoom = 1.35,
		centre = { x = 0.62, y = 0.5 },
	})
end }
ui.command { id = "fixture.edit_project_drop", title = "Fixture: edit project, image to drop", menu = "Fixture", run = function()
	editor().open("borealis", { kind = "image" })
end }
ui.command { id = "fixture.project_icons", title = "Fixture: projects with icons", menu = "Fixture", run = function()
	for _, p in model.projects do
		if p.id == "atlas" then
			p.icon = { emoji = "🚀", hue = "amber" }
		elseif p.id == "borealis" then
			p.icon = { image = "https://edge.test/auth/avatars/" .. string.rep("b", 32) }
		end
	end
	publish()
end }

-- A bot's Dashboard's work (issue #425): Umi's threads, its tasks (one in
-- each state the Kanban board's columns read) and an automation that will
-- wake it, seeded as the engine's stores list them. The reads are the
-- accounts' own (`bot_threads.seed`, `tasks.seed`, `automations.seed`), so
-- nothing here asks a host this fixture has none of.
ui.command {
	id = "fixture.bot_work",
	title = "Fixture: a bot's threads, tasks and an automation",
	run = function()
		local at = NOW
		local threads = require("@account/bot_threads")
		local tasks = require("@account/tasks")
		local automations = require("@account/automations")
		threads.seed("bot-umi", {
			{ id = "t1", bot = "umi", chat = "bot-umi-t1", parent = "bot-umi", turn = "x1", title = "Ingest the wiki", brief = "Read it", device = "mac", status = "running", created = at - 600, updated = at - 30, settled = 0 },
			{ id = "t2", bot = "umi", chat = "bot-umi-t2", parent = "bot-umi", turn = "x2", title = "Tidy the index", brief = "Tidy it", device = "mac", status = "completed", created = at - 3600, updated = at - 3000, settled = at - 3000, result = "Done" },
		})
		tasks.seed("bot-umi", {
			{ id = "k1", bot = "umi", chat = "bot-umi", title = "Sort the invoices", status = "open", open = true, criteria = {}, threads = {}, created = at - 400, updated = at - 300, closed = 0 },
			{ id = "k2", bot = "umi", chat = "bot-umi", title = "Read the wiki", status = "inProgress", open = true, criteria = { "Every page is read" }, threads = {}, created = at - 500, updated = at - 200, closed = 0 },
			{ id = "k3", bot = "umi", chat = "bot-umi", title = "Answer the reviewer", status = "waitingUser", open = true, criteria = {}, threads = {}, created = at - 600, updated = at - 100, closed = 0 },
			{ id = "k4", bot = "umi", chat = "bot-umi", title = "Ship the notes", status = "done", open = false, criteria = {}, threads = {}, created = at - 900, updated = at - 800, closed = at - 800 },
		})
		automations.seed("umi", {
			{ id = "a1", bot = "umi", name = "Read the nightly notes", trigger = "Every day at 09:00", status = "active", paused = false, keepRunning = false, next = at + 3600, lastAt = at - 3600, lastStatus = "completed" },
		})
		local usage = require("@account/usage")
		usage.follow = function() end
		usage.seed("umi", {
			fromMs = 0,
			toMs = at * 1000,
			timezone = "UTC",
			botId = "umi",
			totals = {
				records = 3,
				sessions = 2,
				turns = 3,
				turnsWithoutUsage = 0,
				incompleteRecords = 0,
				unpricedRecords = 0,
				pricedRecords = 3,
				uncachedInputTokens = 12000,
				cachedInputTokens = 48000,
				cacheCreationTokens = 1500,
				outputTokens = 2500,
				activeTokens = 16000,
				totalTokens = 64000,
				costUsd = 0.1234,
			},
			days = {
				{ day = "2026-06-14", totals = { records = 1, activeTokens = 6000, totalTokens = 26000, cachedInputTokens = 20000, costUsd = 0.05 } },
				{ day = "2026-06-15", totals = { records = 2, activeTokens = 10000, totalTokens = 38000, cachedInputTokens = 28000, costUsd = 0.0734 } },
			},
			models = {
				{
					provider = "claude-code",
					model = "claude-sonnet-4-5",
					totals = { records = 3, activeTokens = 16000, totalTokens = 64000, cachedInputTokens = 48000, costUsd = 0.1234 },
				},
			},
			bots = {},
			dayProviders = {},
		})
	end,
}
ui.command {
	id = "fixture.automation_due",
	title = "Fixture: automations due now",
	run = function()
		local automations = require("@account/automations")
		local at = os.time()
		automations.seed("umi", {
			{ id = "a2", bot = "umi", name = "Due reminder", trigger = "Once at 09:00", status = "active", paused = false, keepRunning = false, next = at + 20, lastAt = 0 },
			{ id = "a3", bot = "umi", name = "Overdue reminder", trigger = "Once at 08:00", status = "active", paused = false, keepRunning = false, next = at - 120, lastAt = 0 },
		})
	end,
}
ui.command {
	id = "fixture.usage_unpriced",
	title = "Fixture: usage with no cost estimate",
	run = function()
		local usage = require("@account/usage")
		usage.follow = function() end
		local at = NOW
		usage.seed("umi", {
			fromMs = 0,
			toMs = at * 1000,
			timezone = "UTC",
			botId = "umi",
			totals = {
				records = 1,
				sessions = 1,
				turns = 1,
				turnsWithoutUsage = 0,
				incompleteRecords = 0,
				unpricedRecords = 1,
				pricedRecords = 0,
				uncachedInputTokens = 500,
				cachedInputTokens = 0,
				cacheCreationTokens = 0,
				outputTokens = 60,
				activeTokens = 560,
				totalTokens = 560,
			},
			days = {},
			models = {
				{ provider = "opencode", model = "unknown-model", totals = { records = 1, activeTokens = 560, totalTokens = 560 } },
			},
			bots = {},
			dayProviders = {},
		})
	end,
}

-- Many settled tasks in one column, so the Dashboard's Kanban widget has more
-- than its default height cap to show (issue #686). Run after `fixture.bot_work`
-- to keep its four seeded tasks alongside these.
ui.command {
	id = "fixture.bot_many_tasks",
	title = "Fixture: many done tasks for the Dashboard widget height cap",
	run = function()
		local at = NOW
		local tasks = require("@account/tasks")
		local list = {}
		for _, t in tasks.of("bot-umi") do
			table.insert(list, t)
		end
		for i = 1, 16 do
			table.insert(list, {
				id = `k-done-{i}`,
				bot = "umi",
				chat = "bot-umi",
				title = `Finished item {i}`,
				status = "done",
				open = false,
				criteria = {},
				threads = {},
				created = at - 1000 - i,
				updated = at - 500 - i,
				closed = at - 500 - i,
			})
		end
		tasks.seed("bot-umi", list)
	end,
}

publish()

-- The plugins screen (what plugins ask of the shell: a tab in a panel, a
-- link), as the app loads it beside the shell: on for the tests that need
-- it (`shell_fixture.plugins`), so the rest stay as they are.
local plugins_on = ui.state("shell_fixture.plugins", false)
ui.effect(function()
	if plugins_on:get() then
		require("@app/screens/plugins")
	end
end)
-- The theme, for captures (as ui/chat_fixture.luau's).
ui.command { id = "theme_light", title = "Light theme", run = function() ui.theme.follow_system(false); ui.theme.current:set("zeron-light") end }
ui.command { id = "theme_dark", title = "Dark theme", run = function() ui.theme.follow_system(false); ui.theme.current:set("zeron-dark") end }
local shell = require("@app/screens/shell")
return shell()
