-- A browser tab mentioned in a message (crates/proto tab_mentions.rs):
-- `[title](zeron-browser-tab:<tab id>[?url=<percent-encoded address>])`, its
-- title on one line with its brackets, backslashes and backticks escaped, a
-- plain tab id, and the address percent-encoded when the tab has one. The
-- engine reads it out to the agent as the tab id and address its `browser`
-- tool accepts.
--
--   tab_links.link(id, title, url)   the link, or nil for an id that isn't plain
--   tab_links.title(title)           the title as the chip and the link say it
--   tab_links.parse(target)          a link target's id and address

local M = {}

M.SCHEME = "zeron-browser-tab:"

function M.valid(id: string): boolean
	return #id > 0 and #id <= 128 and string.match(id, "^[%w_%-]+$") ~= nil
end

function M.title(title: string?): string
	local t = string.match((string.gsub(title or "", "%s+", " ")), "^%s*(.-)%s*$") or ""
	return if t ~= "" then t else "Browser tab"
end

local function clean_url(url: string?): string?
	if type(url) ~= "string" or url == "" or #url > 8192 or string.find(url, "[%z\1-\31\127]") then
		return nil
	end
	return url
end

local function percent_encode(url: string): string
	return (string.gsub(url, "[^%w%-%._~]", function(c: string): string
		return string.format("%%%02X", string.byte(c))
	end))
end

local function percent_decode(encoded: string): string?
	local out = {}
	local at = 1
	while at <= #encoded do
		local ch = string.sub(encoded, at, at)
		if ch == "%" then
			local hex = string.sub(encoded, at + 1, at + 2)
			if #hex ~= 2 or not string.match(hex, "^%x%x$") then
				return nil
			end
			table.insert(out, string.char(tonumber(hex, 16) :: number))
			at += 3
		elseif string.match(ch, "^[%w%-%._~]$") then
			table.insert(out, ch)
			at += 1
		else
			return nil
		end
	end
	local url = table.concat(out)
	if not clean_url(url) then
		return nil
	end
	-- (The encoder's spelling alone: lowercase hex or raw reserved bytes
	-- are not canonical.)
	if percent_encode(url) ~= encoded then
		return nil
	end
	return url
end

-- The link's target (what stands inside the parentheses).
function M.destination(id: string, url: string?): string?
	if not M.valid(id) then
		return nil
	end
	local dest = M.SCHEME .. id
	local clean = clean_url(url)
	if clean then
		dest = `{dest}?url={percent_encode(clean)}`
	end
	return dest
end

function M.link(id: string, title: string?, url: string?): string?
	local dest = M.destination(id, url)
	if not dest then
		return nil
	end
	local label = string.gsub(M.title(title), "[\\%[%]`]", function(c: string): string
		return "\\" .. c
	end)
	return `[{label}]({dest})`
end

-- A link target's tab id and address, when it is one.
function M.parse(target: string): { id: string, url: string? }?
	if string.sub(target, 1, #M.SCHEME) ~= M.SCHEME then
		return nil
	end
	local rest = string.sub(target, #M.SCHEME + 1)
	local id, query = string.match(rest, "^([^?]*)(.*)$")
	if not M.valid(id or "") then
		return nil
	end
	if query == "" then
		return { id = id :: string }
	end
	local encoded = string.match(query, "^%?url=(.*)$")
	if not encoded then
		return nil
	end
	local url = percent_decode(encoded)
	if not url then
		return nil
	end
	return { id = id :: string, url = url }
end

return M
