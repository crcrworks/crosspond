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
local threads = require("@account/bot_threads")
local tasks = require("@account/tasks")
local automations = require("@account/automations")
local models = require("@account/models")
local subbots = require("@account/subbots")
local chat_store = require("@app/screens/chat/store")
local Panel = require("@app/screens/panel")

-- The open lane, noted (`open_lane:<child chat id>`): the panel opens a
-- lane tab for a thread's row, whose own watch the host would answer — here
-- a plain action of the fixture's (zgx's `ui.actions`), as a test's host
-- would, so the row's click is looked at and not the engine's absence.
local calls = ui.state("test_bot_pane_calls", "")
ui.actions {
	["chat.open_lane"] = function(arg: any)
		local id = if type(arg) == "table" and type(arg.id) == "string" then arg.id else ""
		local said = calls:peek()
		calls:set(if said == "" then `open_lane:{id}` else `{said},open_lane:{id}`)
	end,
	-- A role's subbot (issue #241): noted (`role:<role>:<subbot id>`), then the
	-- bot's row written as the engine would write it — `WatchBots`' part played
	-- here, so a row shows the binding the call made.
	["bots.set_role"] = function(arg: any)
		local role = if type(arg) == "table" and type(arg.role) == "string" then arg.role else ""
		local id = if type(arg) == "table" and type(arg.subbot) == "string" then arg.subbot else ""
		local said = calls:peek()
		calls:set(if said == "" then `role:{role}:{id}` else `{said},role:{role}:{id}`)
		local rows = {}
		for _, b in sessions.now:get().bots do
			local bot = table.clone(b)
			if b.id == "Ada" then
				local kept = {}
				for _, binding in b.roles or {} do
					if string.lower(binding.role) ~= string.lower(role) then
						table.insert(kept, binding)
					end
				end
				if id ~= "" then
					table.insert(kept, { role = role, subbotId = id })
				end
				bot.roles = kept
			end
			table.insert(rows, bot)
		end
		sessions.now:set_key({ "bots" }, rows)
	end,
}

-- A bot's conversation (`z1`, Ada's) and an ordinary chat (`s2`), so the
-- same panel beside each shows what each should.
local at = os.time()
sessions.now:set(({
	state = "ready",
	here = "mac",
	bots = {
		{ id = "Ada", name = "Ada", handle = "ada", device = "mac", here = true, conversation = "z1", backend = { harness = "claude-code", model = "opus-4.5", reasoning = "high" }, roles = { { role = "implementer", subbotId = "s10" } } },
	},
	devices = { { id = "mac", name = "MacBook Pro", platform = "macos", here = true, online = true } },
	projects = {},
	chats = {
		{ id = "z1", title = "Ada's conversation", device = "mac", updated = at, created = at - 600, status = "working", bot = "Ada" },
		{ id = "s2", title = "An ordinary chat", device = "mac", updated = at, created = at - 600 },
	},
	children = {},
	archived = {},
	places = { pinned = {}, sections = {} },
	places_ready = true,
}) :: any)

-- This device's models, as the pane's own picker reads them (`chat.catalog`),
-- and the purpose labels Ada's threads may be started on (the registry).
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
models.seed({
	{ id = "m1", label = "implementation", harness = "claude-code", model = "opus-4.5", reasoning = "high" },
	{ id = "md", label = "default", harness = "claude-code", model = "sonnet-5" },
})

-- The account's subbots (issue #241): a shared `implementer` Ada's row binds,
-- one of Ada's own it may bind instead, and Ada's `worker` — the fallback
-- every role runs while nothing is bound, never a choice beside itself.
subbots.seed(({
	{
		id = "s10",
		name = "shared implementer",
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
		scope = "own",
		owner = "Ada",
		device = "mac",
		model = { inherit = false, harness = "claude-code", model = "sonnet-5" },
		memory = "inherit",
		readOnly = true,
		done = false,
		worker = false,
	},
	{
		id = "Ada:worker",
		name = "worker",
		scope = "own",
		owner = "Ada",
		device = "mac",
		model = { inherit = true },
		memory = "inherit",
		readOnly = false,
		done = false,
		worker = true,
	},
}) :: any)

-- Every role cleared: the rows show the bot's worker, which is what an
-- unassigned role runs.
ui.command {
	id = "test.bot_pane_roles_clear",
	title = "No role bound",
	run = function()
		local rows = {}
		for _, b in sessions.now:get().bots do
			local bot = table.clone(b)
			bot.roles = {}
			table.insert(rows, bot)
		end
		sessions.now:set_key({ "bots" }, rows)
	end,
}

