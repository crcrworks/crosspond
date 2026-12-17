-- The audio files a reply names (`![alt](path)`) and those sent with messages,
-- read from the chat's device and played inline (ds/reply_audio):
-- MP3, WAV, FLAC, M4A, AAC, Ogg and AIFF. Only a path on the chat's own
-- device, absolute or in its folder, of an audio extension; no URL is ever
-- fetched and `~` in a reference, network and device paths stay links. (The
-- chat's folder itself may be home-relative — `~/.zeron/bots/<id>`, which
-- the host resolves to its absolute home — and joins as written.)
--
-- The engine reads a named file from strictly inside the chat's folder
-- (`ReadChatAudioChunk`, the same jail and signature checks as reply images);
-- a sent attachment comes from the uploads dir (`ReadAttachmentChunk`). What
-- is read is kept here as a file named by its bytes' hash, so a reload or the
-- same file in another reply reads it once. At most four are read at once;
-- a failed read is retried on the same 3/10/30/90s backoff as pictures.
--
-- Playback itself is the host's (`src/audio.rs`): one track at a time,
-- paused/seeked through `audio.command`, with `audio.state` polled while it
-- plays. The UI keeps the last state and interpolates the position between
-- polls, so the progress bar moves smoothly.

local M = {}

export type Audio = {
	state: "loading" | "ready" | "failed",
	src: string?,
	error: string?,
	path: string?,
	here: boolean?,
	tries: number?,
	retry: number?,
}
export type Status = { status: string, position: number, duration: number, error: string? }
export type Media = {
	resolve: (src: string) -> Audio?,
	fetch: (src: string) -> (),
	track: (src: string) -> string?,
	status: (track: string) -> Status,
	sync: () -> (),
	play: (track: string, path: string) -> (),
	pause: (track: string) -> (),
	seek: (track: string, ms: number) -> (),
	stop: (track: string) -> (),
}
type Session = { id: string, device: string?, cwd: string?, here: string? }

local AUDIO_EXT = {
	mp3 = true,
	wav = true,
	flac = true,
	m4a = true,
	aac = true,
	ogg = true,
	oga = true,
	aiff = true,
	aif = true,
}

-- Every audio file, by `device|chat|path`.
local MEDIA = ui.state("reply_audio_media", {} :: { [string]: Audio })
local LOADS = 4
local BACKOFF = { 3000, 10000, 30000, 90000 }
local running = 0
local waiting: { () -> () } = {}

-- How an audio file is read: the host's action (a test puts its own here).
M.read = function(target: { chat: string, device: string? }, path: string): any
	return ui.call("files.chat_audio", { target = target, path = path })
end

M.read_attachment = function(target: { chat: string, device: string? }, path: string): any
	return ui.call("files.audio_attachment", { target = target, path = path })
end

local function has_scheme(src: string): boolean
	local scheme = string.match(src, "^([%a][%w%+%-%.]*):")
	return scheme ~= nil and #scheme > 1
end

function M.is_audio(path: string): boolean
	local ext = string.lower(string.match(path, "%.([%w]+)$") or "")
	return AUDIO_EXT[ext] == true
end

function M.whole(path: string): boolean
	return string.sub(path, 1, 1) == "/" or string.match(path, "^%a:[\\/]") ~= nil
end

-- A chat folder may itself be home-relative (`~/.zeron/bots/<id>`): the host
-- normally expands it, and joining as written keeps a fixture or older row
-- working too.
local function home_relative(path: string): boolean
	return string.sub(path, 1, 2) == "~/"
end

