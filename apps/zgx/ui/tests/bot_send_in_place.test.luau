-- A bot's own conversation is a room, not a command line (issue #56). Sending
-- there appends: the prompt joins the conversation where it stands, no glide
-- carries it to the view's top and no runway is reserved under it for the
-- reply. At the end the view keeps following; scrolled up in the history, the
-- reader's place stays and `Jump to latest` is the way down. An ordinary chat
-- (the person's own) keeps the send glide exactly as it was.

local function settle(app: any)
	app:frames(30)
end

local function open(app: any, id: string)
	app:command(`go_{id}`)
	settle(app)
end

-- A node's y in the tree, by its id (its first line), or nil (not mounted).
local function y_of_id(app: any, id: string): number?
	if not app:has("#" .. id) then
		return nil
	end
	return tonumber((app:tree("#" .. id):match("[^\n]+") or ""):match(" %-?%d+,(%-?%d+) "))
end

-- A send, sampled: the prompt's y on each frame from the one it joins in,
-- whether the way back to the latest showed, and the prompt's id. (A frame at
-- a time: `app:wait` delivers as many frames as fit in its wall-clock time.)
local function send(app: any, words: string): ({ number }, boolean, string?)
	app:type('role:textbox "Message"', words)
	app:key("Enter")
	local id: string? = nil
	local ys: { number } = {}
	local pill = false
	for _ = 1, 60 do
		app:frames(1)
		if not id then
			local ms = app:state("chat.messages")
			local last = ms[#ms]
			if last and last.text == words then
				id = last.id
			end
		end
		if id then
			local y = y_of_id(app, id)
			if y then
				table.insert(ys, y)
			end
		end
		pill = pill or app:has('role:button "Jump to latest"')
	end
	return ys, pill, id
end

-- Why a glide sampled so isn't one, or nil: it starts at the foot and lands
-- near the top, only ever up, through several frames between. (A copy of
-- chat_in_place's: what an ordinary chat's send must still do.)
local function eased(ys: { number }): string?
	local from, to = ys[1], ys[#ys]
	if not from or from < 500 or to > 120 then
		return `from {from} to {to}: not from the foot to the top`
	end
	local between = 0
	for i = 2, #ys do
		local step = ys[i - 1] - ys[i]
		if step < -0.5 or step > 0.2 * (from - to) then
			return `frame {i}: {ys[i - 1]} to {ys[i]}`
		end
		if ys[i] < from - 2 and ys[i] > to + 2 then
			between += 1
		end
	end
	return if between >= 6 then nil else `only {between} frames between`
end

test("at the end of a bot's conversation, a send appends where it is", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command("bot_history")
	settle(app)
	open(app, "z1")
	-- Sent at the end: the prompt lands at the conversation's foot and stays
	-- there. Nothing re-frames the viewport around it (no glide, no runway
	-- opening under it), and no way back to the latest is offered for its own
	-- send.
	local ys, pill, id = send(app, "One more question")
	expect(id).never.to_be_nil()
	expect(#ys >= 5).to_be(true)
	local low, high = math.huge, -math.huge
	for _, y in ys do
		low = math.min(low, y)
		high = math.max(high, y)
	end
	-- (It never rises toward the top: a glide lands there.)
	expect(low > 250).to_be(true)
	-- (And the view doesn't travel: a frame moves it a little at most.)
	expect(high - low < 150).to_be(true)
	expect(eased(ys)).never.to_be_nil()
	expect(pill).to_be(false)
end)

test("scrolled up in a bot's conversation, a send keeps the reader's place", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command("bot_history")
	settle(app)
	open(app, "z1")
	app:scroll("#transcript", -900)
	settle(app)
	local before: { [string]: number } = {}
	for _, id in { "u12", "a12", "u11", "a11", "u10", "a10", "u9", "a9" } do
		local y = y_of_id(app, id)
		if y then
			before[id] = y
		end
	end
	expect(next(before)).never.to_be_nil()
	app:type('role:textbox "Message"', "One more question")
	app:key("Enter")
	settle(app)
	-- Not yanked to the end: every row that was in view is still where it was,
	-- and the prompt joined out of view, at the conversation's foot.
	for id, y in before do
		expect(y_of_id(app, id)).to_be(y)
	end
	local ms = app:state("chat.messages")
	local sent = ms[#ms]
	expect(sent.text).to_be("One more question")
	expect(y_of_id(app, sent.id)).to_be_nil()
	-- What comes after (the reply) is reached the way down, not by sending.
	app:command("start_reply")
	app:command("stream_words")
	settle(app)
	expect(app:wait('role:button "Jump to latest"', { text = "New reply", timeout_ms = 2000 })).to_be(true)
	expect(y_of_id(app, sent.id)).to_be_nil()
	app:click('role:button "Jump to latest"')
	expect(app:wait('role:button "Jump to latest"', { gone = true, timeout_ms = 2000 })).to_be(true)
	expect(y_of_id(app, sent.id)).never.to_be_nil()
end)

test("an ordinary chat's send still glides, in the same page", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command("bot_history")
	settle(app)
	open(app, "z1")
	-- (A bot's conversation first: the glide below is the ordinary chat's, so
	-- the mode is the chat's and not the page's.)
	local ys = send(app, "Appended here")
	expect(eased(ys)).never.to_be_nil()
	open(app, "s1")
	local ys2, pill, id = send(app, "Rise into place")
	expect(id).never.to_be_nil()
	expect(eased(ys2)).to_be_nil()
	expect(pill).to_be(false)
end)
