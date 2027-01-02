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

-- The glyph inside an icon button is its one child image node.
local function glyph_box(app: any, sel: string): { number }
	local first = true
	for line in string.gmatch(app:tree(sel), "[^\n]+") do
		if first then
			first = false
		elseif string.find(line, " img ", 1, true) then
			local x, y, w, h = string.match(line, " (%-?%d+),(%-?%d+) (%d+)x(%d+)")
			return { tonumber(x) or -1, tonumber(y) or -1, tonumber(w) or -1, tonumber(h) or -1 }
		end
	end
	return { -1, -1, -1, -1 }
end

local function open_sketch(app: any)
	app:click('role:button "Attach"')
	app:frames(20)
	expect(app:has('role:menuitem "Sketch"')).to_be(true)
	app:click('role:menuitem "Sketch"')
	app:frames(30)
end

-- Whether a node is on screen: a minimized Sketch pad and a folded tray keep
-- their nodes in the tree, marked hidden and laid out 0x0.
local function shown(app: any, sel: string): boolean
	if not app:has(sel) then
		return false
	end
	local first = string.match(app:tree(sel), "[^\n]+") or ""
	return first ~= "" and string.find(first, " hidden", 1, true) == nil and string.find(first, " 0x0", 1, true) == nil
end

local function tool_pressed(app: any, label: string): boolean
	local tree = app:tree(`role:button "{label}"`)
	return string.find(tree, " pressed", 1, true) ~= nil and string.find(tree, "not-pressed", 1, true) == nil
end

local function attach_and_len(app: any): number
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	app:click('role:button "Attach sketch"')
	expect(app:wait("#composer-sketch", { gone = true, timeout_ms = 3000 })).to_be(true)
	app:frames(30)
	local calls = tostring(app:state("calls") or "")
	local last = nil
	for call in string.gmatch(calls, "sketch_save:[^,]+") do
		last = call
	end
	expect(last).never.to_be_nil()
	return tonumber(string.match(last, ":(%d+)$")) or -1
end

-- Two distinct pen dots, then a marquee from the board's empty top-left
-- across both: panning between the dots puts them at different places.
local function two_dots_marquee(app: any)
	open_sketch(app)
	app:click("#composer-sketch-board")
	app:frames(10)
	app:wheel("#composer-sketch-board", { dx = 30, dy = 40 })
	app:frames(10)
	app:click("#composer-sketch-board")
	app:frames(10)
	app:key("v")
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
end

