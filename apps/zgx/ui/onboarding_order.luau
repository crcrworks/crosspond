-- Setup's order, run inside a mounted app (the test VM has `ui` only
-- there): the scenarios of tests/onboarding_order.test.luau, and what
-- failed, one line each, in #result ("ok" when nothing did). Here, beside
-- app.luau, as a mounted script loads modules from its own directory down.

local state = require("@screens/onboarding/state")
local actions = require("@screens/onboarding/actions")
local failures: { string } = {}
local current = ""

local function same(a: any, b: any): boolean
	if type(a) ~= "table" or type(b) ~= "table" then
		return a == b
	end
	if #a ~= #b then
		return false
	end
	for i = 1, #a do
		if a[i] ~= b[i] then
			return false
		end
	end
	return true
end

local function show(v: any): string
	if type(v) == "table" then
		return "{" .. table.concat(v, ", ") .. "}"
	end
	return tostring(v)
end

local function expect(actual: any)
	local function check(wanted: any)
		if not same(actual, wanted) then
			table.insert(failures, `{current}: got {show(actual)}, wanted {show(wanted)}`)
		end
	end
	return { to_be = check, to_equal = check }
end

local function test(name: string, body: () -> ())
	current = name
	local ok, err = pcall(body)
	if not ok then
		table.insert(failures, `{name}: {err}`)
	end
end

type Run = {
	passed: { string }?,
}

-- A run, as setup leaves it: the pages this Mac finished before it.
local function run(r: Run): string
	local done: { [string]: boolean } = {}
	for _, id in r.passed or {} do
		done[id] = true
	end
	state.device_done:set(done)
	state.step:set("appearance")
	actions.start_run()
	return state.step:peek()
end

-- Every step Continue visits from `from` up to done.
local function forward(from: string): { string }
	state.step:set(from :: any)
	local seen = { from }
	for _ = 1, 12 do
		if state.step:peek() == "done" then
			break
		end
		actions.next()
		table.insert(seen, state.step:peek())
	end
	return seen
end

-- Every step Back visits from `from` until it stops.
local function backward(from: string): { string }
	state.step:set(from :: any)
	local seen = { from }
	for _ = 1, 12 do
		local before = state.step:peek()
		actions.back()
		if state.step:peek() == before then
			break
		end
		table.insert(seen, state.step:peek())
	end
	return seen
end

test("setup opens on the look and goes through every step", function()
	expect(run {}).to_be("appearance")
	expect(forward("appearance")).to_equal({ "appearance", "github", "providers", "preset", "done" })
	expect(backward("done")).to_equal({ "done", "preset", "providers", "github", "appearance" })
end)

test("a page finished before opens on the next one, and Continue still goes every step", function()
	expect(run { passed = { "appearance" } }).to_be("github")
	expect(forward("appearance")).to_equal({ "appearance", "github", "providers", "preset", "done" })
	expect(backward("github")).to_equal({ "github", "appearance" })
end)

test("a page left forwards is finished on this Mac", function()
	state.device_done:set({})
	state.step:set("appearance")
	actions.next()
	expect(state.device_done:peek().appearance).to_be(true)
	state.step:set("github")
	actions.next()
	expect(state.device_done:peek().github).to_be(true)
	state.step:set("providers")
	actions.next()
	expect(state.device_done:peek().providers).to_be(true)
	state.step:set("preset")
	actions.next()
	expect(state.device_done:peek().preset).to_be(true)
end)

test("every page finished opens on done, and Back still works", function()
	expect(run { passed = { "appearance", "github", "providers", "preset" } }).to_be("done")
	expect(backward("done")).to_equal({ "done", "preset", "providers", "github", "appearance" })
end)

test("the dots count every step and never move", function()
	run {}
	local _, all = state.position("appearance")
	expect(all).to_be(4)
	local n = state.position("providers")
	expect(n).to_be(2)
	local preset = state.position("preset")
	expect(preset).to_be(3)
	local last = state.position("done")
	expect(last).to_be(4)
end)

test("someone who already had Crosspond is welcomed with only the look", function()
	state.welcome = true
	expect(run {}).to_be("appearance")
	expect(forward("appearance")).to_equal({ "appearance", "done" })
	local _, count = state.position("appearance")
	expect(count).to_be(1)
	state.welcome = false
end)

return ui.text {
	id = "result",
	if #failures == 0 then "ok" else table.concat(failures, "\n"),
}
