-- Text of one or two characters in Japanese lays out in a bot's row and in a
-- line that has to truncate or clamp: no panic, and the row still shows its
-- name (issue #272).
test("short Japanese text lays out in rows and in truncated lines", function()
	local app = mount("short_text_fixture.luau")
	app:frames(3)
	expect(app:has('"あ"')).to_be(true)
	expect(app:has('"あい"')).to_be(true)
end)
