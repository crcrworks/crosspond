-- Settings → Bots shows every bot this profile knows, including a peer
-- host's merged row. That row must say its settings belong to the host engine,
-- so a visible host bot and local settings can never contradict silently
-- (issue #1200, option B part 4).

test("a merged peer bot's row says its settings are owned by the host", function()
	local app = mount("bots_settings_fixture.luau")
	app:resize(1200, 1000)
	app:frames(20)
	local tree = app:tree()
	expect(tree:find("@kite", 1, true) ~= nil).to_be(true)
	expect(tree:find("Mac mini", 1, true) ~= nil).to_be(true)
	expect(tree:find("Owned by host", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)
