-- The composer's sketch pad: + offers Sketch beside Attach files, opening it
-- grows the pill into a drawing surface without moving a new chat's top
-- where there is room, its tools and history draw, and confirming attaches a
-- PNG of what was drawn.
local function chat(w: number, h: number): any
	local app = mount("chat_fixture.luau")
	app:resize(w, h)
	app:frames(30)
	app:command("go_home")
	app:frames(60)
	return app
end

local function box(app: any, sel: string): { number }
	local first = string.match(app:tree(sel), "[^\n]+") or ""
	local x, y, w, h = string.match(first, " (%-?%d+),(%-?%d+) (%d+)x(%d+)")
	return { tonumber(x) or -1, tonumber(y) or -1, tonumber(w) or -1, tonumber(h) or -1 }
end

local function open_sketch(app: any)
	app:click('role:button "Attach"')
	app:frames(20)
	expect(app:has('role:menuitem "Sketch"')).to_be(true)
	app:click('role:menuitem "Sketch"')
	app:frames(30)
end

test("sketch: + offers Sketch, opening it grows the pill and keeps a roomy new chat's top", function()
	local app = chat(1000, 1200)
	local before = box(app, "#chat-composer")
	open_sketch(app)
	expect(app:has("#composer-sketch-board")).to_be(true)
	expect(app:has("#composer-sketch-toolbar")).to_be(true)
	expect(app:has("#composer-sketch-actions")).to_be(true)
	local after = box(app, "#chat-composer")
	expect(after[4] >= 440).to_be(true)
	expect(math.abs(after[2] - before[2]) <= 1).to_be(true)
	-- Its confirm waits for a mark, and zoom steps about the middle.
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	expect(app:tree("#composer-sketch-toolbar")).to_contain("100%")
	app:click('role:button "Zoom in"')
	app:frames(10)
	expect(app:tree("#composer-sketch-toolbar")).to_contain("125%")
	app:click('role:button "Zoom out"')
	app:frames(10)
	expect(app:tree("#composer-sketch-toolbar")).to_contain("100%")
	expect(app:error()).to_be(nil)
end)

test("sketch: drawing, undo/redo/clear, and attaching the sketch as an image chip", function()
	local app = chat(1000, 900)
	open_sketch(app)
	app:click('role:button "Rectangle"')
	app:frames(10)
	-- Drag from the board's middle down to the attach row: the press starts
	-- on the board and the pointer moves past a click's threshold.
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	-- Undo takes the mark off and redo puts it back; clear empties it again.
	app:click('role:button "Undo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	app:click('role:button "Redo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	app:click('role:button "Clear"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	-- Draw again and attach: the host writes the rendered PNG, the composer
	-- carries it as an image named Sketch.png.
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	app:click('role:button "Attach sketch"')
	expect(app:wait("#composer-sketch", { gone = true, timeout_ms = 3000 })).to_be(true)
	app:frames(30)
	expect(app:has("#composer-sketch")).to_be(false)
	expect(app:has('#chat-composer >> "Sketch.png"')).to_be(true)
	local calls = tostring(app:state("calls") or "")
	expect(calls).to_contain("sketch_save:iVBORw0KGgo")
	expect(app:error()).to_be(nil)
end)

test("sketch: Escape cancels without attaching, and the draft takes focus again", function()
	local app = chat(1000, 900)
	open_sketch(app)
	app:click('role:button "Line"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	app:key("Escape")
	app:frames(40)
	expect(app:has("#composer-sketch")).to_be(false)
	expect(app:has('#chat-composer >> "Sketch.png"')).to_be(false)
	local focused = nil
	for _, line in string.split(app:tree(), "\n") do
		if string.find(line, " focused", 1, true) then
			focused = line
			break
		end
	end
	expect(focused).never.to_be_nil()
	expect(focused).to_contain('textbox "Message"')
	expect(app:error()).to_be(nil)
end)
