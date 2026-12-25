-- A bot's conversation with the right panel open, for
-- tests/bot_pane.test.luau: the panel the bot's own surface stands in
-- (screens/panel/bot_info, ADR 0016), over made-up rows as the shell's store
-- has them (a bot, its conversation, an ordinary chat beside it).
--
-- Here, beside app.luau, as a mounted script loads modules from its own
-- directory down.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local sessions = require("@account/sessions")
local mcp = require("@account/mcp")
local threads = require("@account/bot_threads")
local tasks = require("@account/tasks")
local automations = require("@account/automations")
local subbots = require("@account/subbots")
local projects_stub = require("@account/projects")
local chat_store = require("@app/screens/chat/store")
local AddProject = require("@app/screens/shell/add_project")
local Panel = require("@app/screens/panel")
-- (No Rust host here: the browser host's one-way actions are no-ops.)
local browser_api = require("@app/screens/panel/browser_api") :: any
browser_api.host_call = function(_name: string, _arg: any) end
local desktop_api = require("@app/screens/panel/desktop_api") :: any
local desktop_fixture = require("@app/desktop_fixture") :: any
desktop_api.open, desktop_api.close, desktop_api.status = desktop_fixture.open, desktop_fixture.close, desktop_fixture.status
desktop_api.takeover, desktop_api.input, desktop_api.stop = desktop_fixture.takeover, desktop_fixture.input, desktop_fixture.stop
desktop_api.map, desktop_api.chord, desktop_api.state = desktop_fixture.map, desktop_fixture.chord, desktop_fixture.state
desktop_api.machine, desktop_api.machines = desktop_fixture.machine, desktop_fixture.machines

-- The open lane, noted (`open_lane:<child chat id>`): the panel opens a
-- lane tab for a thread's row, whose own watch the host would answer — here
-- a plain action of the fixture's (zgx's `ui.actions`), as a test's host
-- would, so the row's click is looked at and not the engine's absence.
local calls = ui.state("test_bot_pane_calls", "")
local function note(text: string)
	local said = calls:peek()
	calls:set(if said == "" then text else `{said},{text}`)
end
-- Ada's `worker`, as its own listing answers it (issue #371): the account's
-- list holds no worker (the engine leaves it out), so the pane reads it here,
-- through `subbots.bot_request` — the call's stand-in. A write lands on this
-- row, so what the card reads back is the write it made, not the fixture's
-- first guess. (The row is the
-- engine's wire shape — `ownerBotId`, `model.inheritParent` and `binding` — as
-- `ListSubbots` answers it, since the store maps it like any other.)
local WORKER: any = {
	id = "Ada:worker",
	name = "worker",
	scope = "own",
	ownerBotId = "Ada",
	deviceId = "mac",
	model = { inheritParent = true },
	memory = "inherit",
}

ui.actions {
	["chat.open_lane"] = function(arg: any)
		local id = if type(arg) == "table" and type(arg.id) == "string" then arg.id else ""
		note(`open_lane:{id}`)
	end,
	-- A worker's own writes (issue #316): noted with what the card sent
	-- (`configure:<subbot id>:<field>=<value>` for the fields it names), so a
	-- test reads the call, not the control. The worker's row is written too, as
	-- `WatchBots`' listing would bring it back (#371) — a write that landed
	-- shows in the card, one the engine refused does not.
	["subbots.configure"] = function(arg: any)
		local subbot = if type(arg) == "table" and type(arg.subbot) == "string" then arg.subbot else ""
		local said = {}
		for _, field in { "modelInherit", "harness", "model", "reasoning", "readOnly" } do
			local value = if type(arg) == "table" then arg[field] else nil
			if value ~= nil then
				table.insert(said, `{field}={value}`)
			end
		end
		note(`configure:{subbot}:{table.concat(said, ":")}`)
	end,
	-- A bot's threads setting (issue #639): noted and written onto the bot row,
	-- as `WatchBots` would bring it back.
	["sessions.set_bot_threads"] = function(arg: any)
		local bot = if type(arg) == "table" and type(arg.bot) == "string" then arg.bot else ""
		local said = {}
		for _, field in { "modelInherit", "harness", "model", "reasoning" } do
			local value = if type(arg) == "table" then arg[field] else nil
			if value ~= nil then
				table.insert(said, `{field}={value}`)
			end
		end
		note(`threads:{bot}:{table.concat(said, ":")}`)
		local rows = {}
		for _, b in sessions.now:get().bots do
			local row = table.clone(b)
			if row.id == bot then
				local t = table.clone(row.threads or {})
				if arg.modelInherit ~= nil then
					t.model = if arg.modelInherit == "false"
						then { harness = arg.harness, model = arg.model, reasoning = arg.reasoning }
						else nil
				end
				row.threads = t
			end
			table.insert(rows, row)
		end
		sessions.now:set_key({ "bots" }, rows)
		return { after = function(_, ok: (any) -> ()) ui.after(0, function() ok(bot) end) end }
	end,
}