-- Two strokes crossing at the board's drag start: a long rectangle to the
-- actions row and a line up to the toolbar.
local function two_strokes(app: any)
	open_sketch(app)
	app:click('role:button "Rectangle"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(10)
	app:click('role:button "Line"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-toolbar")
	app:frames(20)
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
	-- Its confirm waits for a mark; the toolbar has no zoom controls, and its
	-- top-right corner is the minimize chevron instead of a close button.
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	local toolbar = app:tree("#composer-sketch-toolbar")
	expect(toolbar).never.to_contain("100%")
	expect(app:has('role:button "Zoom in"')).to_be(false)
	expect(app:has('role:button "Zoom out"')).to_be(false)
	expect(app:has('#composer-sketch-toolbar >> role:button "Close"')).to_be(false)
	expect(app:has('#composer-sketch-toolbar >> role:button "Minimize"')).to_be(true)
	local bar_box = box(app, "#composer-sketch-toolbar")
	local minimize_box = box(app, '#composer-sketch-toolbar >> role:button "Minimize"')
	expect(minimize_box[1] + minimize_box[3] > bar_box[1] + bar_box[3] / 2).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("sketch: toolbar and footer controls nest inside the pill's corners", function()
	local app = chat(1000, 1200)
	open_sketch(app)
	local toolbar = box(app, "#composer-sketch-toolbar")
	local actions = box(app, "#composer-sketch-actions")
	local select = box(app, "#composer-sketch-tool-select")
	local minimize = box(app, "#composer-sketch-minimize")
	local attach = box(app, "#composer-sketch-attach")
	-- The 26-point pill's 1-point edge leaves a 25-point inner corner: the
	-- 24-point tool/minimize buttons are full circles inset 13, the 28-point
	-- attach pill is inset 11, so both share the pill's corner centre.
	expect(select[3]).to_be(24)
	expect(select[4]).to_be(24)
	expect(minimize[3]).to_be(24)
	expect(attach[4]).to_be(28)
	expect(math.abs(select[1] - toolbar[1] - 13) <= 1).to_be(true)
	expect(math.abs(select[2] - toolbar[2] - 13) <= 1).to_be(true)
	expect(math.abs(toolbar[1] + toolbar[3] - minimize[1] - minimize[3] - 13) <= 1).to_be(true)
	expect(math.abs(minimize[2] - toolbar[2] - 13) <= 1).to_be(true)
	expect(math.abs(actions[1] + actions[3] - attach[1] - attach[3] - 11) <= 1).to_be(true)
	expect(math.abs(actions[2] + actions[4] - attach[2] - attach[4] - 11) <= 1).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("sketch: every toolbar glyph is centered inside its circular button", function()
	local app = chat(1239, 821)
	open_sketch(app)
	local buttons = {
		"composer-sketch-tool-select",
		"composer-sketch-tool-pen",
		"composer-sketch-tool-line",
		"composer-sketch-tool-rect",
		"composer-sketch-tool-ellipse",
		"composer-sketch-tool-pan",
		"composer-sketch-undo",
		"composer-sketch-redo",
		"composer-sketch-clear",
		"composer-sketch-minimize",
	}
	-- Odd window sizes leave the toolbar's centered row on a half-point, so
	-- check that the glyph and its circular button still share one grid at
	-- odd and even widths alike.
	for _, size in ipairs({ { 1239, 821 }, { 1240, 820 }, { 1241, 821 }, { 1000, 1200 }, { 1239, 821 } }) do
		app:resize(size[1], size[2])
		app:frames(30)
		for _, id in ipairs(buttons) do
			local button = box(app, `#{id}`)
			local glyph = glyph_box(app, `#{id}`)
			expect(button[3]).to_be(24)
			expect(button[4]).to_be(24)
			expect(glyph[3]).to_be(16)
			expect(glyph[4]).to_be(16)
			-- A 16-point glyph in a 24-point circle leaves the same 4-point
			-- inset on all four sides; any asymmetry moves the glyph off centre.
			expect(glyph[1] - button[1]).to_be(4)
			expect(glyph[2] - button[2]).to_be(4)
			expect(button[1] + button[3] - glyph[1] - glyph[3]).to_be(4)
			expect(button[2] + button[4] - glyph[2] - glyph[4]).to_be(4)
		end
	end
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
	-- Draw again, minimize and restore from the chip, then attach: the host
	-- writes the rendered PNG, the composer carries it as Sketch.png, and the
	-- session (chip included) is gone.
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	app:click('role:button "Minimize"')
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(false)
	expect(shown(app, "#composer-pill-sketch")).to_be(true)
	app:click('#composer-pill-sketch')
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(true)
	app:click('role:button "Attach sketch"')
	expect(app:wait("#composer-sketch", { gone = true, timeout_ms = 3000 })).to_be(true)
	app:frames(30)
	expect(app:has("#composer-sketch")).to_be(false)
	expect(shown(app, "#composer-pill-sketch")).to_be(false)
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

test("sketch: minimize hides the pad, leaves the chip beside tasks, and restores drawing and history", function()
	local app = mount("chat_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	app:command("go_s2")
	app:frames(30)
	app:command("child_chats")
	app:command("tasks")
	app:frames(30)
	open_sketch(app)
	app:click('role:button "Line"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	expect(shown(app, "#composer-pill-sketch")).to_be(false)

	app:click('role:button "Minimize"')
	app:frames(30)
	-- The pad is hidden, not unmounted; the Sketch chip joins the waiting
	-- tasks' row and the draft takes focus again.
	expect(shown(app, "#composer-sketch")).to_be(false)
	expect(shown(app, "#composer-pill-sketch")).to_be(true)
	expect(app:has('#composer-pill-sketch >> ~"Sketch"')).to_be(true)
	expect(app:has('role:button "Open Tasks"')).to_be(true)
	local tasks_y = box(app, "#composer-pill-work")[2]
	local sketch_y = box(app, "#composer-pill-sketch")[2]
	expect(math.abs(sketch_y - tasks_y) <= 1).to_be(true)
	local focused = nil
	for _, line in string.split(app:tree(), "\n") do
		if string.find(line, " focused", 1, true) then
			focused = line
			break
		end
	end
	expect(focused).never.to_be_nil()
	expect(focused).to_contain('textbox "Message"')

	-- Its chip restores the pad with the mark and its undo/redo history.
	app:click('role:button "Open Sketch"')
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(true)
	expect(shown(app, "#composer-pill-sketch")).to_be(false)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	app:click('role:button "Undo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	app:click('role:button "Redo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	expect(app:error()).to_be(nil)
end)

test("sketch: Cancel discards the drawing, clears the minimized session and returns focus", function()
	local app = chat(1000, 900)
	open_sketch(app)
	app:click('role:button "Line"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	app:click('role:button "Minimize"')
	app:frames(30)
	expect(shown(app, "#composer-pill-sketch")).to_be(true)
	app:click('role:button "Open Sketch"')
	app:frames(30)
	app:click('role:button "Cancel"')
	app:frames(40)
	expect(app:has("#composer-sketch")).to_be(false)
	expect(shown(app, "#composer-pill-sketch")).to_be(false)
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
	-- The discarded session left nothing behind: a fresh pad starts empty.
	open_sketch(app)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	expect(shown(app, "#composer-pill-sketch")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("sketch: the helper message is gone, and tool shortcuts pick each tool", function()
	local app = chat(1000, 900)
	open_sketch(app)
	expect(app:tree("#composer-sketch-actions")).never.to_contain("Draw with pen or shapes")
	expect(tool_pressed(app, "Draw")).to_be(true)
	expect(tool_pressed(app, "Select")).to_be(false)
	local cases = {
		{ "v", "Select" },
		{ "b", "Draw" },
		{ "l", "Line" },
		{ "r", "Rectangle" },
		{ "e", "Ellipse" },
		{ "o", "Ellipse" },
		{ "h", "Pan" },
		{ "p", "Draw" },
	}
	for _, case in cases do
		app:key(case[1])
		app:frames(10)
		expect(`{case[1]}: {tool_pressed(app, case[2])}`).to_be(`{case[1]}: true`)
	end
	app:key("v")
	app:frames(10)
	expect(tool_pressed(app, "Select")).to_be(true)
	expect(tool_pressed(app, "Draw")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("sketch: tool shortcuts stay out of the composer while Sketch is closed", function()
	local app = chat(1000, 900)
	app:type('role:textbox "Message"', "vbr")
	app:frames(10)
	expect(app:text('role:textbox "Message"')).to_be("vbr")
	app:key("v")
	app:key("r")
	app:key("h")
	app:frames(10)
	expect(app:has("#composer-sketch")).to_be(false)
	expect(app:text('role:textbox "Message"')).to_be("vbr")
	open_sketch(app)
	expect(tool_pressed(app, "Draw")).to_be(true)
	expect(tool_pressed(app, "Select")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("sketch: tool shortcuts leave another field's keys alone", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	app:click('#shell-sidebar >> role:button "Fix the build"')
	app:frames(30)
	open_sketch(app)
	app:key("l")
	app:frames(10)
	expect(tool_pressed(app, "Line")).to_be(true)
	app:command("shell.palette")
	app:frames(30)
	app:type("#palette-search", "v")
	app:key("b")
	app:frames(10)
	expect(app:text("#palette-search")).to_be("v")
	app:key("Escape")
	app:frames(30)
	expect(app:has("#composer-sketch-board")).to_be(true)
	expect(tool_pressed(app, "Line")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("sketch: Select drags a shape and Undo/Redo treat the move as one step", function()
	local app = chat(1000, 900)
	open_sketch(app)
	app:click('role:button "Rectangle"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	app:click('role:button "Select"')
	app:frames(10)
	expect(tool_pressed(app, "Select")).to_be(true)
	-- The drag starts on the rectangle's top-left corner and moves it.
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	-- One Undo puts the shape back, leaving the drawing (not removing it).
	app:click('role:button "Undo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	-- Redo moves it again; two Undos from there remove the shape itself.
	app:click('role:button "Redo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	app:click('role:button "Undo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	app:click('role:button "Undo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	app:click('role:button "Redo"')
	app:click('role:button "Redo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	expect(app:error()).to_be(nil)
end)

test("sketch: Select moves the chosen stroke, and Undo/Redo restore the drawing", function()
	local baseline = chat(1000, 900)
	two_strokes(baseline)
	local before = attach_and_len(baseline)

	local moved = chat(1000, 900)
	two_strokes(moved)
	moved:key("v")
	moved:frames(10)
	moved:drag("#composer-sketch-board", "#composer-sketch-actions")
	moved:frames(20)
	local after = attach_and_len(moved)
	expect(after).never.to_be(before)

	local undone = chat(1000, 900)
	two_strokes(undone)
	undone:key("v")
	undone:frames(10)
	undone:drag("#composer-sketch-board", "#composer-sketch-actions")
	undone:frames(20)
	undone:click('role:button "Undo"')
	undone:frames(10)
	expect(attach_and_len(undone)).to_be(before)

	local redone = chat(1000, 900)
	two_strokes(redone)
	redone:key("v")
	redone:frames(10)
	redone:drag("#composer-sketch-board", "#composer-sketch-actions")
	redone:frames(20)
	redone:click('role:button "Undo"')
	redone:click('role:button "Redo"')
	redone:frames(10)
	expect(attach_and_len(redone)).to_be(after)
end)

test("sketch: the selection box stays on the selected shape across pan", function()
	local app = chat(1000, 900)
	open_sketch(app)
	app:click('role:button "Rectangle"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	app:click('role:button "Select"')
	app:frames(10)
	-- Select the rectangle and leave it selected.
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	expect(app:has("#composer-sketch-selection")).to_be(true)
	local initial = box(app, "#composer-sketch-selection")
	expect(initial[3] > 0 and initial[4] > 0).to_be(true)

	-- An unmodified wheel pans the view; the outline follows the shape.
	app:wheel("#composer-sketch-board", { dx = 24, dy = 30 })
	app:frames(20)
	local panned = box(app, "#composer-sketch-selection")
	expect(math.abs(panned[1] - (initial[1] - 24)) <= 1.5).to_be(true)
	expect(math.abs(panned[2] - (initial[2] - 30)) <= 1.5).to_be(true)
	expect(math.abs(panned[3] - initial[3]) <= 1.5).to_be(true)
	expect(math.abs(panned[4] - initial[4]) <= 1.5).to_be(true)

	-- Moving the wheel again pans the view and moves the outline with it.
	app:wheel("#composer-sketch-board", { dx = -12, dy = -15 })
	app:frames(20)
	local moved = box(app, "#composer-sketch-selection")
	expect(math.abs(moved[1] - (panned[1] + 12)) <= 1.5).to_be(true)
	expect(math.abs(moved[2] - (panned[2] + 15)) <= 1.5).to_be(true)
	expect(math.abs(moved[3] - panned[3]) <= 1.5).to_be(true)
	expect(math.abs(moved[4] - panned[4]) <= 1.5).to_be(true)

	-- Minimizing and restoring from the chip keeps the pan and the selection.
	app:click('role:button "Minimize"')
	app:frames(30)
	app:click('role:button "Open Sketch"')
	app:frames(30)
	local restored = box(app, "#composer-sketch-selection")
	expect(math.abs(restored[1] - moved[1]) <= 1.5).to_be(true)
	expect(math.abs(restored[2] - moved[2]) <= 1.5).to_be(true)
	expect(math.abs(restored[3] - moved[3]) <= 1.5).to_be(true)
	expect(math.abs(restored[4] - moved[4]) <= 1.5).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("sketch: marquee selects several strokes and Select drags them as one step", function()
	local app = chat(1000, 900)
	two_dots_marquee(app)
	expect(shown(app, "#composer-sketch-marquee")).to_be(false)
	expect(shown(app, "#composer-sketch-selection")).to_be(true)
	local before = box(app, "#composer-sketch-selection")
	-- Two dots 30x40 apart: the combined outline is far larger than one dot.
	expect(before[3] >= 30 and before[4] >= 40).to_be(true)

	-- Dragging from the selection box starts on one selected dot and moves both.
	app:drag("#composer-sketch-selection", "#composer-sketch-board")
	app:frames(20)
	local moved = box(app, "#composer-sketch-selection")
	expect(moved[1] ~= before[1] or moved[2] ~= before[2]).to_be(true)
	-- The outline keeps its size: both dots moved together, not just one.
	expect(math.abs(moved[3] - before[3]) <= 1.5).to_be(true)
	expect(math.abs(moved[4] - before[4]) <= 1.5).to_be(true)

	-- One Undo returns the whole group; one Redo moves the whole group again.
	app:click('role:button "Undo"')
	app:frames(10)
	local undone = box(app, "#composer-sketch-selection")
	expect(math.abs(undone[1] - before[1]) <= 1.5).to_be(true)
	expect(math.abs(undone[2] - before[2]) <= 1.5).to_be(true)
	app:click('role:button "Redo"')
	app:frames(10)
	local redone = box(app, "#composer-sketch-selection")
	expect(math.abs(redone[1] - moved[1]) <= 1.5).to_be(true)
	expect(math.abs(redone[2] - moved[2]) <= 1.5).to_be(true)

	-- Clicking empty space clears the selection without removing any mark.
	app:click('role:button "Undo"')
	app:frames(10)
	app:wheel("#composer-sketch-board", { dx = 100 })
	app:frames(10)
	app:click("#composer-sketch-board")
	app:frames(10)
	expect(shown(app, "#composer-sketch-selection")).to_be(false)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	expect(app:error()).to_be(nil)
end)

test("sketch: Backspace deletes the marquee selection as one history step", function()
	local app = chat(1000, 900)
	two_dots_marquee(app)
	local before = box(app, "#composer-sketch-selection")
	expect(before[3] >= 30 and before[4] >= 40).to_be(true)

	app:key("Backspace")
	app:frames(20)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	expect(shown(app, "#composer-sketch-selection")).to_be(false)

	-- One Undo puts both dots back and leaves the cleared selection cleared.
	app:click('role:button "Undo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	expect(shown(app, "#composer-sketch-selection")).to_be(false)

	-- Marquee them again: the combined box proves both came back together.
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	local restored = box(app, "#composer-sketch-selection")
	expect(math.abs(restored[1] - before[1]) <= 1.5).to_be(true)
	expect(math.abs(restored[3] - before[3]) <= 1.5).to_be(true)
	expect(math.abs(restored[4] - before[4]) <= 1.5).to_be(true)

	-- Redo deletes the group again and drops the now-stale selection.
	app:click('role:button "Redo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	expect(shown(app, "#composer-sketch-selection")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("sketch: Delete is scoped to the open pad, not closed Sketch or the draft", function()
	local app = chat(1000, 900)
	-- With Sketch closed, Backspace edits the composer draft as usual.
	app:type('role:textbox "Message"', "ab")
	app:frames(10)
	app:key("Backspace")
	app:frames(10)
	expect(app:text('role:textbox "Message"')).to_be("a")

	open_sketch(app)
	app:click("#composer-sketch-board")
	app:frames(10)
	app:key("v")
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	expect(shown(app, "#composer-sketch-selection")).to_be(true)

	-- Minimized, the keys belong to the focused draft, not the sketch behind it.
	app:click('role:button "Minimize"')
	app:frames(30)
	app:key("Backspace")
	app:frames(10)
	expect(app:text('role:textbox "Message"')).to_be("")
	app:key("Delete")
	app:frames(10)
	expect(app:text('role:textbox "Message"')).to_be("")
	app:click('role:button "Open Sketch"')
	app:frames(30)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")

	-- Restored and focused, Delete removes the selected mark and clears it.
	app:key("Delete")
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	expect(shown(app, "#composer-sketch-selection")).to_be(false)
	app:click('role:button "Undo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	expect(app:error()).to_be(nil)
end)

test("sketch: Backspace and Delete leave another focused field alone", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	app:click('#shell-sidebar >> role:button "Fix the build"')
	app:frames(30)
	open_sketch(app)
	app:click("#composer-sketch-board")
	app:frames(10)
	app:key("v")
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	expect(shown(app, "#composer-sketch-selection")).to_be(true)

	app:command("shell.palette")
	app:frames(30)
	app:type("#palette-search", "ab")
	app:frames(10)
	app:key("Left")
	app:key("Delete")
	app:frames(10)
	expect(app:text("#palette-search")).to_be("a")
	app:key("Backspace")
	app:frames(10)
	expect(app:text("#palette-search")).to_be("")

	-- Escape returns to the pad, with its mark and selection intact.
	app:key("Escape")
	app:frames(30)
	expect(app:has("#composer-sketch-board")).to_be(true)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	expect(shown(app, "#composer-sketch-selection")).to_be(true)
	app:click("#composer-sketch-board")
	app:frames(10)
	app:key("Delete")
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	expect(app:error()).to_be(nil)
end)

test("sketch: a minimized sketch belongs to its chat across switches, keeping chip, drawing, view and history", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 900)
	app:frames(30)
	app:command("go_s1")
	app:frames(40)
	open_sketch(app)
	app:click('role:button "Rectangle"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	-- Select and move the rectangle once, then pan the view: the selection
	-- outline's box records both the moved shape and the view.
	app:click('role:button "Select"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	expect(app:has("#composer-sketch-selection")).to_be(true)
	app:wheel("#composer-sketch-board", { dx = 24, dy = 30 })
	app:frames(20)
	local before = box(app, "#composer-sketch-selection")
	expect(before[3] > 0 and before[4] > 0).to_be(true)

	app:click('role:button "Minimize"')
	app:frames(30)
	expect(shown(app, "#composer-pill-sketch")).to_be(true)

	-- Another chat has no sketch: neither its pad nor its chip.
	app:command("go_s2")
	app:frames(30)
	expect(app:has("#composer-sketch")).to_be(false)
	expect(shown(app, "#composer-pill-sketch")).to_be(false)

	-- Back on s1 its minimized session is still there; restoring brings back
	-- the moved selection, panned view and undo/redo history intact.
	app:command("go_s1")
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(false)
	expect(shown(app, "#composer-pill-sketch")).to_be(true)
	app:click('#composer-pill-sketch')
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(true)
	expect(shown(app, "#composer-pill-sketch")).to_be(false)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	local after = box(app, "#composer-sketch-selection")
	expect(math.abs(after[1] - before[1]) <= 1.5).to_be(true)
	expect(math.abs(after[2] - before[2]) <= 1.5).to_be(true)
	expect(math.abs(after[3] - before[3]) <= 1.5).to_be(true)
	expect(math.abs(after[4] - before[4]) <= 1.5).to_be(true)
	-- One Undo takes back the move but leaves the shape; Redo puts it back.
	app:click('role:button "Undo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	app:click('role:button "Redo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	-- Two Undos remove the shape itself, and two Redos restore it.
	app:click('role:button "Undo"')
	app:click('role:button "Undo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	app:click('role:button "Redo"')
	app:click('role:button "Redo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	expect(app:error()).to_be(nil)
end)

test("sketch: open pads and minimized chips follow each chat, with no drawing carried across", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 900)
	app:frames(30)
	app:command("go_s1")
	app:frames(40)
	open_sketch(app)
	app:click('role:button "Line"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	expect(tool_pressed(app, "Line")).to_be(true)

	-- Moving to s2 while s1's pad is open shows no s1 pad, chip or drawing.
	app:command("go_s2")
	app:frames(30)
	expect(app:has("#composer-sketch")).to_be(false)
	expect(app:has("#composer-sketch-board")).to_be(false)
	expect(shown(app, "#composer-pill-sketch")).to_be(false)

	-- s2's own pad starts empty and on the default tool.
	open_sketch(app)
	expect(shown(app, "#composer-sketch")).to_be(true)
	expect(tool_pressed(app, "Draw")).to_be(true)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	app:click('role:button "Ellipse"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	expect(tool_pressed(app, "Ellipse")).to_be(true)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")

	-- Back on s1: its open pad, line tool and drawing are as left.
	app:command("go_s1")
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(true)
	expect(shown(app, "#composer-pill-sketch")).to_be(false)
	expect(tool_pressed(app, "Line")).to_be(true)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")

	-- Minimize s2's pad (not s1's): its chip is s2's alone.
	app:command("go_s2")
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(true)
	expect(tool_pressed(app, "Ellipse")).to_be(true)
	app:click('role:button "Minimize"')
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(false)
	expect(shown(app, "#composer-pill-sketch")).to_be(true)
	app:command("go_s1")
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(true)
	expect(shown(app, "#composer-pill-sketch")).to_be(false)
	expect(tool_pressed(app, "Line")).to_be(true)
	app:command("go_s2")
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(false)
	expect(shown(app, "#composer-pill-sketch")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("sketch: a minimized sketch belongs to its chat, not the next one", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 900)
	app:frames(30)
	app:command("go_s1")
	app:frames(30)
	open_sketch(app)
	app:click('role:button "Line"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	app:click('role:button "Minimize"')
	app:frames(30)
	expect(shown(app, "#composer-pill-sketch")).to_be(true)

	app:command("go_s2")
	app:frames(30)
	expect(shown(app, "#composer-pill-sketch")).to_be(false)
	expect(shown(app, "#composer-sketch")).to_be(false)

	app:command("go_s1")
	app:frames(30)
	expect(shown(app, "#composer-pill-sketch")).to_be(true)
	app:click('role:button "Open Sketch"')
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(true)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	app:click('role:button "Undo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	app:click('role:button "Redo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	expect(app:error()).to_be(nil)
end)

test("sketch: an open sketch is hidden in another chat and each chat draws its own", function()
	local app = mount("chat_fixture.luau")
	app:resize(1000, 900)
	app:frames(30)
	app:command("go_s1")
	app:frames(30)
	open_sketch(app)
	app:click('role:button "Rectangle"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	-- Give s1 its own view and selection.
	app:click('role:button "Select"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	app:wheel("#composer-sketch-board", { dx = 24, dy = 30 })
	app:frames(20)
	local s1_first = box(app, "#composer-sketch-selection")

	-- s2 has no sketch of its own: no pad, no chip.
	app:command("go_s2")
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(false)
	expect(shown(app, "#composer-pill-sketch")).to_be(false)

	-- Opening Sketch in s2 starts empty, not with s1's drawing or history.
	open_sketch(app)
	expect(shown(app, "#composer-sketch")).to_be(true)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	app:click('role:button "Ellipse"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-toolbar")
	app:frames(20)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	expect(shown(app, "#composer-pill-sketch")).to_be(false)
	-- s2's one shape can be undone to empty without touching s1.
	app:click('role:button "Undo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).to_contain("disabled")
	app:click('role:button "Redo"')
	app:frames(10)

	-- Back in s1: its open pad, selection, view, and history are intact.
	app:command("go_s1")
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(true)
	expect(shown(app, "#composer-pill-sketch")).to_be(false)
	local s1_again = box(app, "#composer-sketch-selection")
	expect(math.abs(s1_again[1] - s1_first[1]) <= 1.5).to_be(true)
	expect(math.abs(s1_again[2] - s1_first[2]) <= 1.5).to_be(true)
	expect(math.abs(s1_again[3] - s1_first[3]) <= 1.5).to_be(true)
	expect(math.abs(s1_again[4] - s1_first[4]) <= 1.5).to_be(true)
	-- s1 still has its rectangle; one Undo moves it back (leaving it drawn).
	app:click('role:button "Undo"')
	app:frames(10)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")

	-- And s2's sketch is still its own open pad with its ellipse.
	app:command("go_s2")
	app:frames(30)
	expect(shown(app, "#composer-sketch")).to_be(true)
	expect(app:tree('role:button "Attach sketch"')).never.to_contain("disabled")
	expect(app:error()).to_be(nil)
end)

test("sketch: middle-button pan applies the host's cumulative delta and restores the cursor", function()
	local app = chat(1000, 900)
	open_sketch(app)
	app:click('role:button "Rectangle"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	app:click('role:button "Select"')
	app:frames(10)
	app:drag("#composer-sketch-board", "#composer-sketch-actions")
	app:frames(20)
	local initial = box(app, "#composer-sketch-selection")
	expect(initial[3] > 0 and initial[4] > 0).to_be(true)
	expect(app:state("composer_sketch_cursor")).to_be("default")

	-- The host's sketch.pan signal carries cumulative offsets from the drag's
	-- start; the pad pans against its starting view without compounding them.
	app:set_state("sketch.pan", { active = true, dx = 0, dy = 0 })
	app:frames(5)
	expect(app:state("composer_sketch_cursor")).to_be("grabbing")
	app:set_state("sketch.pan", { active = true, dx = 24, dy = 30 })
	app:frames(10)
	local panned = box(app, "#composer-sketch-selection")
	expect(math.abs(panned[1] - (initial[1] + 24)) <= 1.5).to_be(true)
	expect(math.abs(panned[2] - (initial[2] + 30)) <= 1.5).to_be(true)
	expect(math.abs(panned[3] - initial[3]) <= 1.5).to_be(true)
	expect(math.abs(panned[4] - initial[4]) <= 1.5).to_be(true)

	-- Ending at the last offset keeps the view there and restores the cursor.
	app:set_state("sketch.pan", { active = false, dx = 24, dy = 30 })
	app:frames(10)
	expect(app:state("composer_sketch_cursor")).to_be("default")
	local ended = box(app, "#composer-sketch-selection")
	expect(math.abs(ended[1] - panned[1]) <= 1.5).to_be(true)
	expect(math.abs(ended[2] - panned[2]) <= 1.5).to_be(true)

	-- A second drag starts from wherever the view was left.
	app:set_state("sketch.pan", { active = true, dx = 0, dy = 0 })
	app:frames(5)
	app:set_state("sketch.pan", { active = true, dx = -10, dy = 8 })
	app:frames(10)
	local again = box(app, "#composer-sketch-selection")
	expect(math.abs(again[1] - (ended[1] - 10)) <= 1.5).to_be(true)
	expect(math.abs(again[2] - (ended[2] + 8)) <= 1.5).to_be(true)

	-- Closing mid-drag resets the shared signal.
	app:click('role:button "Cancel"')
	app:frames(40)
	expect(app:has("#composer-sketch")).to_be(false)
	expect(app:state("sketch.pan")).to_be(nil)
	expect(app:state("composer_sketch_cursor")).to_be("crosshair")
	expect(app:error()).to_be(nil)
end)
