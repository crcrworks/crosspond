-- The composer's arrow keys: Up on the first line goes to the start of the
-- whole draft, while Up and Down on later lines keep moving by line at the
-- same column. On the chat page (ui/chat_fixture.luau).

local BOX = 'role:textbox "Message"'
local TEXT = "first line\nsecond line\nthird line"

local function settle(app: any)
	app:frames(30)
end

local function chat(): any
	local app = mount("chat_fixture.luau")
	app:resize(1000, 800)
	app:command("go_s2")
	settle(app)
	return app
end

local function caret(app: any): string
	local anchor, focus = app:selection(BOX)
	return `{anchor}..{focus}`
end

-- A draft of three lines, the caret at its end (line 3, column 10).
local function draft(app: any)
	app:fill(BOX, TEXT)
	settle(app)
	expect(caret(app)).to_be("33..33")
end

test("Composer arrows: Up on the first line goes to the start of the draft", function()
	local app = chat()
	draft(app)
	-- Up to line 2, then line 1, at the same column.
	app:key("ArrowUp")
	expect(caret(app)).to_be("21..21")
	app:key("ArrowUp")
	expect(caret(app)).to_be("10..10")
	-- Up again, on the first line: the start of the whole text.
	app:key("ArrowUp")
	expect(caret(app)).to_be("0..0")
	expect(app:error()).to_be(nil)
end)

test("Composer arrows: Up and Down on later lines keep line-by-line movement", function()
	local app = chat()
	draft(app)
	-- Up from line 3 to line 2, keeping the column.
	app:key("ArrowUp")
	expect(caret(app)).to_be("21..21")
	-- Down from line 2 back to line 3, keeping the column.
	app:key("ArrowDown")
	expect(caret(app)).to_be("33..33")
	-- Up to line 2 and line 1, then Down to line 2 again, all at column 10.
	app:key("ArrowUp")
	expect(caret(app)).to_be("21..21")
	app:key("ArrowUp")
	expect(caret(app)).to_be("10..10")
	app:key("ArrowDown")
	expect(caret(app)).to_be("21..21")
	expect(app:error()).to_be(nil)
end)

test("Composer arrows: Up on a wrapped first line moves to the line above", function()
	local app = chat()
	-- One logical line, wrapped onto a second visual line at this width.
	local text = string.rep("word ", 24)
	app:fill(BOX, text)
	settle(app)
	expect(caret(app)).to_be("120..120")
	-- On the second visual line: Up moves to the first at the same column.
	app:key("ArrowUp")
	expect(caret(app)).to_be("45..45")
	-- On the first visual line: Up goes to the start of the whole draft.
	app:key("ArrowUp")
	expect(caret(app)).to_be("0..0")
	expect(app:error()).to_be(nil)
end)
