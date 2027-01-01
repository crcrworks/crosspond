-- A browser-tab mention's link (screens/chat/tab_links, the proto's
-- tab_mentions.rs): `[title](zeron-browser-tab:<tab id>[?url=<encoded>])`,
-- plain tab ids, the title on one line with its markup escaped, the address
-- percent-encoded; only the canonical spelling parses back.

local TabLinks = require("../screens/chat/tab_links")

test("a tab link round-trips its id, title and address, and encodes the address", function()
	local link = TabLinks.link("panel-browser-tab7", "Example  Domain\nDocs", "https://example.com/a b?x=1&y=2#top")
	expect(link).to_be(
		"[Example Domain Docs](zeron-browser-tab:panel-browser-tab7?url=https%3A%2F%2Fexample.com%2Fa%20b%3Fx%3D1%26y%3D2%23top)"
	)
	local parsed = TabLinks.parse(string.match(link, "%((.-)%)$") :: string)
	expect(parsed).never.to_be_nil()
	expect((parsed :: any).id).to_be("panel-browser-tab7")
	expect((parsed :: any).url).to_be("https://example.com/a b?x=1&y=2#top")
	expect(TabLinks.link("tab-2", "", nil)).to_be("[Browser tab](zeron-browser-tab:tab-2)")
	local bare = TabLinks.parse("zeron-browser-tab:tab-2")
	expect(bare and bare.id).to_be("tab-2")
	expect(bare and bare.url).to_be_nil()
end)

test("only a plain tab id and a canonical address make a link", function()
	expect(TabLinks.link("../x", "Title", nil)).to_be_nil()
	expect(TabLinks.link("", "Title", nil)).to_be_nil()
	expect(TabLinks.parse("zeron-browser-tab:a/b")).to_be_nil()
	expect(TabLinks.parse("zeron-browser-tab:tab-1?url=bad%ZZ")).to_be_nil()
	expect(TabLinks.parse("zeron-browser-tab:tab-1?url=https%3a%2f%2fexample.com%2f")).to_be_nil()
	expect(TabLinks.parse("zeron-chat:tab-1")).to_be_nil()
	-- Control characters are not an address; the tab is still named by its id.
	expect(TabLinks.link("tab-1", "Title", "bad\nurl")).to_be("[Title](zeron-browser-tab:tab-1)")
end)