-- The path of an audio file a reply names, in a chat whose folder is `cwd`,
-- or nil when it isn't one to play.
function M.path(src: string, cwd: string?): string?
	src = string.match(src, "^%s*(.-)%s*$") or ""
	if src == "" or string.sub(src, 1, 1) == "~" or has_scheme(src) then
		return nil
	end
	if string.sub(src, 1, 2) == "//" or string.sub(src, 1, 2) == "\\\\" then
		return nil
	end
	if not M.is_audio(src) then
		return nil
	end
	if M.whole(src) then
		return src
	end
	if not cwd or (not M.whole(cwd) and not home_relative(cwd)) then
		return nil
	end
	local sep = if string.sub(cwd, 1, 1) == "/" or home_relative(cwd) then "/" else "\\"
	local rel = string.gsub(src, "^%.[\\/]", "")
	return (string.gsub(cwd, "[\\/]+$", "")) .. sep .. rel
end

local function key_of(s: Session, path: string): string
	return `{s.device or "here"}|{s.id}|{path}`
end

local function put(key: string, a: Audio)
	local now = table.clone(MEDIA:peek())
	now[key] = a
	MEDIA:set(now)
end

local function next_read()
	while running < LOADS and #waiting > 0 do
		local go = table.remove(waiting, 1) :: () -> ()
		go()
	end
end

export type Read = (target: { chat: string, device: string? }, path: string) -> any

local function provider(session: () -> Session?, read: Read, path_of: (src: string, s: Session) -> string?, here_ok: boolean): Media
	local function find(src: string): (Session?, string?)
		local s = session()
		if not s or not s.id then
			return nil, nil
		end
		return s, path_of(src, s)
	end
	local function local_to(s: Session): boolean
		local here = s.here
		return here_ok and (s.device == nil or s.device == "" or s.device == here)
	end
	local function on_this_mac(s: Session): boolean
		return s.device == nil or s.device == "" or s.device == s.here
	end
	return {
		resolve = function(src: string): Audio?
			local s, path = find(src)
			if not s or not path then
				return nil
			end
			local here = on_this_mac(s)
			if local_to(s) then
				return { state = "ready", src = path, path = path, here = true }
			end
			local p = MEDIA:get()[key_of(s, path)]
			if not p then
				return { state = "loading", path = path, here = here }
			end
			local out = table.clone(p) :: any
			out.path, out.here = path, here
			return out
		end,
		fetch = function(src: string)
			local s, path = find(src)
			if not s or not path or local_to(s) then
				return
			end
			local key = key_of(s, path)
			local was = MEDIA:peek()[key]
			if was and not (was.state == "failed" and was.retry and ui.now() >= was.retry) then
				return
			end
			local tries = if was then was.tries or 0 else 0
			if not was then
				put(key, { state = "loading" })
			else
				local still = table.clone(was) :: any
				still.retry = nil
				put(key, still)
			end
			local target = { chat = s.id, device = s.device }
			table.insert(waiting, function()
				running += 1
				local function done(audio: Audio)
					running -= 1
					if audio.state == "failed" then
						tries += 1
						audio.tries = tries
						local wait = BACKOFF[tries]
						audio.retry = if wait then ui.now() + wait else nil
					end
					put(key, audio)
					next_read()
				end
				local ok, promise = pcall(read, target, path :: string)
				if not ok or not promise then
					done({ state = "failed", error = if ok then "The audio couldn't be read" else tostring(promise) })
					return
				end
				promise:after(function(got: any)
					if type(got) == "table" and type(got.src) == "string" then
						done({ state = "ready", src = got.src })
					else
						done({ state = "failed", error = "The audio couldn't be read" })
					end
				end, function(err: any)
					done({ state = "failed", error = tostring(err) })
				end)
			end)
			next_read()
		end,
		track = function(src: string): string?
			local s, path = find(src)
			if not s or not path then
				return nil
			end
			return key_of(s, path)
		end,
		status = function(track: string): Status
			return M.status(track)
		end,
		sync = function()
			M.sync()
		end,
		play = function(track: string, path: string)
			M.play(track, path)
		end,
		pause = function(track: string)
			M.pause(track)
		end,
		seek = function(track: string, ms: number)
			M.seek(track, ms)
		end,
		stop = function(track: string)
			M.stop(track)
		end,
	}
end

function M.for_session(session: () -> Session?, read: Read?): Media
	return provider(session, read or M.read, function(src: string, s: Session): string?
		return M.path(src, s.cwd)
	end, false)
