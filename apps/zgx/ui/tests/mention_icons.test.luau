-- Bot and subbot mentions wear their own avatars in the composer: an inline
-- chip in the draft and a row of the `@` picker's Bots section. File
-- mentions keep their file icons. On the chat page (ui/chat_fixture.luau).

local BOX = 'role:textbox "Message"'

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

local function pick(app: any, query: string)
	app:type(BOX, query)
	settle(app)
	app:key("Enter")
	settle(app)
end

local function icon_src(atom: any): string
	local style = atom and atom.style
	local icon = type(style) == "table" and style.icon
	return if type(icon) == "table" and type(icon.src) == "string" then icon.src else ""
end

test("composer mention chips for a bot and its subbot draw their own avatar, not a file icon", function()
	local app = chat()
	pick(app, "@ada")
	pick(app, "@ada:ada-s")
	local atoms = app:state("chat.composer.atoms") or {}
	expect(#atoms).to_be(2)
	for _, atom in atoms do
		expect(atom.data and atom.data.kind).never.to_be("file")
		expect(atom.data and atom.data.file_icon).to_be_nil()
		expect(icon_src(atom)).never.to_contain("assets/icons/files/")
	end
	-- Each identity has an avatar of its own, so the bot and the subbot are
	-- not both the same fallback glyph.
	expect(icon_src(atoms[1])).never.to_be(icon_src(atoms[2]))
	expect(icon_src(atoms[1])).never.to_be("")
	expect(icon_src(atoms[2])).never.to_be("")
	expect(app:error()).to_be_nil()
end)

test("the `@` picker's Bots rows draw each bot and subbot's avatar, not the generic robot icon", function()
	local app = chat()
	app:type(BOX, "@")
	settle(app)
	app:click('role:tab "Bots"')
	settle(app)
	local tree = app:tree("#mention-launcher")
	expect(tree).to_contain('option "@ada"')
	expect(tree).to_contain('option "@ada:ada-s-reviewer"')
	expect(app:has('#mention-1 >> .mention-avatar')).to_be(true)
	expect(app:has('#mention-2 >> .mention-avatar')).to_be(true)
	expect(app:count("#mention-launcher >> .mention-avatar")).to_be(2)
	expect(app:error()).to_be_nil()
end)

test("file mentions in the composer still draw their file icons", function()
	local app = chat()
	pick(app, "@chat.r")
	local atoms = app:state("chat.composer.atoms") or {}
	expect(#atoms).to_be(1)
	expect(atoms[1].data and atoms[1].data.kind).to_be("file")
	expect(atoms[1].data and atoms[1].data.file_icon).to_be("chat.rs")
	expect(icon_src(atoms[1])).to_contain("assets/icons/files/")
	expect(app:error()).to_be_nil()
end)
