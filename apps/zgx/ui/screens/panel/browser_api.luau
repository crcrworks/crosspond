-- A browser tab's host side, behind one module so tests can stand in for it
-- (ui/panel_fixture.luau): zgx's web page and its view, opening a page in
-- the system's browser, and what an address typed becomes (the shipping
-- app's rules, crates/ui/src/browser/model.rs `normalize_address`).
--
--   api.web(id, options?)       zgx's page for `id` (ui.web): the host keeps it
--                               by id, history and all, across reloads
--   api.view(props)             zgx's web view (ui.webview)
--   api.open_externally(url)    the page in the default browser
--   api.normalize(text)         the address a typed text means, or nil and why
--                               (a message key: `ui.t(why)` says it)
--   api.resolve(text, engine)   the address typed text goes to: `normalize`'s, or a
--                               search on `engine` (`…?q=%s`) for words; nil and why
--                               for a refused address; third, whether it searched
--   api.search_url(words, engine)  the search's address
--   api.tabs()                    every bot browser tab this window holds,
--                                 with the task/thread each belongs to
--                                 (the engine's `BrowserTabs`, issue #535):
--                                 never opens or starts one
--   api.tabs_after(on_rows, on_failure)  `api.tabs` with its answer's
--                                 handlers attached; false when there was no
--                                 promise to attach them to
--   api.close_tab(row, on_closed)  the person ends one of the bots' tabs: the
--                                 call a bot's own `close` makes
--                                 (`Browser {action = "close"}`), asked of
--                                 the app's registry; the page goes, and the
--                                 bot's next call on that tab is told there
--                                 is no such tab
--   api.allowed(url)            an http(s) address with a host and no credentials
--   api.host_of(url)            its host, for a title with none
--   api.changed(web, url)       the page navigated, or its DOM moved on: the
--                               host retires the refs it handed out, and reads
--                               where it went from `url`
--   api.taken_over(web, on)     the person has the page, or lets it go
--   api.shown(web, on)          the tab shows in the panel, or was switched
--                               away from (the host's `browser.*` actions,
--                               src/browser.rs; a bot's tab, issue #472)
--   api.followed(web)           the panel follows a page it made (a person's
--                               tab too): the host's registry tracks it, so a
--                               chat's `browser` can list and act on it (#1040)
--   api.unfollowed(web)         the person closed that tab: the host forgets it

local M = {}

function M.web(id: string, options: any?): any
	if options then
		return (ui :: any).web(id, options)
	end
	return (ui :: any).web(id)
end

function M.view(props: any): Node
	return (ui :: any).webview(props)
end

function M.open_externally(url: string)
	if M.allowed(url) then
		ui.invoke("open_url", url)
	end
end

local LOCAL_FILE = "panel.browser_api.local_file"

-- A filesystem path or `file:` URL typed as an address (the shipping app's
-- #962: left to a URL parser, `/Users/me/page.html` became a website).
local function local_file(text: string): boolean
	local drive = string.match(text, "^%a:[/\\]") ~= nil
	return (string.sub(text, 1, 1) == "/" and string.sub(text, 1, 2) ~= "//")
		or string.sub(text, 1, 1) == "\\"
		or text == "~"
		or string.sub(text, 1, 2) == "~/"
		or string.sub(text, 1, 2) == "./"
		or string.sub(text, 1, 3) == "../"
		or drive
end

local function loopback(host: string): boolean
	if host == "localhost" or string.match(host, "%.localhost$") then
		return true
	end
	if string.match(host, "^127%.%d+%.%d+%.%d+$") then
		return true
	end
	return host == "::1" or host == "0:0:0:0:0:0:0:1"
end

-- The authority of `rest` (what follows `scheme://`): up to its path, query
-- or fragment; and its host and port.
local function authority(rest: string): (string, string?, string?)
	local auth = string.match(rest, "^([^/?#]*)") or ""
	local host = string.match(auth, "^%[([^%]]+)%]") or string.match(auth, "^([^:]*)")
	local port = string.match(auth, "%]:(%d+)$") or (if string.match(auth, "^%[") then nil else string.match(auth, ":(%d+)$"))
	return auth, host, port
end

function M.normalize(input: string): (string?, string?)
	local text = string.match(input, "^%s*(.-)%s*$") or ""
	if text == "" then
		return nil, "panel.browser_api.empty"
	end
	if string.find(text, "%c") then
		return nil, "panel.browser_api.invalid_characters"
	end
	if local_file(text) then
		return nil, LOCAL_FILE
	end
	-- A bare host:port looks like a URI scheme to a parser: only a numeric
	-- port is read that way.
	local head = string.match(text, "^([^/?#]*)") or text
	local host_port = string.match(head, ":(%d+)$") ~= nil
	local explicit = string.find(text, "://", 1, true) ~= nil
		or (string.find(text, ":", 1, true) ~= nil and not host_port and string.sub(text, 1, 1) ~= "[")
	local url = if explicit then text else `https://{text}`
	local scheme, rest = string.match(url, "^(%a[%w+.-]*)://(.*)$")
	if not scheme or not rest then
		return nil, "panel.browser_api.invalid"
	end
	scheme = string.lower(scheme)
	if scheme ~= "http" and scheme ~= "https" then
		return nil, "panel.browser_api.scheme"
	end
	local auth, host, port = authority(rest)
	if string.find(auth, "@", 1, true) then
		return nil, "panel.browser_api.credentials"
	end
	if not host or host == "" or string.find(host, "%s") then
		return nil, "panel.browser_api.invalid"
	end
	host = string.lower(host)
	if not explicit and loopback(host) then
		scheme = "http"
	end
	local path = string.sub(rest, #auth + 1)
	if path == "" or string.sub(path, 1, 1) ~= "/" then
		path = `/{path}`
	end
	local shown_host = if string.find(host, ":", 1, true) then `[{host}]` else host
	return `{scheme}://{shown_host}{if port then `:{port}` else ""}{path}`, nil
end

-- What typed text should go to: an address (as `normalize` makes it), or a
-- search when it doesn't read as one (words with spaces, a single word with
-- no dot, port or scheme: "react hooks", "zeron"), on `engine` (its address
-- with `%s` where the words go). An address `normalize` refuses for being
-- a file, credentials or another scheme stays refused, as there's no
-- search a path or a `javascript:` should become.
local KEEP_REFUSED = {
	[LOCAL_FILE] = true,
	["panel.browser_api.credentials"] = true,
	["panel.browser_api.scheme"] = true,
	["panel.browser_api.invalid_characters"] = true,
	["panel.browser_api.empty"] = true,
}

local function percent_encode(text: string): string
	return (string.gsub(text, "[^%w%-%._~]", function(c: string): string
		if c == " " then
			return "+"
		end
		return string.format("%%%02X", string.byte(c))
	end))
end

function M.search_url(words: string, engine: string): string
	local q = percent_encode(string.match(words, "^%s*(.-)%s*$") or words)
	return (string.gsub(engine, "%%s", function(): string
		return q
	end))
end

local function reads_as_address(text: string): boolean
	if string.find(text, "%s") then
		return false
	end
	if string.find(text, "://", 1, true) then
		return true
	end
	local head = string.match(text, "^([^/?#]*)") or text
	-- A host with a port, a bracketed IP, a dot inside it, or a loopback
	-- name.
	if string.match(head, ":%d+$") or string.sub(head, 1, 1) == "[" or string.match(head, "^[^.]+%.[^.]") then
		return true
	end
	local host = string.lower(string.match(head, "^([^:]*)") or head)
	return host == "localhost" or string.match(host, "%.localhost$") ~= nil
end

function M.resolve(input: string, engine: string?): (string?, string?, boolean?)
	local text = string.match(input, "^%s*(.-)%s*$") or ""
	local url, err = M.normalize(text)
	if url and reads_as_address(text) then
		return url, nil, false
	end
	if err and KEEP_REFUSED[err] then
		return nil, err, nil
	end
	if not engine or engine == "" then
		return url, err, false
	end
	return M.search_url(text, engine), nil, true
end

-- One host action, one-way (nothing waits on it): the module's own door, so
-- a fixture can stand in for the host (`ui.fake_host`).
function M.host_call(name: string, arg: any)
	local called = ui.call(name, arg)
	if type(called) == "table" and called.after then
		called:after(function() end, function() end)
	end
end

-- The host's own (src/browser.rs): a bot's page's refs, and who may act on
-- it. Where the navigation went goes with it, so the host reads the tab's
-- address from the event rather than from a page state that may still be a
-- frame behind (issue #534).
function M.changed(web: string, url: string?)
	if web ~= "" then
		M.host_call("browser.changed", { web = web, url = url or "" })
	end
end

function M.taken_over(web: string, on: boolean)
	if web ~= "" then
		M.host_call("browser.takeover", { web = web, on = on })
	end
end

function M.shown(web: string, on: boolean)
	if web ~= "" then
		M.host_call("browser.shown", { web = web, shown = on })
	end
end

function M.followed(web: string)
	if web ~= "" then
		M.host_call("browser.follow", { web = web })
	end
end

function M.unfollowed(web: string)
	if web ~= "" then
		M.host_call("browser.unfollow", { web = web })
	end
end

-- Every bot browser tab this window holds (issue #535), as the engine's
-- `BrowserTabs` answers it: each row is `{ id, web, owner, title, chat,
-- isTask, url, pageTitle, loading, takenOver, visible }`. Reading the list
-- never opens a tab.
function M.tabs(): any
	return ui.call("BrowserTabs", {})
end

-- The list, with `on_rows`/`on_failure` attached; false when there was no
-- promise to attach them to. A host with no `BrowserTabs` handler throws
-- from `ui.call` itself (issue #541), so the call is what is guarded.
-- What a real call hands back is a promise **userdata** (`PromiseUd`,
-- zgx-script's calls.rs), never a table: judging its shape here read a
-- working read as a missing handler, and the list showed its error state
-- over a fine engine (issue #549).
function M.tabs_after(on_rows: (any) -> (), on_failure: ((any) -> ())?): boolean
	local ok, pending = pcall(M.tabs)
	if not ok or pending == nil then
		return false
	end
	local attached = pcall(function()
		pending:after(on_rows, on_failure)
	end)
	return attached
end

-- One of the bots' tabs ended by the person (the Browser start page's ×):
-- the same call a bot's own `close` makes — `Browser {action = "close"}`,
-- through the engine's door to the app's registry (`browser.call`) — so
-- there is one close path, not a person's and a bot's. The tab's page ends
-- with it, and the bot's next call naming that tab is answered
-- `BrowserError::NoSuchTab`: how it learns the person closed it.
--
-- `on_closed` runs once the registry answered (an answer either way: the
-- list asks again, and a close the host refused leaves its row). False when
-- there was no call to make (a row with no owner or no id).
function M.close_tab(row: any, on_closed: (() -> ())?): boolean
	local owner = if type(row) == "table" and type(row.owner) == "string" then row.owner else ""
	local tab = if type(row) == "table" and row.id ~= nil then tostring(row.id) else ""
	if owner == "" or tab == "" then
		return false
	end
	-- (A host with no `browser.call` handler throws from `ui.call` itself, as
	-- `BrowserTabs` does (issue #541); the promise's shape says nothing.
	-- Issue #549.)
	local ok, pending = pcall(function()
		return ui.call("browser.call", { owner = owner, action = "close", tab = tab })
	end)
	if not ok or pending == nil then
		return false
	end
	if on_closed then
		pcall(function()
			pending:after(function()
				on_closed()
			end, function()
				on_closed()
			end)
		end)
	end
	return true
end

function M.allowed(url: string): boolean
	local scheme, rest = string.match(url, "^(%a[%w+.-]*)://(.*)$")
	if not scheme or not rest then
		return false
	end
	scheme = string.lower(scheme)
	if scheme ~= "http" and scheme ~= "https" then
		return false
	end
	local auth, host = authority(rest)
	return host ~= nil and host ~= "" and string.find(auth, "@", 1, true) == nil
end

function M.host_of(url: string?): string?
	if not url then
		return nil
	end
	local rest = string.match(url, "^%a[%w+.-]*://(.*)$")
	if not rest then
		return nil
	end
	local _, host = authority(rest)
	return if host and host ~= "" then host else nil
end

return M