-- The default its threads fall back to (issue #78), first the shared one the
-- bot inherits, then — after this command — Ada's own, which wins over it. The
-- pane has to say which scope answered.
ui.command {
	id = "test.bot_pane_default_own",
	title = "Ada's own default",
	run = function()
		models.seed({
			{ id = "m1", label = "implementation", harness = "claude-code", model = "opus-4.5", reasoning = "high" },
			{ id = "md", label = "default", harness = "claude-code", model = "sonnet-5" },
			{ id = "ma", label = "default", bot = "Ada", harness = "claude-code", model = "opus-4.5", reasoning = "high" },
		})
	end,
}

-- A shared `review` and Ada's own of the same label (issue #106): the pane
-- has to say whose each is, and that the bot's own is what its threads run.
ui.command {
	id = "test.bot_pane_preset_clash",
	title = "A shared preset Ada overrides",
	run = function()
		models.seed({
			{ id = "m1", label = "implementation", harness = "claude-code", model = "opus-4.5", reasoning = "high" },
			{ id = "md", label = "default", harness = "claude-code", model = "sonnet-5" },
			{ id = "mr", label = "review", harness = "claude-code", model = "sonnet-5" },
			{ id = "ma", label = "review", bot = "Ada", harness = "claude-code", model = "opus-4.5", reasoning = "high" },
		})
	end,
}

-- Ada bound to a model that declares options of its own (issue #97): the
-- pane's Model section holds a model and its reasoning, so the model's own
-- options are not offered there.
ui.command {
	id = "test.bot_pane_fusion",
	title = "Ada on a model with options",
	run = function()
		sessions.now:set_key({ "bots" }, {
			{ id = "Ada", name = "Ada", handle = "ada", device = "mac", here = true, conversation = "z1", backend = { harness = "claude-code", model = "fusion", reasoning = "high" } },
		})
	end,
}

-- No default anywhere (issue #158): the pane's Default row says the bot's own
-- model answers, as the value it is.
ui.command {
	id = "test.bot_pane_no_default",
	title = "No default anywhere",
	run = function()
		models.seed({})
	end,
}

-- The shared default and no purpose labels (issue #158): the empty row stays a
-- value, not a sentence about what a thread without a purpose runs.
ui.command {
	id = "test.bot_pane_no_presets",
	title = "No purpose labels",
	run = function()
		models.seed({
			{ id = "md", label = "default", harness = "claude-code", model = "sonnet-5" },
		})
	end,
}

-- The issue's own long example as the shared default (issue #158): the Default
-- row has to read `opencode-go/deepseek-v4.1-flash · high` whole, not the chip's
-- cut-off head.
ui.command {
	id = "test.bot_pane_long_default",
	title = "A long shared default",
	run = function()
		models.seed({
			{ id = "md", label = "default", harness = "opencode-go", model = "deepseek-v4.1-flash", reasoning = "high" },
		})
	end,
}

-- A shared default that pins an agent and no model (issue #158): a real
-- choice — that agent's own default — and the Default row has to say it as a
-- value, not render nothing and look like "nothing to answer".
ui.command {
	id = "test.bot_pane_harness_default",
	title = "A shared default with no model",
	run = function()
		models.seed({
			{ id = "md", label = "default", harness = "claude-code" },
		})
	end,
}

-- No default anywhere and no model on the bot either (issue #158): the Default
-- row's control still says a word of its own (`Not set`) instead of an empty
-- chip, and no value line claims something answers.
ui.command {
	id = "test.bot_pane_no_model",
	title = "Nothing to answer",
	run = function()
		models.seed({})
		sessions.now:set_key({ "bots" }, {
			{ id = "Ada", name = "Ada", handle = "ada", device = "mac", here = true, conversation = "z1" },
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
		stage = "implement",
		criteria = { "Imports the sample file", "Keeps the totals the same" },
		threads = { { id = "k9", chat = "k9", added = at - 900 }, { id = "k10", chat = "k10", added = at - 600 } },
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
})

-- Ada's automations: none until a test asks for one (the card's state with
-- rows — the one a bot's pane mostly shows — is the section under the title's
-- hairline, and that hairline is the only one the card draws).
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

return ui.column {
	w_full = true,
	h_full = true,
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
			h_full = true,
		}
	end, { w_full = true, grow = 1, min_h = 0 }),
}
