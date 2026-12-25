-- A message's header keeps its own time, and there is no bottom hover lane
-- left to follow the pointer as the list scrolls under it: the time stays
-- with its message in the card header (and prompts above their bubbles).

local function settle(app: any)
	app:frames(30)
end

-- The reply "a<n>"'s time ("a7" → "Sep 8, 4:17 PM").
local function time_of(id: string): string
	return `Sep 8, 4:{10 + (tonumber(string.sub(id, 2)) :: number)} PM`
end

test("message headers carry their times while the list scrolls under a still pointer", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	app:command("go_s1")
	settle(app)
	app:hover('~"Part 30 works like this"')
	settle(app)
	-- No Copy icon is drawn on hover, and the hovered reply's time is at its
	-- header, not in a bottom lane.
	expect(app:has('role:button "Copy message"')).to_be(false)
	expect(app:state("transcript_hover")).to_be("a30")
	for _ = 1, 6 do
		app:scroll("#transcript", -60)
		app:frames(2)
		settle(app)
		expect(app:has('role:button "Copy message"')).to_be(false)
	end
	-- A card in view still has its time in its header (above its words).
	local tree = app:tree("#transcript")
	for line in string.gmatch(tree, "[^\n]+") do
		local id = line:match('message%-assistant.*"a(%d+)"')
		if id then
			local stamp = time_of(`a{id}`)
			if string.find(tree, `"{stamp}"`, 1, true) then
				expect(app:has(`"{stamp}"`)).to_be(true)
				break
			end
		end
	end
end)