-- The app's projects and one bot's links, as the pages read them (issue #305):
-- `projects.*` answers as the engine would (this device's home a folder of
-- two), and `LinkBotProject` / `UnlinkBotProject` are noted, then the bot's row
-- written as `WatchBots` would bring it back — so the pane follows the write it
-- made, and a project linked there is the project the app's list holds.
local function answer(value: any): any
	return {
		after = function(_, ok: (any) -> (), fail: ((any) -> ())?)
			ui.after(0, function()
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
-- A bot's dedicated decision model (ADR 0091): noted as what it said —
-- `decision_model:<bot>:harness=…:model=…` or `decision_model:<bot>:clear=true`
-- — and landed on the bot row as `WatchBots` would bring it back.
ui.actions {
	["sessions.set_bot_decision_model"] = function(arg: any): any
		local bot = if type(arg) == "table" and type(arg.bot) == "string" then arg.bot else ""
		local clear = type(arg) == "table" and arg.clear == "true"
		local said = {}
		if clear then
			table.insert(said, "clear=true")
		else
			for _, field in { "harness", "model", "reasoning" } do
				local value = if type(arg) == "table" then arg[field] else nil
				if value ~= nil then
					table.insert(said, `{field}={value}`)
				end
			end
		end
		note(`decision_model:{bot}:{table.concat(said, ":")}`)
		local rows = {}
		for _, b in sessions.now:get().bots do
			local row = table.clone(b)
			if row.id == bot then
				row.decisionModel = if clear
					then nil
					else { harness = arg.harness, model = arg.model, reasoning = arg.reasoning }
			end
			table.insert(rows, row)
		end
		sessions.now:set_key({ "bots" }, rows)
		return answer(bot)
	end,
}

-- A bot's pinned title model: noted and landed on the bot row as `WatchBots`
-- would bring it back (clear leaves it nil, inheriting device/Auto).
ui.actions {
	["sessions.set_bot_title_model"] = function(arg: any): any
		local bot = if type(arg) == "table" and type(arg.bot) == "string" then arg.bot else ""
		local clear = type(arg) == "table" and arg.clear == "true"
		local said = {}
		if clear then
			table.insert(said, "clear=true")
		else
			for _, field in { "harness", "model", "reasoning" } do
				local value = if type(arg) == "table" then arg[field] else nil
				if value ~= nil then
					table.insert(said, `{field}={value}`)
				end
			end
		end
		note(`title_model:{bot}:{table.concat(said, ":")}`)
		local rows = {}
		for _, b in sessions.now:get().bots do
			local row = table.clone(b)
			if row.id == bot then
				row.titleModel = if clear
					then nil
					else { harness = arg.harness, model = arg.model, reasoning = arg.reasoning }
			end
			table.insert(rows, row)
		end
		sessions.now:set_key({ "bots" }, rows)
		return answer(bot)
	end,
}

local HOME = "/Users/ada"
-- The rows `subbots.list { bot = … }` answers with (issue #371): Ada's own
-- `worker` first, then — nothing else, since the account's list is where the
-- subbots people made are read. `LoadBot`'s stand-in, and the row a write to
-- the worker lands on, so the card reads back what it wrote.
subbots.bot_request = function(bot: string): any
	if bot == "Ada" then
		return answer({ subbots = { WORKER } })
	end
	return answer({ subbots = {} })
end
projects_stub.folders = function(device: string, path: string?): any
	note(`folders:{device}:{path or "~"}`)
	return answer({
		path = path or HOME,
		truncated = false,
		entries = {
			{ name = "pond", is_dir = true, is_repo = true },
			{ name = "zephyr", is_dir = true, is_repo = true },
		},
	})
end
projects_stub.drives = function(device: string): any
	note(`drives:{device}`)
	return answer({ { name = "Macintosh HD", path = "/" } })
end
projects_stub.search_home = function(device: string, query: string): any
	note(`search_home:{device}:{query}`)
	return answer({ matches = {}, indexing = false })
end
projects_stub.release_home = function(device: string)
	note(`release_home:{device}`)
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
	for _, p in sessions.now:get().projects do
		if p.github and string.lower(p.github) == string.lower(repo) then
			return answer({ id = p.id, name = p.name, path = p.path, alreadyRegistered = true, cloned = false })
		end
	end
	made += 1
	local id = `made{made}`
	local path = `{HOME}/repos/{name}`
	ui.after(0, function()
		local rows = table.clone(sessions.now:get().projects)
		table.insert(rows, { id = id, name = name, device = device, path = path, git = true, github = repo })
		sessions.now:set_key({ "projects" }, rows)
	end)
	return answer({ id = id, name = name, path = path, alreadyRegistered = false, cloned = true })
end
projects_stub.create = function(device: string, path: string, git: boolean, repo: string?): any
	-- (The project arriving a beat after the answer, as the engine tells the
	-- sessions: the same way round as the app's own list.)
	note(`create:{device}:{path}:{tostring(git)}`)
	made += 1
	local id = `made{made}`
	ui.after(0, function()
		local rows = table.clone(sessions.now:get().projects)
		table.insert(rows, { id = id, name = (string.match(path, "([^/\\]+)$") or path), device = device, path = path, git = git, github = repo })
		sessions.now:set_key({ "projects" }, rows)
	end)
	return answer(id)
end
-- How a message sent while one of the bot's turns runs reaches it (issue #428):
-- the row the pane reads (`sessions.Bot.sendMode`), written as `WatchBots`
-- would bring it back — so a pick is the row's own word, and clearing it is
-- the device's again.
sessions.set_bot_send_mode = function(bot: string, mode: string?): any
	note(`send_mode:{bot}:{mode or "default"}`)
	local rows = {}
	for _, b in sessions.now:get().bots do
		local row = table.clone(b)
		if b.id == bot then
			row.sendMode = mode
		end
		table.insert(rows, row)
	end
	sessions.now:set_key({ "bots" }, rows)
	return answer(bot)
end
-- Whether a bot offers the engine's `development` workflow (issue #999):
-- noted and written onto its row, as `WatchBots` brings it back.
sessions.set_bot_development_workflow = function(bot: string, enabled: boolean): any
	note(`development_workflow:{bot}:{if enabled then "true" else "false"}`)
	local rows = {}
	for _, b in sessions.now:get().bots do
		local row = table.clone(b)
		if b.id == bot then
			row.developmentWorkflow = enabled
		end
		table.insert(rows, row)
	end
	sessions.now:set_key({ "bots" }, rows)
	return answer(bot)
end
-- A bot's own thread limits (issue #406): written on its flat row
-- (`threadLimits`), as `WatchBots` brings it back — a field nil is a cap handed
-- back to this device's default. The row is merged field by field, as the
-- engine keeps it, so a cap the write does not name stays what it was.
-- (Registered as the app's own action: `@account/limits` calls the host's
-- `sessions.set_bot_thread_limits` itself, not through the `sessions` module,
-- so a test's host — or this fixture — has to answer the name.)
local function write_thread_limits(arg: any): any
	if type(arg) ~= "table" then
		return answer(nil)
	end
	local bot = if type(arg.bot) == "string" then arg.bot else ""
	local said = {}
	for _, field in { "openPerBot", "maxPerTask" } do
		table.insert(said, `{field}={arg[field] == nil and "default" or tostring(arg[field])}`)
	end
	note(`limits:{bot}:{table.concat(said, ":")}`)
	local rows = {}
	for _, b in sessions.now:get().bots do
		local row = table.clone(b)
		if b.id == bot then
			-- (The write is the whole set of caps, as `SetBotThreadLimits` takes
			-- them: a field the pane sent nil is a cap handed back to the
			-- device's default, so the row keeps only the numbers it named.)
			local next_limits = {}
			for _, field in { "openPerBot", "maxPerTask" } do
				if type(arg[field]) == "number" then
					next_limits[field] = arg[field]
				end
			end
			row.threadLimits = next_limits
		end
		table.insert(rows, row)
	end
	sessions.now:set_key({ "bots" }, rows)
	return answer(bot)
end
ui.actions {
	["sessions.set_bot_thread_limits"] = write_thread_limits,
}

-- A bot's MCP attachment set and optional zeron tool profile (issue #659):
-- noted and written on its row, as `WatchBots` would bring them back.
local function write_mcp_servers(arg: any): any
	if type(arg) ~= "table" then
		return answer(nil)
	end
	local bot = if type(arg.bot) == "string" then arg.bot else ""
	local servers: { string } = {}
	for _, id in (if type(arg.mcpServers) == "table" then arg.mcpServers else {}) do
		if type(id) == "string" then
			table.insert(servers, id)
		end
	end
	note(`mcp_servers:{bot}:{table.concat(servers, "+")}`)
	local rows = {}
	for _, b in sessions.now:get().bots do
		local row = table.clone(b)
		if row.id == bot then
			row.mcpServers = servers
		end
		table.insert(rows, row)
	end
	sessions.now:set_key({ "bots" }, rows)
	return answer(bot)
end
local function write_tool_profile(arg: any): any
	if type(arg) ~= "table" then
		return answer(nil)
	end
	local bot = if type(arg.bot) == "string" then arg.bot else ""
	local profile = if type(arg.profile) == "string" then arg.profile else nil
	local categories: { string }? = nil
	if type(arg.categories) == "table" then
		categories = {}
		for _, category in arg.categories do
			if type(category) == "string" then
				table.insert(categories, category)
			end
		end
	end
	local said = if profile then `profile={profile}` else `categories={table.concat(categories or {}, "+")}`
	note(`tool_profile:{bot}:{said}`)
	local rows = {}
	for _, b in sessions.now:get().bots do
		local row = table.clone(b)
		if row.id == bot then
			if profile == "full" then
				row.toolProfile = { profile = "full" }
			elseif profile == "default" then
				row.toolProfile = nil
			elseif categories ~= nil then
				if #categories == 0 then
					row.toolProfile = nil
				else
					row.toolProfile = { profile = "default", categories = categories }
				end
			end
		end
		table.insert(rows, row)
	end
	sessions.now:set_key({ "bots" }, rows)
	return answer(bot)
end
ui.actions {
	["sessions.set_bot_mcp_servers"] = write_mcp_servers,
	["sessions.set_bot_tool_profile"] = write_tool_profile,
}

sessions.link_bot_project = function(bot: string, space: string): any
	note(`link:{bot}:{space}`)
	local rows = {}
	for _, b in sessions.now:get().bots do
		local row = table.clone(b)
		if b.id == bot then
			local kept = {}
			for _, l in b.projects or {} do
				if l.spaceId ~= space then
					table.insert(kept, l)
				end
			end
			table.insert(kept, { spaceId = space, linkedAt = "2026-02-03T04:05:06Z" })
			row.projects = kept
		end
		table.insert(rows, row)
	end
	sessions.now:set_key({ "bots" }, rows)
	return answer(bot)
end
sessions.unlink_bot_project = function(bot: string, space: string): any
	note(`unlink:{bot}:{space}`)
	local rows = {}
	for _, b in sessions.now:get().bots do
		local row = table.clone(b)
		if b.id == bot then
			local kept = {}
			for _, l in b.projects or {} do
				if l.spaceId ~= space then
					table.insert(kept, l)
				end
			end
			row.projects = kept
		end
		table.insert(rows, row)
	end
	sessions.now:set_key({ "bots" }, rows)
	return answer(bot)
end

-- The person's own word on a run (`RecordWorkflowVerdict` over the app's
-- connection, issue #341): noted (`decide:<run>:<verdict>:<reason>`), then the
-- task's rows written as the engine would leave them — the verdict recorded
-- on the run, and the run's stage moved where the template's transition says
-- so. The engine's `confirm` gate is not played here: what a test reads is
-- the call the panel made, not the ledger's rules. (The store's own function,
-- as the writes above it are: the host action behind it is the engine's.)
tasks.decide = function(run: string, verdict: string, reason: string, _chat: string?): any
	note(`decide:{run}:{verdict}:{reason}`)
	local rows = {}
	for _, t in tasks.of("z1") do
		local row = table.clone(t)
		local r = t.run
		if r ~= nil and r.id == run then
			local moved = table.clone(r)
			-- (Now, taken here: `at` below is the fixture's own seeding time and
			-- is declared further down, so reading it in this function would be
			-- a global — `nil` — and a row written after a decision would crash
			-- the detail on its timestamp.)
			moved.decision = {
				id = `{r.id}-person`,
				verdict = verdict,
				reason = reason,
				judge = "person",
				person = true,
				at = os.time(),
			}
			-- (The template's own transitions: `advance` off the proposal's stage
			-- finishes the run, `loopBack` sends it back to the fix stage, and an
			-- `escalate` leaves it where it is — the person's word stays on the
			-- run as theirs, and the moves are that stage's, so the section is
			-- read again rather than kept as the one before the click. A
			-- finished run closes its task, as the host's own call does.)
			if verdict == "advance" then
				moved.stage = r.terminal
				moved.nextStages = {}
				moved.decisions = { advance = false, loopBack = false, escalate = false }
				moved.attention = nil
				row.status = "done"
				row.open = false
				row.closed = os.time()
			elseif verdict == "loopBack" then
				moved.stage = "fix"
				moved.nextStages = { "review" }
				moved.decisions = { advance = false, loopBack = false, escalate = false }
				moved.attention = nil
			end
			row.run = moved
			row.stage = moved.stage
		end
		table.insert(rows, row)
	end
	tasks.seed("z1", rows)
	local said = { stage = "", finished = verdict == "advance" }
	for _, t in rows do
		if t.run ~= nil and t.run.id == run then
			said.stage = t.run.stage
		end
	end
	return answer(said)
end

-- A bot's conversation (`z1`, Ada's) and an ordinary chat (`s2`), so the
-- same panel beside each shows what each should.
local at = os.time()
sessions.now:set(({
	state = "ready",
	here = "mac",
	bots = {
		{ id = "Ada", name = "Ada", handle = "ada", device = "mac", here = true, conversation = "z1", backend = { harness = "claude-code", model = "opus-4.5", reasoning = "high" }, projects = { { spaceId = "p1", role = "where it keeps its notes", linkedAt = "2026-01-02T03:04:05Z" } } },
	},
	devices = { { id = "mac", name = "MacBook Pro", platform = "macos", here = true, online = true } },
	projects = {
		{ id = "p1", name = "pond", device = "mac", path = "/Users/ada/pond", git = true },
		{ id = "p2", name = "site", device = "mac", path = "/Users/ada/site", git = true },
		{ id = "p3", name = "notes", device = "mac", path = "/Users/ada/notes", git = false },
	},
	chats = {
		{ id = "z1", title = "Ada's conversation", device = "mac", updated = at, created = at - 600, status = "working", bot = "Ada" },
		{ id = "s2", title = "An ordinary chat", device = "mac", updated = at, created = at - 600 },
	},
	children = {},
	archived = {},
	places = { pinned = {}, sections = {} },
	places_ready = true,
}) :: any)

-- This device's models, as the pane's own picker reads them (`chat.catalog`).
-- (The registry is no longer the pane's: a thread runs its subbot's model
-- configuration, issue #243.)
chat_store.catalog:set(({
	state = "ready",
	harnesses = { { id = "claude-code", label = "Claude Code" } },
	models = {
		{ value = "claude-code/opus-4.5", label = "Opus 4.5", harness = "claude-code", efforts = { { value = "low", label = "Low" }, { value = "high", label = "High" } } },
		{ value = "claude-code/sonnet-5", label = "Sonnet 5", harness = "claude-code", efforts = { { value = "low", label = "Low" }, { value = "high", label = "High" } } },
		-- (A model configured in place (Devin Fusion's shape): its lead and
		-- sidekick are a chat's own options, which a binding has nowhere to
		-- keep — the pane must not offer them.)
		{
			value = "claude-code/fusion",
			label = "Fusion",
			harness = "claude-code",
			efforts = { { value = "low", label = "Low" }, { value = "high", label = "High" } },
			options = {
				{ id = "lead", label = "Lead", default = "fable", choices = { { id = "fable", label = "Fable 5.1" }, { id = "sol", label = "GPT-6 Sol" } } },
				{ id = "sidekick", label = "Sidekick", default = "swe-medium", choices = { { id = "swe-medium", label = "SWE-2 Medium" }, { id = "swe-high", label = "SWE-2 High" } } },
			},
		},
	},
}) :: any)
-- The account's subbots (issue #241): a shared `implementer` Ada's row binds,
-- and one of Ada's own it may bind instead — never a `worker`, which the
-- account's list leaves out and the bot's own listing answers (#371).
subbots.seed(({
	{
		id = "s10",
		name = "shared implementer",
		description = "Builds the change and runs the tests.",
		scope = "shared",
		device = "mac",
		model = { inherit = true },
		memory = "own",
		readOnly = false,
		done = false,
		worker = false,
	},
	{
		id = "s11",
		name = "Ada's reviewer",
		description = "Reviews a diff, never the author.",
		scope = "own",
		owner = "Ada",
		device = "mac",
		model = { inherit = false, harness = "claude-code", model = "sonnet-5" },
		memory = "inherit",
		readOnly = true,
		done = false,
		worker = false,
	},
}) :: any)

-- Ada's workflow roles (issues #387, #641 and #689), as `ListRoleBindings
-- {bot: "Ada"}` answers after role bindings belong to each bot and saved
-- model overrides were cleared: the bot's own binding and what each role
-- resolves to in one line. `implementer` names no subbot (the bot itself acts,
-- falling to the threads model, Fusion); `reviewer` is Ada's own subbot (s11)
-- and runs s11's own model, Sonnet 5.
local ROLES: any = {
	{
		role = "implementer",
		subbotId = nil,
		model = nil,
		templates = { "development" },
		botId = "Ada",
		overrideSubbotId = nil,
		overrideModel = nil,
		resolved = {
			layer = "thread model",
			subbotId = nil,
			harness = "claude-code",
			model = "fusion",
			explanation = "implementer: thread model → claude-code/fusion",
		},
	},
	{
		role = "reviewer",
		subbotId = nil,
		model = nil,
		templates = { "development" },
		botId = "Ada",
		overrideSubbotId = "s11",
		overrideModel = nil,
		resolved = {
			layer = "its subbot",
			subbotId = "s11",
			harness = "claude-code",
			model = "sonnet-5",
			explanation = "reviewer: its subbot → claude-code/sonnet-5",
		},
	},
}
subbots.bot_roles_request = function(bot: string): any
	if bot == "Ada" then
		return answer({ roles = ROLES })
	end
	return answer({ roles = {} })
end
-- A role's write (`SetRoleBinding` with a bot): noted as what it said —
-- `role:<bot>:<role>:<field>=<value>` — and landed on the rows the pane reads,
-- so an override cleared shows the account's answer again rather than the
-- value the card last showed.
local function write_role(arg: any)
	if type(arg) ~= "table" then
		return
	end
	local said = {}
	for _, field in { "role", "bot", "subbot", "harness", "model", "clearSubbot", "clearModel" } do
		if arg[field] ~= nil then
			table.insert(said, `{field}={arg[field]}`)
		end
	end
	note(`role:{table.concat(said, ":")}`)
	local function refresh(row: any)
		if row.overrideModel ~= nil then
			row.resolved = {
				layer = "bot override",
				subbotId = row.overrideSubbotId,
				harness = row.overrideModel.harness,
				model = row.overrideModel.model,
				reasoning = row.overrideModel.reasoning,
				explanation = `{row.role}: bot override → {row.overrideModel.harness}/{row.overrideModel.model}`,
			}
		elseif row.overrideSubbotId == "s11" then
			row.resolved = {
				layer = "its subbot",
				subbotId = "s11",
				harness = "claude-code",
				model = "sonnet-5",
				explanation = `{row.role}: its subbot → claude-code/sonnet-5`,
			}
		else
			row.resolved = {
				layer = "thread model",
				subbotId = row.overrideSubbotId,
				harness = "claude-code",
				model = "fusion",
				explanation = `{row.role}: thread model → claude-code/fusion`,
			}
		end
	end
	for _, row in ROLES do
		if row.role == arg.role then
			if arg.clearSubbot == "true" then
				row.overrideSubbotId = nil
			elseif arg.subbot ~= nil then
				row.overrideSubbotId = arg.subbot
			end
			if arg.clearModel == "true" then
				row.overrideModel = nil
			elseif arg.harness ~= nil then
				row.overrideModel = { harness = arg.harness, model = arg.model, reasoning = arg.reasoning }
			end
			refresh(row)
		end
	end
end
ui.actions {
	["roles.set"] = write_role,
}
-- A project renamed (or moved) in the app's own list — Settings → Devices →
-- Projects edits the same row the pane reads (issue #305): a link row names the
-- project as the list holds it now, not as it read when the row was built.
ui.command {
	id = "test.bot_pane_rename_project",
	title = "Rename a project",
	run = function()
		local rows = {}
		for _, p in sessions.now:get().projects do
			local row = table.clone(p)
			if row.id == "p1" then
				row.name = "garden"
				row.path = "/Users/ada/garden"
			end
			table.insert(rows, row)
		end
		sessions.now:set_key({ "projects" }, rows)
	end,
}

-- Ada with no workflow roles (issue #987): the engine answers an empty list
-- for a bot whose own workflows declare none, and the Model card must show no
-- role rows (only the empty state).
ui.command {
	id = "test.bot_pane_no_roles",
	title = "Ada without workflow roles",
	run = function()
		for i = #ROLES, 1, -1 do
			ROLES[i] = nil
		end
		subbots.bot_role_list:set_key({ "Ada" }, {})
	end,
}

-- Ada with a dedicated decision model (ADR 0091): the shared detail card's
-- Decision Model group reads it as set, and clearing it shows the reviewer
-- fallback again.
ui.command {
	id = "test.bot_pane_no_development",
	title = "Ada with the development workflow off",
	run = function()
		local rows = {}
		for _, b in sessions.now:get().bots do
			local row = table.clone(b)
			if b.id == "Ada" then
				row.developmentWorkflow = false
			end
			table.insert(rows, row)
		end
		sessions.now:set_key({ "bots" }, rows)
	end,
}
ui.command {
	id = "test.bot_pane_decision_model",
	title = "Ada with a dedicated decision model",
	run = function()
		local rows = {}
		for _, b in sessions.now:get().bots do
			local row = table.clone(b)
			if b.id == "Ada" then
				row.decisionModel = { harness = "claude-code", model = "opus-4.5", reasoning = "high" }
			end
			table.insert(rows, row)
		end
		sessions.now:set_key({ "bots" }, rows)
	end,
}

-- Ada with thread limits of her own (issue #438): `maxPerTask` 20 overridden
-- over this device's default, `openPerBot` left to the device. The row is the
-- engine's flat `threadLimits` (`{openPerBot?, maxPerTask?}`), so the pane has
-- to read it as it is
-- and keep the fields it read when it writes one of the others.
ui.command {
	id = "test.bot_pane_overridden_limits",
	title = "Ada with thread limits of her own",
	run = function()
		local rows = {}
		for _, b in sessions.now:get().bots do
			local row = table.clone(b)
			if b.id == "Ada" then
				row.threadLimits = { maxPerTask = 20 }
			end
			table.insert(rows, row)
		end
		sessions.now:set_key({ "bots" }, rows)
	end,
}

-- Ada bound to a model that declares options of its own (issue #97): the
-- pane's Model section holds a model and its reasoning, so the model's own
-- options are not offered there.
-- The MCP server list and Ada's per-bot attachments/tool profile (issue
-- #659): two managed servers, one attached plus an unlisted plugin server id
-- that a toggle must carry through, and the `themes` category enabled on the
-- default profile.
ui.command {
	id = "test.bot_pane_mcp_tools",
	title = "Ada with MCP servers and a zeron tool profile",
	run = function()
		mcp.now:set(({
			loaded = true,
			storage = "local",
			vaultAvailable = false,
			presets = {},
			servers = {
				{ id = "linear", name = "Linear", preset = "linear", transport = "http", url = "https://mcp.linear.app/mcp", args = {}, envKeys = {}, authKind = "oauth", headerKeys = {}, enabled = true, storage = "local", status = "connected", scopes = {}, agentName = "linear", updatedAt = 1 },
				{ id = "notion", name = "Notion", preset = "notion", transport = "http", url = "https://mcp.notion.com/mcp", args = {}, envKeys = {}, authKind = "oauth", headerKeys = {}, enabled = false, storage = "local", status = "disabled", scopes = {}, agentName = "notion", updatedAt = 1 },
			},
		}) :: any)
		local rows = {}
		for _, b in sessions.now:get().bots do
			local row = table.clone(b)
			if b.id == "Ada" then
				row.mcpServers = { "linear", "plugin-git" }
				row.toolProfile = { profile = "default", categories = { "themes" } }
			end
			table.insert(rows, row)
		end
		sessions.now:set_key({ "bots" }, rows)
	end,
}

ui.command {
	id = "test.bot_pane_fusion",
	title = "Ada on a model with options",
	run = function()
		sessions.now:set_key({ "bots" }, {
			{ id = "Ada", name = "Ada", handle = "ada", device = "mac", here = true, conversation = "z1", backend = { harness = "claude-code", model = "fusion", reasoning = "high" } },
		})
	end,
}

-- Ada's two open threads (the strip's own rows, as the engine lists them).
--
-- Created in an order that is not their titles' (bt2 before bt1), so a list
-- that keeps creation order and one that reverses it read differently.
threads.seed("z1", {
	{
		id = "bt1",
		bot = "Ada",
		subbot = "s11",
		chat = "k9",
		parent = "z1",
		turn = "t1",
		title = "Audit the parser's fuzz targets",
		brief = "Add a fuzz target for the parser.",
		device = "mac",
		status = "running",
		created = at - 300,
		updated = at - 30,
		settled = 0,
	},
	{
		id = "bt2",
		bot = "Ada",
		chat = "k10",
		parent = "z1",
		turn = "t1",
		title = "Check the release notes",
		brief = "Read the draft release notes.",
		device = "mac",
		status = "awaitingInput",
		created = at - 900,
		updated = at - 60,
		settled = 0,
	},
	{
		id = "bt3",
		bot = "Ada",
		chat = "k11",
		parent = "z1",
		turn = "t0",
		title = "Measure the transcript's layout",
		brief = "Time a long reply's layout.",
		device = "mac",
		status = "completed",
		created = at - 7200,
		updated = at - 7000,
		settled = at - 7000,
	},
	-- tk1's reviewer (issue #340): a thread of the thread doing the task —
	-- its parent is the implementer's chat — which the conversation's own
	-- list still carries one level down.
	{
		id = "btr1",
		bot = "Ada",
		subbot = "s11",
		chat = "k9r",
		parent = "k9",
		turn = "t9",
		title = "Review · review · Fix the invoice import",
		brief = "Read the deliverables in full and judge whether the stage is complete.",
		device = "mac",
		status = "running",
		created = at - 300,
		updated = at - 20,
		settled = 0,
	},
})

-- Ada's collaboration threads (issue #159, shown by issue #253): one still
-- open with three bots in it, one the engine has closed — its chat archived
-- with it, so the thread ledger never lists it and the row can only come
-- from `ListCollaborations`. A test asks for them: their rows stand in the
-- Running card, which another part's test may want empty.
ui.command {
	id = "test.bot_pane_collaborations",
	title = "Ada's collaboration threads",
	run = function()
		threads.seed_collaborations("z1", {
			{
				id = "collaboration-1",
				chat = "k12",
				host = "Ada",
				hostChat = "z1",
				title = "Settle the parser's error codes",
				brief = "Agree on the codes a failed parse reports.",
				open = true,
				paused = false,
				turns = 2,
				budget = 12,
				members = {
					{ id = "Ada", name = "Ada", status = "joined" },
					{ id = "Bo", name = "Bo", status = "joined" },
					{ id = "Cy", name = "Cy", status = "invited" },
				},
				created = at - 1200,
				closed = 0,
			},
			{
				id = "collaboration-2",
				chat = "k13",
				host = "Ada",
				hostChat = "z1",
				title = "Audit the docs' examples",
				brief = "Run every example in the guide.",
				open = false,
				paused = false,
				turns = 4,
				budget = 12,
				members = {
					{ id = "Ada", name = "Ada", status = "joined" },
					{ id = "Bo", name = "Bo", status = "joined" },
				},
				created = at - 7300,
				closed = at - 7100,
			},
		})
	end,
}

-- A collaboration whose turn the person stopped (issue #269): the engine
-- wrote the ending down, so the row settles instead of reading as running
-- forever. A test asks for it on its own, so the Running card above stays as
-- the other parts' tests expect.
ui.command {
	id = "test.bot_pane_collaboration_stopped",
	title = "A stopped collaboration",
	run = function()
		threads.seed_collaborations("z1", {
			{
				id = "collaboration-3",
				chat = "k14",
				host = "Ada",
				hostChat = "z1",
				title = "Chart the pond's depths",
				brief = "Sound every pool the survey named.",
				open = true,
				paused = false,
				turns = 1,
				budget = 12,
				members = {
					{ id = "Ada", name = "Ada", status = "joined" },
					{ id = "Bo", name = "Bo", status = "joined" },
				},
				failure = { kind = "stopped", bot = "Bo", reason = "the person stopped the turn", at = at - 60 },
				created = at - 900,
				closed = 0,
			},
		})
	end,
}

-- Ada's tasks (issue #117, ADR 0022): one walking a workflow, with the two
-- open threads above doing it, and one already done — the card lists the
-- first and not the second, and the threads under the first are not loose
-- rows of the Running card.
tasks.seed("z1", {
	{
		id = "tk1",
		bot = "Ada",
		chat = "z1",
		title = "Fix the invoice import",
		status = "inProgress",
		open = true,
		workflow = "ship",
		stage = "review",
		-- (The GitHub issue linked to this task — issue #861; the GitHub plugin
		-- draws it beside the PRs of the task's threads in the task detail.)
		issue = { url = "https://github.com/zeronsh/zgx/issues/861", number = 861 },
		-- (A `confirm` run whose proposal its reviewer certified (issue #341,
		-- ADR 0058): the detail asks the person for their word, because the
		-- engine will not take the last step without it.)
		run = {
			id = "workflow-tk1",
			stage = "review",
			summary = "review (ship)",
			mergeMode = "confirm",
			terminal = "done",
			nextStages = { "merge-proposal" },
			decisions = { advance = false, loopBack = false, escalate = false },
			certification = nil,
			decision = nil,
			attention = nil,
			proposal = nil,
			-- (The frozen route the task detail's workflow graph draws: the
			-- stages it may walk, its transitions, and where it has been.)
			path = "feature",
			history = {
				{ to = "triage", at = at - 3600 },
				{ from = "triage", to = "implement", at = at - 3500 },
				{ from = "implement", to = "review", at = at - 600 },
			},
			template = {
				id = "ship",
				title = "Ship",
				entry = "triage",
				terminal = "done",
				stages = { "triage", "implement", "review", "fix", "merge-proposal", "merge", "done" },
				paths = {
					{ name = "feature", entry = "triage", stages = { "triage", "implement", "review", "fix", "merge-proposal", "merge", "done" } },
				},
				transitions = {
					{ from = "triage", on = "outcome", outcome = "feature", to = "implement", edge = "triage-implement" },
					{ from = "implement", on = "deliverables", to = "review", edge = "implement-review" },
					{ from = "review", on = "outcome", outcome = "standard", to = "merge-proposal", edge = "review-merge" },
					{ from = "review", on = "loopBack", to = "fix", edge = "review-fix" },
					{ from = "fix", on = "deliverables", to = "review", edge = "fix-review" },
					{ from = "merge-proposal", on = "advance", to = "merge", edge = "merge-proposal-merge" },
					{ from = "merge", on = "deliverables", to = "done", edge = "merge-done" },
				},
			},
		},
		criteria = { "Imports the sample file", "Keeps the totals the same" },
		threads = { { id = "k9", chat = "k9", added = at - 900 }, { id = "k10", chat = "k10", added = at - 600 }, { id = "btr1", chat = "k9r", added = at - 300 } },
		created = at - 3600,
		updated = at - 30,
		closed = 0,
	},
	{
		id = "tk2",
		bot = "Ada",
		chat = "z1",
		title = "Measure the transcript's layout",
		status = "done",
		open = false,
		criteria = {},
		threads = { { id = "k11", chat = "k11", added = at - 7000 } },
		created = at - 7200,
		updated = at - 7000,
		closed = at - 7000,
	},
	-- (Workflowless, and no criteria frozen: ADR 0022 asks none of it, so its
	-- detail has no Acceptance criteria section at all (issue #163).)
	{
		id = "tk3",
		bot = "Ada",
		chat = "z1",
		title = "Sweep the flaky tests",
		status = "waitingUser",
		open = true,
		criteria = {},
		threads = {},
		created = at - 1800,
		updated = at - 120,
		closed = 0,
	},
	-- (Workflowless, yet criteria carried anyway: shown rather than hidden —
	-- the section is only silent when there is nothing to say.)
	{
		id = "tk4",
		bot = "Ada",
		chat = "z1",
		title = "Rename the export flags",
		status = "open",
		open = true,
		criteria = { "The old flag still works", "The help text names the new one" },
		threads = {},
		created = at - 1200,
		updated = at - 900,
		closed = 0,
	},
	-- (Walking a workflow with none written: frozen criteria are required
	-- there, so the section says the gap out loud.)
	{
		id = "tk5",
		bot = "Ada",
		chat = "z1",
		title = "Publish the release notes",
		status = "inProgress",
		open = true,
		workflow = "ship",
		stage = "review",
		criteria = {},
		threads = {},
		created = at - 600,
		updated = at - 60,
		closed = 0,
	},
	-- (A `confirm` run one move from its end, with its reviewer's certification
	-- already recorded (issue #341, ADR 0058): the detail asks the person to
	-- decide, shows the proposal and what the reviewer certified, and records
	-- their word as `judge: "person"`.)
	{
		id = "tk7",
		bot = "Ada",
		chat = "z1",
		title = "Ship the invoice import",
		status = "inProgress",
		open = true,
		workflow = "ship",
		stage = "merge-proposal",
		run = {
			id = "workflow-tk7",
			stage = "merge-proposal",
			summary = "merge-proposal (ship)",
			mergeMode = "confirm",
			terminal = "done",
			nextStages = { "done", "fix" },
			decisions = { advance = true, loopBack = true, escalate = true },
			certification = {
				id = "verdict-tk7",
				verdict = "advance",
				reason = "The two criteria are met and the import is covered by a test.",
				judge = "reviewer",
				person = false,
				at = at - 240,
			},
			decision = nil,
			attention = {
				stage = "merge-proposal",
				reason = "the ship workflow is `confirm`: it moves into `done` on the person's word",
				at = at - 180,
			},
			proposal = { url = "https://github.com/crcrworks/crosspond/pull/341", step = "publish-pr", detail = "opened the pull request" },
		},
		criteria = { "Imports the sample file", "Keeps the totals the same" },
		-- (Its threads are its own; tk1's already hang under tk1 — sharing
		-- their chat ids would draw the same thread under two tasks.)
		threads = {},
		created = at - 4000,
		updated = at - 180,
		closed = 0,
	},
	-- (The reviewer could not decide: it escalated the proposal to the person,
	-- which is the same three buttons on the same stage — the question differs,
	-- not the answer's shape.)
	{
		id = "tk8",
		bot = "Ada",
		chat = "z1",
		title = "Merge the ledger rewrite",
		status = "waitingUser",
		open = true,
		workflow = "ship",
		stage = "merge-proposal",
		run = {
			id = "workflow-tk8",
			stage = "merge-proposal",
			summary = "merge-proposal (ship)",
			mergeMode = "confirm",
			terminal = "done",
			nextStages = { "done", "fix" },
			decisions = { advance = true, loopBack = true, escalate = true },
			certification = {
				id = "verdict-tk8",
				verdict = "escalate",
				reason = "The rename touches a public type and I cannot tell whether that is wanted.",
				judge = "reviewer",
				person = false,
				at = at - 300,
			},
			decision = nil,
			attention = nil,
			proposal = nil,
		},
		criteria = { "The ledger keeps its on-disk format" },
		threads = {},
		created = at - 8000,
		updated = at - 300,
		closed = 0,
	},
})

-- Ada's automations: none until a test asks for one (the card's state with
-- rows — the one a bot's pane mostly shows — is the section under the title's
-- hairline, and that hairline is the only one the card draws).
-- A task on the real `development` template (28 stages, 10 paths and all
-- their transitions), for the workflow graph test: a path-frozen run still
-- draws the whole connected template, in columns, with the current stage
-- marked.
ui.command {
	id = "test.bot_pane_development_task",
	title = "A task on the development workflow",
	run = function()
		local stages = { "triage", "implement", "review", "fix", "merge-proposal", "merge", "done", "reproduce", "root-cause", "baseline", "change", "measure", "observe", "interrogate", "cause", "decide", "characterize", "restructure", "attempt", "synthesize", "prototype", "prototype-review", "spec", "spec-review", "eval", "eval-review", "parity", "visual-review" }
		local transitions = {
			{ from = "triage", to = "implement", on = "outcome", outcome = "feature" },
			{ from = "triage", to = "reproduce", on = "outcome", outcome = "bug-fix" },
			{ from = "triage", to = "baseline", on = "outcome", outcome = "perf" },
			{ from = "triage", to = "observe", on = "outcome", outcome = "why" },
			{ from = "triage", to = "characterize", on = "outcome", outcome = "refactoring" },
			{ from = "triage", to = "attempt", on = "outcome", outcome = "swarm-race" },
			{ from = "triage", to = "prototype", on = "outcome", outcome = "prototype" },
			{ from = "triage", to = "spec", on = "outcome", outcome = "spec" },
			{ from = "triage", to = "eval", on = "outcome", outcome = "eval" },
			{ from = "triage", to = "implement", on = "outcome", outcome = "visual-parity" },
			{ from = "implement", to = "review", on = "deliverables" },
			{ from = "review", to = "merge", on = "outcome", outcome = "trivial" },
			{ from = "review", to = "merge-proposal", on = "outcome", outcome = "standard" },
			{ from = "review", to = "merge-proposal", on = "advance" },
			{ from = "review", to = "fix", on = "loopBack" },
			{ from = "fix", to = "review", on = "deliverables" },
			{ from = "merge-proposal", to = "merge", on = "advance" },
			{ from = "merge-proposal", to = "fix", on = "loopBack" },
			{ from = "merge", to = "done", on = "deliverables" },
			{ from = "reproduce", to = "root-cause", on = "deliverables" },
			{ from = "root-cause", to = "fix", on = "outcome", outcome = "defect" },
			{ from = "root-cause", to = "done", on = "outcome", outcome = "no-change" },
			{ from = "root-cause", to = "reproduce", on = "loopBack" },
			{ from = "baseline", to = "change", on = "deliverables" },
			{ from = "change", to = "measure", on = "deliverables" },
			{ from = "measure", to = "merge-proposal", on = "outcome", outcome = "improved" },
			{ from = "measure", to = "done", on = "outcome", outcome = "budget-met" },
			{ from = "measure", to = "change", on = "outcome", outcome = "needs-more-work" },
			{ from = "measure", to = "change", on = "loopBack" },
			{ from = "observe", to = "interrogate", on = "deliverables" },
			{ from = "interrogate", to = "cause", on = "deliverables" },
			{ from = "cause", to = "decide", on = "outcome", outcome = "confirmed" },
			{ from = "cause", to = "done", on = "outcome", outcome = "no-change" },
			{ from = "cause", to = "interrogate", on = "loopBack" },
			{ from = "decide", to = "done", on = "outcome", outcome = "conclusion" },
			{ from = "decide", to = "cause", on = "outcome", outcome = "needs-more-evidence" },
			{ from = "decide", to = "cause", on = "loopBack" },
			{ from = "characterize", to = "restructure", on = "deliverables" },
			{ from = "restructure", to = "review", on = "deliverables" },
			{ from = "attempt", to = "synthesize", on = "deliverables" },
			{ from = "synthesize", to = "review", on = "deliverables" },
			{ from = "prototype", to = "prototype-review", on = "deliverables" },
			{ from = "prototype-review", to = "done", on = "advance" },
			{ from = "prototype-review", to = "prototype", on = "loopBack" },
			{ from = "spec", to = "spec-review", on = "deliverables" },
			{ from = "spec-review", to = "implement", on = "advance" },
			{ from = "spec-review", to = "spec", on = "loopBack" },
			{ from = "eval", to = "eval-review", on = "deliverables" },
			{ from = "eval-review", to = "implement", on = "outcome", outcome = "implement" },
			{ from = "eval-review", to = "done", on = "outcome", outcome = "conclude" },
			{ from = "eval-review", to = "eval", on = "outcome", outcome = "needs-more-evidence" },
			{ from = "implement", to = "parity", on = "deliverables", path = "visual-parity" },
			{ from = "parity", to = "visual-review", on = "deliverables" },
			{ from = "visual-review", to = "review", on = "advance" },
			{ from = "visual-review", to = "fix", on = "loopBack" },
			{ from = "fix", to = "parity", on = "deliverables", path = "visual-parity" },
		}
		local rows = {}
		for _, t in tasks.of("z1") do
			table.insert(rows, table.clone(t))
		end
		table.insert(rows, {
			id = "tkdev",
			bot = "Ada",
			chat = "z1",
			title = "Fix the development workflow graph",
			status = "inProgress",
			open = true,
			workflow = "development",
			stage = "reproduce",
			criteria = { "Every stage is drawn" },
			threads = {},
			created = at + 10,
			updated = at + 10,
			closed = 0,
			run = {
				id = "workflow-dev",
				stage = "reproduce",
				summary = "reproduce (development)",
				finished = false,
				path = "bug-fix",
				mergeMode = "auto",
				terminal = "done",
				nextStages = { "root-cause" },
				decisions = { advance = false, loopBack = false, escalate = false },
				history = {
					{ to = "triage" },
					{ from = "triage", to = "implement" },
					{ from = "implement", to = "review" },
					{ from = "review", to = "fix" },
					{ from = "fix", to = "review" },
					{ from = "review", to = "merge-proposal" },
					{ from = "merge-proposal", to = "fix" },
					{ from = "root-cause", to = "reproduce" },
				},
				template = {
					id = "development",
					title = "Development",
					entry = "triage",
					terminal = "done",
					stages = stages,
					paths = { { name = "bug-fix", entry = "triage", stages = stages } },
					transitions = transitions,
				},
			},
		})
		tasks.seed("z1", rows)
	end,
}

ui.command {
	id = "test.bot_pane_automation",
	title = "An automation to list",
	run = function()
		automations.seed("Ada", {
			{
				id = "au1",
				bot = "Ada",
				name = "Read the nightly release notes",
				trigger = "Every day at 09:00",
				status = "active",
				paused = false,
				keepRunning = false,
				next = os.time() + 3600,
				lastAt = 0,
			},
		})
	end,
}

local which = ui.state("test_bot_pane_session", "z1")
-- (A `confirm` run whose person gave a word and whose engine could not take the
-- step it asks for: the move is refused *after* the verdict is recorded — the
-- fourth crossing of a capped `review-fix`, say — so the run stays at its
-- proposal with the person's own verdict unspent and the ledger's refusal on
-- it (issue #341 review).)
local function seed_refused(verdict: string, reason: string, refusal: string)
	local rows = {}
	for _, t in tasks.of("z1") do
		local row = table.clone(t)
		if row.id == "tk8" and row.run ~= nil then
			local run = table.clone(row.run)
			run.decision = {
				id = "verdict-tk8-person",
				verdict = verdict,
				reason = reason,
				judge = "person",
				person = true,
				at = os.time(),
			}
			run.attention = { stage = "merge-proposal", reason = refusal, at = os.time() }
			row.run = run
		end
		table.insert(rows, row)
	end
	tasks.seed("z1", rows)
	which:set("z1")
end

ui.command {
	id = "test.bot_pane_refused_loopBack",
	title = "The person asked for a round the engine refused",
	run = function()
		seed_refused(
			"loopBack",
			"The person asked for another round.",
			"`review-fix` may be crossed at most 3 times and this run has crossed it 3: the loop is exhausted"
		)
	end,
}
ui.command {
	id = "test.bot_pane_refused_advance",
	title = "The person said it is done and the engine refused",
	run = function()
		seed_refused(
			"advance",
			"The person confirmed the work is done.",
			"the forge refused the merge step: the pull request is not mergeable"
		)
	end,
}
-- (As the shell passes it: a state of the id, which the panel follows.)
local session = ui.computed(function(): string
	return which:get()
end)
ui.command {
	id = "test.bot_pane_z1",
	title = "The bot's conversation",
	run = function()
		which:set("z1")
	end,
}
ui.command {
	id = "test.bot_pane_s2",
	title = "An ordinary chat",
	run = function()
		which:set("s2")
	end,
}
-- The Settings bot's tool profile is kept full by the engine (issue #659): even
-- a row that says nothing shows the full profile read-only.
ui.command {
	id = "test.bot_pane_settings_bot",
	title = "The Settings bot's pane",
	run = function()
		local now = sessions.now:get()
		local bots = {}
		local found = false
		for _, b in now.bots do
			if b.id == "settings" then
				found = true
			end
			table.insert(bots, b)
		end
		if not found then
			table.insert(bots, { id = "settings", name = "Settings", handle = "settings", device = "mac", here = true, conversation = "zs" })
		end
		sessions.now:set_key({ "bots" }, bots)
		local chats = {}
		local has_chat = false
		for _, c in now.chats do
			if c.id == "zs" then
				has_chat = true
			end
			table.insert(chats, c)
		end
		if not has_chat then
			table.insert(chats, { id = "zs", title = "Settings", device = "mac", updated = os.time(), created = os.time(), bot = "settings" })
		end
		sessions.now:set_key({ "chats" }, chats)
		which:set("zs")
	end,
}
-- The panel's width, as the shell's seam gives it: 0 is shut all the way
-- (the panel keeps its tabs, and hides what is in it from Tab).
local pane_w = ui.state("test_bot_pane_width", nil :: number?)
ui.command {
	id = "test.bot_pane_shut",
	title = "Shut the panel",
	run = function()
		pane_w:set(0)
	end,
}
ui.command {
	id = "test.bot_pane_open_pane",
	title = "Open the panel",
	run = function()
		pane_w:set(nil)
	end,
}
-- A tab of the conversation's panel that needs no host (an archive of its
-- threads): the last one closed, the pane's own pinned tab is what it falls
-- back to (issue #439).
ui.command {
	id = "test.bot_pane_open_tab",
	title = "Open a tab in the conversation's panel",
	run = function()
		require("@app/screens/panel/state").open(`chat:{which:peek()}`, "bot_threads")
	end,
}
-- What closing a panel's last tab asked of the shell (`on_last_closed`), as
-- the shell would hear it: the chat whose tab it was, a comma each time. A
-- bot's pane must leave it empty — that is the line that keeps the pane open
-- (issue #439) — while an ordinary chat's still shuts.
local last_closed = ui.state("test_bot_pane_last_closed", "")
local function note_last_closed(chat: string)
	local said = last_closed:peek()
	last_closed:set(if said == "" then chat else `{said},{chat}`)
end

return ui.column {
	w_full = true,
	h_full = true,
	-- (As the shell's root: a key nothing took is the panel home's letter,
	-- heard while the panel shows that page — as the panel_home fixture's.)
	on_key = function(e): boolean
		return Panel.home_key(e)
	end,
	-- (Under the window's own buttons, which this fixture has no shell to
	-- stand them in: the pane starts where the title bar ends.)
	pt = ui.raw(38, "the title bar's strip, which this fixture has no shell for"),
	ui.presence(which, function(_id: string): Node
		return Panel.Panel {
			visible = function(): boolean
				return true
			end,
			session = session,
			project = { id = "p1", path = "/proj", name = "proj" },
			w = function(): number?
				return pane_w:get()
			end,
			-- (As the shell closes the panel: noted, so a test can see that a
			-- bot's last tab never asks for it.)
			on_last_closed = function()
				note_last_closed(which:peek())
			end,
			h_full = true,
		}
	end, { w_full = true, grow = 1, min_h = 0 }),
	-- (The new-project flow, as the shell stands it in the window: a bot's own
	-- settings open it for that bot — issue #305.)
	AddProject(),
	-- (The toasts a refused write says its reason in: the window's root holds
	-- one; the pane alone does not.)
	ds.toast.Host {},
}
