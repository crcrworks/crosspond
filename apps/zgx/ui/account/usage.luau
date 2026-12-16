--!strict
-- Token usage and USD API-equivalent cost for one bot (or the host when no bot
-- is named), read from the engine's local usage store (`GetUsageReport`,
-- crates/engine/src/rpc/usage.rs, issue #680).
--
--   usage.follow(bot, stamp, days?)  read the report once per stamp/range and
--                                    keep the previous report while loading
--   usage.of(bot)                    the last report, or nil
--   usage.loading(bot)               whether a newer read is on its way
--   usage.seed(bot, report)          a fixture's report (no engine behind it)
--
-- A report has `totals`, `days`, `models`, `bots`, `dayProviders` and the
-- range (`fromMs`, `toMs`, `timezone`, `botId`). `totals.costUsd` is `nil`
-- when nothing could be priced: that means "No cost estimate", never $0.

local M = {}

export type Totals = {
	records: number,
	sessions: number,
	turns: number,
	turnsWithoutUsage: number,
	incompleteRecords: number,
	unpricedRecords: number,
	pricedRecords: number,
	uncachedInputTokens: number,
	cachedInputTokens: number,
	cacheCreationTokens: number,
	outputTokens: number,
	activeTokens: number,
	totalTokens: number,
	costUsd: number?,
}

export type ModelRow = { provider: string, model: string?, totals: Totals }
export type DayRow = { day: string, totals: Totals }
export type Report = {
	fromMs: number,
	toMs: number,
	timezone: string,
	botId: string?,
	totals: Totals,
	days: { DayRow },
	models: { ModelRow },
	bots: { any },
	dayProviders: { any },
}

local reports = ui.state("usage_reports", {} :: { [string]: Report })
local loading = ui.state("usage_loading", {} :: { [string]: boolean })
local asked: { [string]: string } = {}

local function key_of(bot: string?): string
	return if bot ~= nil and bot ~= "" then bot else "__host__"
end

local function offset_minutes(): number
	local now = os.time()
	local local_t = os.date("*t", now) :: any
	local utc_t = os.date("!*t", now) :: any
	return math.floor((os.time(local_t) - os.time(utc_t)) / 60)
end

function M.of(bot: string?): Report?
	return reports:get()[key_of(bot)]
end

function M.loading(bot: string?): boolean
	return loading:get()[key_of(bot)] == true
end

function M.seed(bot: string?, report: Report)
	reports:set_key(key_of(bot), report)
end

function M.follow(bot: string?, stamp: string, days: number?)
	local key = key_of(bot)
	local range = days or 30
	local query_key = `{stamp}:{range}`
	if asked[key] == query_key then
		return
	end
	asked[key] = query_key
	loading:set_key(key, true)
	local ok, promise = pcall(ui.call, "usage.report", {
		bot = bot or "",
		days = range,
		utcOffsetMinutes = offset_minutes(),
	})
	if not ok then
		loading:set_key(key, false)
		return
	end
	promise:after(function(answer: any)
		if type(answer) == "table" then
			reports:set_key(key, answer)
		end
		loading:set_key(key, false)
	end, function()
		loading:set_key(key, false)
		if asked[key] == query_key then
			asked[key] = ""
		end
	end)
end

return M