end

function M.for_attachments(session: () -> Session?, read: Read?): Media
	return provider(session, read or M.read_attachment, function(src: string, _s: Session): string?
		return if src ~= "" then src else nil
	end, true)
end

-- ── playback ────────────────────────────────────────────────────────────────

local IDLE = { track = "", status = "stopped", position = 0, duration = 0, at = 0 } :: any
local PLAY = ui.state("reply_audio_play", IDLE)

local function apply_state(s: any, fallback_track: string?)
	if type(s) ~= "table" then
		return
	end
	PLAY:set({
		track = if type(s.track) == "string" then s.track else (fallback_track or ""),
		status = if type(s.status) == "string" then s.status else "stopped",
		position = if type(s.positionMs) == "number" then s.positionMs else 0,
		duration = if type(s.durationMs) == "number" then s.durationMs else 0,
		at = ui.now(),
		error = if type(s.error) == "string" and s.error ~= "" then s.error else nil,
	})
end

local function apply_error(track: string, err: any)
	PLAY:set({
		track = track,
		status = "error",
		position = 0,
		duration = 0,
		at = ui.now(),
		error = tostring(err),
	})
end

-- The host's `audio.command` (a test puts a synchronous stub here).
M.command = function(arg: any): any
	return ui.call("audio.command", arg)
end

-- The host's `audio.state` sync call (a test puts its own here).
M.state = function(): any
	local ok, s = pcall(ui.call_sync, "audio.state", nil)
	if ok and type(s) == "table" then
		return s
	end
	return nil
end

local function send(arg: any, fallback_track: string, loading: boolean?)
	if loading then
		PLAY:set({ track = fallback_track, status = "loading", position = 0, duration = 0, at = ui.now() })
	end
	local ok, promise = pcall(M.command, arg)
	if not ok or not promise then
		apply_error(fallback_track, if ok then "audio playback is unavailable" else tostring(promise))
		return
	end
	promise:after(function(s: any)
		apply_state(s, if type(arg.track) == "string" then arg.track else fallback_track)
	end, function(err: any)
		apply_error(if type(arg.track) == "string" then arg.track else fallback_track, err)
	end)
end

function M.play(track: string, path: string)
	send({ action = "play", track = track, path = path }, track, true)
end

function M.pause(track: string)
	send({ action = "pause", track = track }, track)
end

function M.stop(track: string)
	send({ action = "stop", track = track }, track)
end

function M.seek(track: string, ms: number)
	local s = PLAY:peek()
	if s.track == track then
		local next = table.clone(s)
		next.position = math.max(0, ms)
		next.at = ui.now()
		PLAY:set(next)
	end
	send({ action = "seek", track = track, position_ms = math.max(0, ms) }, track)
end

function M.toggle(track: string, path: string)
	local s = PLAY:peek()
	if s.track == track and s.status == "playing" then
		M.pause(track)
	else
		M.play(track, path)
	end
end

function M.sync()
	local s = M.state()
	if s then
		apply_state(s, PLAY:peek().track)
	end
end

-- What `track` is now: `{ status, position, duration, error }` (ms). The
-- position interpolates from the last state while playing so the bar moves
-- between polls.
function M.status(track: string): { status: string, position: number, duration: number, error: string? }
	local s = PLAY:get()
	if s.track ~= track then
		return { status = "stopped", position = 0, duration = 0 }
	end
	local pos = s.position or 0
	local duration = s.duration or 0
	if s.status == "playing" then
		local cap = if duration > 0 then duration else 1e12
		pos = math.min(cap, pos + math.max(0, ui.now() - (s.at or ui.now())))
	end
	return { status = s.status or "stopped", position = pos, duration = duration, error = s.error }
end

-- Forgets every read audio file and the player state (a test's fresh start).
function M.forget()
	MEDIA:set({})
	running = 0
	waiting = {}
	PLAY:set(IDLE)
end

return M
