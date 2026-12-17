-- Inline audio in a transcript: Markdown audio references and sent audio
-- attachments, with playback stubbed (ui/tests/reply_audio.test.luau).

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local T = require("@ds/transcript")
local Audio = require("@app/screens/chat/audio")

local reads = ui.state("fixture_audio_reads", "")
local cwd = ui.state("fixture_audio_cwd", "/work")
local commands = ui.state("fixture_audio_commands", "")
local playback = ui.state("fixture_audio_playback", { track = "", status = "stopped", positionMs = 0, durationMs = 30000 })
local duration = 30000

Audio.forget()
Audio.command = function(arg: any): any
	commands:set(commands:peek() .. (arg.action or "") .. ":" .. (arg.track or "") .. "\n")
	local function land(ok: (any) -> (), err: (any) -> ())
		if arg.action == "play" and type(arg.path) == "string" and string.find(arg.path, "broken", 1, true) then
			err("the audio file isn't playable")
			return
		end
		local s = table.clone(playback:peek())
		if arg.action == "play" then
			s.track = arg.track
			s.status = "playing"
			s.durationMs = duration
			if type(arg.path) == "string" and string.find(arg.path, "broken", 1, true) then
				s.error = "the audio file isn't playable"
			else
				s.error = nil
				if s.positionMs == nil then
					s.positionMs = 0
				end
			end
		elseif arg.action == "pause" then
			s.status = "paused"
		elseif arg.action == "seek" then
			s.positionMs = math.clamp(arg.position_ms or 0, 0, duration)
		elseif arg.action == "stop" then
			s.status = "stopped"
			s.positionMs = 0
		end
		playback:set(s)
		ok(s)
	end
	return {
		after = function(_self: any, ok: (any) -> (), err: (any) -> ())
			land(ok, err)
		end,
	}
end
Audio.state = function(): any
	return playback:peek()
end

local function stub(prefix: string): (target: any, path: string) -> any
	return function(_target: any, path: string): any
		reads:set(reads:peek() .. path .. "\n")
		local rel = string.match(path, "^" .. prefix .. "(.*)$")
			or string.match(path, "^~/.zeron/bots/[^/]+/(.*)$")
			or path
		return {
			after = function(_self: any, ok: (any) -> (), err: (any) -> ())
				if string.sub(rel, 1, 7) == "assets/" then
					ok({ src = rel })
				else
					err("No such file in the chat's folder")
				end
			end,
		}
	end
end

local function session(): any
	return { id = "chat-1", cwd = cwd:get(), device = "far", here = "mac" }
end
local audio = Audio.for_session(session, stub("/work/"))
local sent = Audio.for_attachments(session, stub(""))

local function reply(id: string, text: string): any
	return {
		id = id,
		role = "assistant",
		text = text,
		model = "Opus",
		at = "Nov 2, 4:10 PM",
		blocks = { { id = "t", kind = "text", text = text } },
	}
end

local MESSAGES = {
	{ id = "u1", role = "user", text = "Play the voice memo." },
	reply("a1", "Here it is:\n\n![Voice memo](assets/voice.mp3)"),
	{
		id = "u2",
		role = "user",
		text = "And this recording.",
		attachments = { { kind = "audio", name = "note.wav", src = "assets/note.wav" } },
	},
	reply("a3", "Gone:\n\n![Gone](captures/missing.mp3)"),
	reply("a4", "Broken:\n\n![Broken clip](assets/broken.mp3)"),
	reply("a5", "Not audio:\n\n![Notes](notes.txt)"),
}

local messages = ui.state("fixture_audio_messages", MESSAGES :: { any })
local offset = ui.state("fixture_audio_offset", 0)
local draft = ui.state("fixture_audio_draft", { id = "", text = "" })

local Page = ui.component(function(): Node
	return ui.column {
		w_full = true,
		h_full = true,
		bg = "$zeron.window",
		items = "center",
		ui.column {
			h_full = true,
			w = 720,
			T.Transcript {
				messages = messages,
				offset = offset,
				draft = draft,
				audio = audio,
				sent_audio = sent,
			},
		},
		ds.toast.Host {},
	}
end)

return Page {}
