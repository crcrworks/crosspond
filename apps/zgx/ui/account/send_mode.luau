-- What a message sent while a turn runs does (issue #428): wait in the queue,
-- or go into the live turn as a steer.
--
-- Two tiers, resolved by the sender in one order — the bot's own choice, then
-- this device's setting, then the built-in default (queue). Nothing here
-- decides a mode; this store only carries what the engine holds, so Settings →
-- General and each bot's pane show one answer.
--
--   send_mode.now               this device's setting, as last read:
--                               `{ state, settings, resolved }`, where
--                               `settings` is what the person chose here (nil:
--                               nothing, so the built-in default) and
--                               `resolved` is what a plain chat — one with no
--                               bot above it — actually sends with
--   send_mode.load()            read it (the page's first look, and after a write)
--   send_mode.set(mode)         a promise of the status now; nil clears it back
--                               to the built-in default
--   send_mode.of(bot)           a bot's own choice (`sessions.Bot.sendMode`),
--                               nil for one that follows the device
--   send_mode.write(bot, mode)  a promise of the bot's row: its mode, or nil
--   send_mode.resolved(bot)     what `bot` sends with: its own, then this
--                               device's, then the default — the same
--                               fall-through the sender makes, for a pane that
--                               has to say which one will bite
--
-- The device's setting is the engine's file on this device (`send-mode.json`),
-- written through `SetSendMode`; a bot's own is a field on its synced row,
-- written through `SetBotSendMode`. Both are the person's: no agent writes
-- either. A steer is still the host's to interpret: an agent that reads input
-- only between turns (Antigravity, Hermes, fx) gets the words at the turn's
-- end, and files or a pick that reconfigures the run queue instead.

local sessions = require("@account/sessions")
-- (Settings' host calls go through one place, so a fixture can answer them as
-- the host would — ui/settings_stub.luau.)
local host = require("@app/screens/settings/host")

local M = {}

-- The built-in default: what every bot and device did before the setting.
M.DEFAULT = "queue"

export type Now = { state: string, settings: string?, resolved: string }

-- The two, as a picker offers them.
function M.options(): { { value: string, label: string } }
	return {
		{ value = "queue", label = ui.t("settings.general.send_mode.queue"):get() },
		{ value = "steer", label = ui.t("settings.general.send_mode.steer"):get() },
	}
end

local function mode_of(row: any): string?
	if type(row) == "string" and (row == "queue" or row == "steer") then
		return row
	end
	return nil
end

M.now = ui.shared("send_mode", {
	state = "looking",
	settings = nil,
	resolved = M.DEFAULT,
} :: Now)

function M.load()
	-- (A host without the action — a fixture's, a test's — keeps what it has
	-- rather than the page failing.)
	local ok, promise = pcall(host.call, "settings.engine", { method = "GetSendMode", params = {} })
	if not ok then
		return
	end
	promise:after(function(row: any)
		local source = if type(row) == "table" then row else {}
		M.now:set({
			state = "ready",
			settings = mode_of(source.settings),
			resolved = mode_of(source.resolved) or M.DEFAULT,
		})
	end, function()
		M.now:set({ state = "failed", settings = M.now:peek().settings, resolved = M.now:peek().resolved })
	end)
end

-- Write this device's mode: nil for the built-in default.
function M.set(mode: string?): any
	local promise = host.call("settings.engine", {
		method = "SetSendMode",
		params = { mode = mode },
	})
	promise:after(function(row: any)
		local source = if type(row) == "table" then row else {}
		M.now:set({
			state = "ready",
			settings = mode_of(source.settings),
			resolved = mode_of(source.resolved) or M.DEFAULT,
		})
	end)
	return promise
end

-- A bot's own choice, from its row (`sessions.Bot.sendMode`).
function M.of(bot: sessions.Bot): string?
	return mode_of(bot.sendMode)
end

-- Write one bot's choice. The bot's row comes back through `WatchBots`, as
-- everything of a bot does.
function M.write(bot: string, mode: string?): any
	return ui.call("sessions.set_bot_send_mode", { bot = bot, mode = mode })
end

-- What `bot` sends with: its own, then this device's, then the default.
function M.resolved(bot: sessions.Bot): string
	return M.of(bot) or M.now:peek().settings or M.DEFAULT
end

return M
