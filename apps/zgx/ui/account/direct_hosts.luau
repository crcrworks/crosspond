-- The hosts this device works with (issue #436 §2, §3): the ones on the
-- tailnet that answered as Crosspond hosts, the ones paired by a pasted
-- `crosspond-sync://…` string, and which of them this device is using now.
--
--   direct.host_rows()   the paired hosts, the one in use first
--   direct.load()        ask the engine for the list (once a visit, and
--                        after every change)
--   direct.discover()    sweep the tailnet for hosts not paired yet
--   direct.validate(text)  what a pasted string claims: a promise of
--                        {name?, host, port, reachable, problem?}
--   direct.add(text, name?, platform?)  pair with it: a promise of its row
--   direct.enroll_peer(id)  ask the host to approve this engine as a peer
--   direct.activate(id)  use it from now on
--   direct.use_local()   work on this machine, keeping every paired host
--                        (issue #826)
--   direct.remove(id)    forget it here
--
-- A pairing string is a credential: it is sent to the engine and never kept
-- here, and no row the engine lists carries one. Switching hosts is the
-- engine's (`ActivateDirectHost`, `DeactivateDirectHost`): it dials the one
-- marked active when it starts, so this module asks for a restart after a
-- switch and the app's supervisor brings the engine back on the other host
-- or on this machine.

local host = require("@app/screens/settings/host")

local M = {}

export type PairedHost = {
	id: string,
	name: string,
	address: string,
	platform: string?,
	active: boolean?,
	seenAt: number?,
	-- The peer's own engine device id, when it answered `/direct/self`
	-- (ADR 0084 §1). A host without one is an edge or a viewer string.
	deviceId: string?,
	-- The host machine's engine device id, even when this row is only a
	-- viewer pairing whose own `deviceId` is `host` (ADR 0084 §1).
	hostDeviceId: string?,
	-- Whether it is an engine peer (a direct link a spawn may use), and
	-- whether this device's listener also lets it in (S7).
	peer: boolean?,
	runsEngine: boolean?,
	pairedBack: boolean?,
}

-- The tailnet's hosts: `provider` says whether there was a tailnet to sweep
-- ("tailscale") or none at all ("none").
export type Discovered = {
	name: string,
	host: string,
	port: number,
	platform: string?,
	url: string,
}

-- The paired hosts, and the one in use (its id), as the engine answered.
M.hosts = ui.state("direct_hosts", {} :: { PairedHost })
M.active = ui.state("direct_hosts_active", nil :: string?)
-- Whether this machine itself is in use rather than a paired host (issue
-- #826): no remote host is dialed, while the paired hosts stay listed.
M.local_mode = ui.state("direct_hosts_local", false)
-- Whether this engine dials the host it marks active: a host (its own
-- listener) and a signed-in engine dial elsewhere, so a switch waits for the
-- engine to become a viewer (issue #436 §3).
M.applies = ui.state("direct_hosts_applies", true)

-- "loading" | "ready" | "failed" | "outdated" | "offline"
M.status = ui.state("direct_hosts_status", "loading")
M.error = ui.state("direct_hosts_error", nil :: string?)

-- The sweep: none yet, "scanning", or what it found (empty: nothing to pair).
M.scan = ui.state("direct_scan", nil :: { Discovered }?)
M.provider = ui.state("direct_scan_provider", nil :: string?)
M.scanning = ui.state("direct_scanning", false)
M.scan_error = ui.state("direct_scan_error", nil :: string?)

local function word(err: any): string
	if type(err) == "string" then
		return err
	end
	if type(err) == "table" then
		local ok, message = pcall(function(): any
			return err.message
		end)
		if ok and type(message) == "string" and message ~= "" then
			return message
		end
	end
	local ok, text = pcall(tostring, err)
	if ok and type(text) == "string" and text ~= "" then
		return text
	end
	return "failed"
end

-- The engine device id of the active paired host, when this engine works
-- through one: a peer row's own engine id (ADR 0084 §1). A viewer-only row
-- has no engine to run a chat on, so it is not a device context.
function M.engine_device(): string?
	if M.local_mode:get() then
		return nil
	end
	local active = M.active:get()
	for _, h in M.hosts:get() or {} do
		if (active ~= nil and h.id == active) or (active == nil and h.active == true) then
			if h.peer == true then
				return h.hostDeviceId or h.deviceId
			end
		end
	end
	return nil
end

-- In use first, then by name: the row a person reaches for is at the top.
local function ordered(list: { PairedHost }): { PairedHost }
	local out = table.clone(list)
	table.sort(out, function(a: PairedHost, b: PairedHost): boolean
		if (a.active == true) ~= (b.active == true) then
			return a.active == true
		end
		return string.lower(a.name) < string.lower(b.name)
	end)
	return out
end

-- Each load's answer counts only while it is the latest.
local asked = 0
local function failed(mine: number, err: any)
	if mine ~= asked then
		return
	end
	local why = word(err)
	M.status:set("failed")
	M.error:set(why)
end
function M.load(visit: boolean?)
	asked += 1
	local mine = asked
	if visit and #M.hosts:peek() == 0 then
		M.status:set("loading")
	end
	-- (A host without this action throws synchronously, and a stand-in may
	-- answer with nil: either way the list falls into its error state instead
	-- of breaking the shell's mount.)
	local ok, err = pcall(function()
		host.call("settings.direct_hosts"):after(function(answer: any)
			if mine ~= asked then
				return
			end
			if type(answer) ~= "table" then
				failed(mine, "failed")
				return
			end
			ui.batch(function()
				M.hosts:set(ordered(answer.hosts or {}))
				M.active:set(answer.active)
				-- (An older engine has no `local` field; no active host still means
				-- this machine is what it works as.)
				M.local_mode:set(if answer["local"] ~= nil then answer["local"] == true else answer.active == nil)
				M.applies:set(answer.applies ~= false)
				M.status:set("ready")
				M.error:set(nil)
			end)
		end, function(err: any)
			failed(mine, err)
		end)
	end)
	if not ok then
		failed(mine, err)
	end
end

-- Who is out there, not paired yet. A sweep is the tailnet's, so it costs a
-- second or two and is only run when asked (or once a visit).
function M.discover()
	if M.scanning:peek() then
		return
	end
	M.scanning:set(true)
	M.scan_error:set(nil)
	host.call("settings.direct_discover"):after(function(answer: any)
		local paired = {}
		for _, h in M.hosts:peek() do
			paired[h.id] = true
		end
		local found = {}
		for _, d in answer.hosts or {} do
			-- (A host already paired is its row's, not a second candidate.)
			if not paired[`{d.host}:{d.port}`] then
				table.insert(found, d)
			end
		end
		ui.batch(function()
			M.scanning:set(false)
			M.provider:set(answer.provider or "none")
			M.scan:set(found)
		end)
	end, function(err: any)
		ui.batch(function()
			M.scanning:set(false)
			M.scan:set({})
			M.scan_error:set(word(err))
		end)
	end)
end

-- What a pasted string names, before anything is kept: the host's address, the
-- machine name (the string's `name=`, else the one its `/healthz` answers), and
-- whether it answers now.
function M.validate(text: string): any
	return host.call("settings.direct_validate", { pairing = text })
end

-- Pair with it: a promise of the row added. The engine probes the pin first,
-- so a mistyped string is refused here rather than becoming a dead workspace.
function M.add(text: string, name: string?, platform: string?): any
	local promise = host.call("settings.add_direct_host", { pairing = text, name = name, platform = platform })
	promise:after(function()
		M.load()
	end)
	return promise
end

-- Work through `id` from now on. The engine dials the host it has marked
-- active when it starts, so this asks for a restart once it is saved: the
-- app's supervisor starts the engine again on the other host.
local switching = ui.state("direct_host_switching", false)
local function switched(entry: string, args: any?)
	switching:set(true)
	host.call(entry, args or {}):after(function()
		M.load()
		-- The engine dials its active host (or runs locally) as it starts: it
		-- has to start again for the switch to be the one it works through.
		host.call("engine.restart")
		switching:set(false)
	end, function(err: any)
		switching:set(false)
		M.error:set(word(err))
	end)
end
function M.activate(id: string)
	if switching:peek() or M.active:peek() == id then
		return
	end
	switched("settings.activate_direct_host", { id = id })
end

-- Ask the host `id` to approve this engine as a peer (ADR 0084 §1, issue
-- #1200): the person at that machine answers in its Settings → Devices, and
-- the next load shows the row as a peer a thread can be placed on.
function M.enroll_peer(id: string): any
	local promise = host.call("settings.enroll_direct_peer", { id = id })
	promise:after(function()
		M.load()
	end)
	return promise
end

-- Work on this machine again without forgetting the hosts paired with it
-- (issue #826). The engine keeps them in its book, so switching back later
-- is just another activate.
function M.use_local()
	if switching:peek() or M.local_mode:peek() then
		return
	end
	switched("settings.deactivate_direct_host")
end
M.deactivate = M.use_local

function M.remove(id: string): any
	local promise = host.call("settings.remove_direct_host", { id = id })
	promise:after(function()
		M.load()
	end)
	return promise
end

-- Forget everything heard (signed out to another account, a preview's data
-- swapped out): the next visit asks again.
function M.forget()
	ui.batch(function()
		M.hosts:set({})
		M.active:set(nil)
		M.local_mode:set(false)
		M.applies:set(true)
		M.status:set("loading")
		M.error:set(nil)
		M.scan:set(nil)
		M.provider:set(nil)
		M.scanning:set(false)
		M.scan_error:set(nil)
	end)
end

return M
