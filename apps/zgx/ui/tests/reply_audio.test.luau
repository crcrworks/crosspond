-- Inline audio in a reply and in a sent message (ds/reply_audio through
-- ds/markdown and ds/user_message, read by screens/chat/audio;
-- ui/audio_fixture.luau): reads once from the chat's device, plays/pauses/
-- seeks through the host transport, and falls back to its link/chip when it
-- can't be read or played.

local function open(): any
	local app = mount("audio_fixture.luau")
	app:resize(900, 1800)
	app:frames(20)
	expect(app:error()).to_be_nil()
	return app
end

local function lines(app: any, key: string): { string }
	local out = {}
	for line in (app:state(key) or ""):gmatch("[^\n]+") do
		table.insert(out, line)
	end
	return out
end

test("audio references and sent audio read once from the chat's device", function()
	local app = open()
	local got = lines(app, "fixture_audio_reads")
	table.sort(got)
	expect(table.concat(got, ",")).to_be("/work/assets/broken.mp3,/work/assets/voice.mp3,/work/captures/missing.mp3,assets/note.wav")
	expect(app:has('"Voice memo"')).to_be(true)
	expect(app:has('"note.wav"')).to_be(true)
	expect(app:has('role:button "Play Voice memo"')).to_be(true)
	expect(app:has('role:button "Play note.wav"')).to_be(true)
	-- A non-audio image reference stays the link it was.
	expect(app:has('role:button "Play Notes"')).to_be(false)
end)

test("play, pause, and seek move the shared player state", function()
	local app = open()
	app:click('role:button "Play Voice memo"')
	app:frames(5)
	local s = app:state("fixture_audio_playback")
	expect(s.status).to_be("playing")
	expect(app:has('role:button "Pause Voice memo"')).to_be(true)
	expect(app:has('"0:00 / 0:30"')).to_be(true)
	-- Starting the second player replaces the first (one at a time).
	app:click('role:button "Play note.wav"')
	app:frames(5)
	expect(app:state("fixture_audio_playback").track).to_contain("assets/note.wav")
	expect(app:has('role:button "Play Voice memo"')).to_be(true)
	-- Pause the active one.
	app:click('role:button "Pause note.wav"')
	app:frames(5)
	expect(app:state("fixture_audio_playback").status).to_be("paused")
	expect(app:has('role:button "Play note.wav"')).to_be(true)
	-- Seek through the slider (a click sets a new position).
	app:click('role:slider "Seek note.wav"')
	app:frames(5)
	expect(app:state("fixture_audio_playback").positionMs > 0).to_be(true)
	local got = table.concat(lines(app, "fixture_audio_commands"), "\n")
	expect(string.find(got, "seek:", 1, true)).never.to_be_nil()
	expect(string.find(got, "pause:", 1, true)).never.to_be_nil()
end)

test("unreadable audio falls back to its quiet line; an unplayable one fails on play", function()
	local app = open()
	expect(app:has('"Gone couldn\'t be played"')).to_be(true)
	expect(app:has('role:button "Play Gone"')).to_be(false)
	app:click('role:button "Play Broken clip"')
	app:frames(5)
	expect(app:has('"Broken clip couldn\'t be played"')).to_be(true)
	expect(app:has('role:button "Play Broken clip"')).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("a bot chat's home-relative folder resolves relative audio", function()
	local app = open()
	app:set_state("fixture_audio_reads", "")
	app:set_state("fixture_audio_cwd", "~/.zeron/bots/ada")
	app:frames(20)
	expect(app:error()).to_be_nil()
	local got = lines(app, "fixture_audio_reads")
	table.sort(got)
	expect(table.concat(got, ",")).to_be("~/.zeron/bots/ada/assets/broken.mp3,~/.zeron/bots/ada/assets/voice.mp3,~/.zeron/bots/ada/captures/missing.mp3")
	expect(app:has('role:button "Play Voice memo"')).to_be(true)
	expect(app:has('role:button "Play note.wav"')).to_be(true)
	expect(app:has('role:button "Play Notes"')).to_be(false)
end)
