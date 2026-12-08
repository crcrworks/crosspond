-- A bot's own Dashboard script (issue #425, Phase 2), as src/dashboards_tests.rs
-- drives it: the page component with a fixture's data, and the default
-- Dashboard it falls back to, so a test can see which one stands.
--
-- `fixture_page_bot` names the bot. The page is preloaded by the test
-- (`src/dashboards_tests.rs`, in the same sandbox), so `dashboards.load` never
-- asks the engine: a page already reading or ready is not asked for again.
--
-- `#fixture-acted` says what a page's asks did, as the Dashboard's own acting
-- would — so a test reads the seam's effect, not the asks' raw shape.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local bot = ui.shared("fixture_page_bot", "umi"):get()
-- (The read is the engine's, and a test has no engine: the page and its data
-- are preloaded by the test (src/dashboards_tests.rs), so asking again would
-- only overwrite them with "could not be read".)
local dashboards = require("@account/dashboards")
local reads: { any } = {}
dashboards.follow = function(bot_id: string?, device: string?, data: any): ()
	table.insert(reads, { bot = bot_id, device = device, data = data })
end
-- (`dashboards.data` is the real host action: the fixture's data moves when the
-- bot's stores would, and a test reads what the page does with the newer
-- tables.)

-- (A control that adds a chat to the bot: what a store does from elsewhere —
-- the page must show it without being reloaded.)
local extra = ui.state("fixture_extra_chat", 0)

local DATA = {
	bot = { id = "umi", name = "Umi", handle = "umi", device = "mac", here = true, conversation = "bot-umi" },
	chats = {
		{ id = "bot-umi", title = "Main conversation", main = true, unread = 0, updated = 10 },
		{ id = "bot-umi-2", title = "Wiki articles", main = false, unread = 2, updated = 20 },
	},
	threads = { { id = "bot-umi-t1", title = "Ingest the wiki", status = "running", updated = 30 } },
	tasks = { { id = "k1", title = "Read the wiki", status = "open", open = true, criteria = { "Every page is read" } } },
	automations = { { id = "a1", name = "Nightly notes", trigger = "Every night", status = "active", paused = false } },
}

-- What a page's asks did, as the Dashboard's own acting would: `#fixture-acted`.
local acted = ui.state("fixture_acted", "" :: string)

return ui.column {
	id = "fixture-page",
	w_full = true,
	h_full = true,
	gap = "$space.3",
	px = "$space.3",
	py = "$space.3",
	require("@app/screens/bot/page") {
		bot = bot,
		data = function(): any
			local now = {
				bot = DATA.bot,
				chats = { table.unpack(DATA.chats) },
				threads = DATA.threads,
				tasks = DATA.tasks,
				automations = DATA.automations,
			}
			for i = 1, extra:get() do
				now.chats[#now.chats + 1] = { id = `extra-{i}`, title = `Extra chat {i}`, main = false, unread = 0, updated = 100 + i }
			end
			return now
		end,
		device = function(): string?
			return "mac"
		end,
		acting = function(what: string, id: string?)
			acted:set(`{acted:peek()}{what}:{id or ""},`)
		end,
		fallback = function(): Node
			return ui.column {
				id = "bot-dashboard-default",
				w_full = true,
				ui.text { "The default Dashboard" },
			}
		end,
	},
	ui.button { label = "Add a chat", on_click = function() extra:set(extra:get() + 1) end },
	ui.text {
		id = "fixture-reads",
		function(): string
			local out = {}
			for _, read in reads do
				table.insert(out, `{read.bot or ""}/data={read.data ~= nil}/device={read.device or ""}`)
			end
			return table.concat(out, " ")
		end,
	},
	ui.text {
		id = "fixture-state",
		function(): string
			local now = require("@account/dashboards").of(bot)
			if now == nil then
				return "nil"
			end
			return `{now.state} tree={now.tree ~= nil} err={now.error or ""}`
		end,
	},
	ui.column {
		id = "fixture-asks",
		w_full = true,
		gap = "$space.1",
		ui.text {
			function(): string
				return acted:get()
			end,
		},
	},
}
