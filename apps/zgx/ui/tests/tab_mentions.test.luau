-- A browser tab open in the inline browser is a mention: `@` lists it under
-- Tabs (its page title, else the title it was opened with, else its host,
-- with its host or address under it), picking it makes a chip, and the sent
-- message carries `[title](zeron-browser-tab:<page id>[?url=<encoded>])` —
-- the tab id and address the `browser` tool accepts. On the chat page
-- (ui/chat_fixture.luau).

local BOX = 'role:textbox "Message"'

local function settle(app: any)
	app:frames(30)
end

local function chat(): any
	local app = mount("chat_fixture.luau")
	app:resize(1000, 800)
	app:command("go_z1")
	settle(app)
	return app
end

test("an open browser tab is listed under `@`'s Tabs, picks as a chip, and goes as its browser-tab link", function()
	local app = chat()
	app:command("panel_tabs")
	settle(app)
	local tab = nil
	for _, t in ((app:state("panel_sessions") :: any) or {})["chat:z1"].tabs do
		if t.kind == "browser" then
			tab = t
		end
	end
	expect(tab).never.to_be(nil)
	app:type(BOX, "@")
	settle(app)
	app:click('role:tab "Tabs"')
	settle(app)
	local tree = app:tree("#mention-launcher")
	expect(tree).to_contain('option "example.com"')
	expect(tree).to_contain("https://example.com")
	app:key("Enter")
	settle(app)
	local atoms = (app:state("chat.composer.atoms") :: any) or {}
	expect(#atoms).to_be(1)
	expect(atoms[1].data and atoms[1].data.kind).to_be("tab")
	local icon = atoms[1].style and atoms[1].style.icon
	expect(type(icon) == "table" and icon.src or "").to_contain("assets/icons/ui/global.svg")
	app:key("Enter")
	settle(app)
	expect(app:wait('~"example.com"', { timeout_ms = 2000 })).to_be(true)
	local link = `[example.com](zeron-browser-tab:panel-browser-{tab.id}?url=https%3A%2F%2Fexample.com)`
	expect(app:state("calls")).to_contain(link)
	expect(app:error()).to_be(nil)
end)

test("tabs are told apart by title and host; what's typed narrows them; a tab with no title names its host", function()
	local app = chat()
	app:set_state("panel_sessions", {
		["chat:z1"] = {
			tabs = {
				{ id = "tab1", kind = "browser", url = "https://docs.example.test/guide", web = "panel-browser-tab1", title = "Guide" },
				{ id = "tab2", kind = "browser", url = "https://news.example.test/" },
			},
			active = "tab1",
			visited = { "tab1", "tab2" },
		},
	})
	settle(app)
	app:type(BOX, "@")
	settle(app)
	app:click('role:tab "Tabs"')
	settle(app)
	local tree = app:tree("#mention-launcher")
	expect(tree).to_contain('option "Guide"')
	expect(tree).to_contain("docs.example.test")
	expect(tree).to_contain('option "news.example.test"')
	expect(tree).to_contain("https://news.example.test/")
	app:type(BOX, "news")
	settle(app)
	tree = app:tree("#mention-launcher")
	expect(tree).to_contain('option "news.example.test"')
	expect(tree).never.to_contain('option "Guide"')
	app:key("Enter")
	settle(app)
	app:key("Enter")
	settle(app)
	expect(app:wait('~"news.example.test"', { timeout_ms = 2000 })).to_be(true)
	expect(app:state("calls")).to_contain(
		"[news.example.test](zeron-browser-tab:panel-browser-tab2?url=https%3A%2F%2Fnews.example.test%2F)"
	)
	-- The chip in a message brings its tab to the front.
	expect(((app:state("panel_sessions") :: any) or {})["chat:z1"].active).to_be("tab1")
	app:click('role:link "news.example.test"')
	settle(app)
	expect(app:state("calls")).to_contain("focus_browser:z1:panel-browser-tab2")
	expect(((app:state("panel_sessions") :: any) or {})["chat:z1"].active).to_be("tab2")
	expect(app:error()).to_be(nil)
end)
