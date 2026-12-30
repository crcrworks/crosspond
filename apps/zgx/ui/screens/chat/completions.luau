-- What a chat's composer offers as `@`, `/` and `$` are typed, for whichever
-- composer shows that chat (the chat page's, a side chat's): the files of where
-- it works, the agent's commands and skills, then Crosspond's own.
--
--   local c = Completions.bind { key, text, agent, target, files, in_chat, run }
--   ds.Composer { mentions = c.lists, on_mention = c.on_mention,
--     mention_enabled = c.enabled, mention_empty = c.empty }
--   c.command_of(draft)   the Crosspond command a whole draft is, if any
--
-- `key` names what it keeps (so a reload reads nothing again), `text` is the
-- draft, `agent` the harness its model runs on, `target` where its commands and
-- skills are read (`{ chat, device }`, or a new chat's `{ space, device }`),
-- `files` where `@` searches, `in_chat` whether the chat is made yet, and `run`
-- runs one of Crosspond's commands.

local files = require("@app/screens/files/api")
local sessions = require("@account/sessions")
local subbots = require("@account/subbots")
local Carried = require("@app/screens/chat/carried")
local ChatLinks = require("@app/screens/chat/chat_links")
local TabLinks = require("@app/screens/chat/tab_links")
local PanelState = require("@app/screens/panel/state")
local BrowserTitles = require("@app/screens/panel/browser_titles")
local BrowserApi = require("@app/screens/panel/browser_api")
local locale = require("@ds/locale")
local route = require("@app/screens/shell/route")
local mentions = require("@ds/composer_mentions")
local BotMention = require("@ds/bot_mention")
local Draft = require("@ds/draft_text")
local prefs = require("@app/screens/settings/prefs")
local Invocations = require("@app/screens/chat/invocations")
local store = require("@app/screens/chat/store")
local ZeronCommands = require("@app/screens/chat/zeron_commands")

local M = {}

-- The agent a composer's `/` and `$` ask: its chosen model's, as the catalog
-- shown lists it; else the chat's own (`session.agent`), for a chat whose
-- model the catalog doesn't name (none chosen, so the agent's default; or
-- one on another device). Without it such a chat listed Crosspond's commands
-- alone.
function M.agent_of(chosen: string?, session: any): string?
	if chosen then
		for _, m in store.catalog:get().models do
			if m.value == chosen then
				return m.harness
			end
		end
	end
	if type(session) == "table" and type(session.agent) == "string" and session.agent ~= "" then
		return session.agent
	end
	return nil
end

export type Bind = {
	key: string,
	text: State<string>,
	agent: () -> string?,
	target: () -> Invocations.Target?,
	files: () -> any?,
	in_chat: () -> boolean,
	run: (name: string) -> (),
	-- What the draft carries (its chips: `@` lists them), and the chat it's
	-- in (not listed among the chats `@` offers).
	cargo: (() -> { any })?,
	chat: (() -> string?)?,
	-- The bot whose chat this is: `@` offers that bot's subbots and no other
	-- bot's. Nil in an ordinary chat (which offers no subbot at all).
	bot: (() -> string?)?,
}

-- `@`'s sections, in their order: the bots a message can name, the chat's
-- files, the browser tabs open beside it, other chats, what the draft carries.
local SECTIONS = {
	{ id = "bots", key = "chat.composer.mention_sections.bots" },
	{ id = "files", key = "chat.composer.mention_sections.files" },
	{ id = "tabs", key = "chat.composer.mention_sections.tabs" },
	{ id = "chats", key = "chat.composer.mention_sections.chats" },
	{ id = "attachments", key = "chat.composer.mention_sections.attachments" },
}

function M.bind(b: Bind): { [string]: any }
	-- The subbots each bot may run, by bot id (`subbots.of_bot` leaves out the
	-- worker and retired rows). Read once here: the composer's `@` list and its
	-- send check both ask, and a mention of `@ada:implementer` is meaningless
	-- without knowing Implementer answers for Ada.
	subbots.ensure()
	local function subbots_by_bot(): { [string]: { any } }
		local found: { [string]: { any } } = {}
		for _, b in sessions.bots:get() do
			found[b.id] = subbots.of_bot(b.id)
		end
		return found
	end
	-- The bot whose chat this is, when it has one: only its subbots are offered
	-- under `@` (never another bot's).
	local function current_bot(): string?
		local id = if b.bot then b.bot() else nil
		return if type(id) == "string" and id ~= "" then id else nil
	end
	-- The bots and their subbots a message can name (`sessions.bots`, from the
	-- engine's `WatchBots`; `subbots` from the account's list): each by the
	-- handle the engine derives, so what the list offers is what the send
	-- resolves against. A bot on another device is listed too and says where,
	-- because the engine only hands a mention to an identity whose home is here.
	local function bots(): { any }
		return BotMention.section(sessions.bots:get(), sessions.device_name, subbots_by_bot(), current_bot())
	end
	-- What `@` offers: the bots, then the files of where it works, searched as
	-- the mention is typed. (`/` and `$` come from the catalog, below.)
	local sources = ui.state(`{b.key}_mentions`, { ["/"] = {}, ["$"] = {} } :: any)
	local function invocation_key(): string?
		return Invocations.key(b.agent(), b.target())
	end
	-- `@`'s other chats: each by its title, its project under it, when it
	-- last moved at its end; picked, Crosspond's chat mention.
	local function chats(): { any }
		local here = if b.chat then b.chat() else nil
		local now = sessions.now:get()
		local names: { [string]: string } = {}
		for _, p in now.projects or {} do
			names[p.id] = p.name
		end
		local out = {}
		for _, c in now.chats or {} do
			if c.id ~= here and ChatLinks.valid(c.id) then
				local title = ChatLinks.title(c.title)
				table.insert(out, {
					section = "chats",
					value = BotMention.word(title),
					label = title,
					-- (When it last moved: "5m", "3d".)
					side = if type(c.updated) == "number" then locale.ago_short(os.time() - c.updated) else nil,
					-- (Where it is: its project; and its project's tile, as the
					-- sidebar draws it. None: the side chat's glyph.)
					detail = if c.project then names[c.project] else nil,
					tile = if c.project and names[c.project]
						then (function(): any
							local l: any = route.look(c.project) or { hue = route.hue(c.project) }
							return { label = names[c.project], hue = l.hue, src = l.src, emoji = l.emoji, project = c.project }
						end)()
						else nil,
					icon = "side-chat",
					link = ChatLinks.link(title, c.id),
				})
			end
		end
		return out
	end
	-- What the draft carries: each by its name, what it is at its end;
	-- picked, a reference to it (screens/chat/carried `refs`).
	local function attachments(): { any }
		local out = {}
		local carried: { any } = if b.cargo then b.cargo() else {}
		for _, item in carried do
			local name = Carried.label(item)
			-- (What has a link of its own to go as: a picture or a file by
			-- its number, an attached chat, a browser pick. Not a quote or a
			-- review comment.)
			local link = Carried.mention(item)
			if name and link then
				local what, icon = Carried.kind(item)
				local chip_name = Carried.mention_name(item) or name
				table.insert(out, {
					section = "attachments",
					value = BotMention.word(name),
					label = name,
					chip_label = chip_name,
					-- (What it is: a picture, a file…)
					detail = ui.t(`chat.composer.attachment_kind.{what}`):get(),
					icon = icon,
					-- (A file's icon by its name; not a file of the chat's to
					-- mention: a pick refers to what's attached.)
					file_icon = if what == "file" then name else nil,
					link = link,
					cargo_id = item.id,
					mention = item.mention,
					attachment_kind = what,
				})
			end
		end
		return out
	end
	-- The browser tabs open in the panel beside this chat (screens/panel/
	-- state): each by its page's title (else the one its tab opened with,
	-- else its host), its host or address under it, its page id and address
	-- in the link. A tab the panel holds is either the person's
	-- `panel-browser-<tab>` page or a bot's `bot-<owner>-<n>` page; both are
	-- ids the host's browser registry accepts.
	local function tabs(): { any }
		local page = if route.page then route.page:peek() else nil
		local key = PanelState.key(
			if route.session then route.session:peek() else nil,
			if route.project then route.project:peek() else nil,
			page
		) or (if b.chat and b.chat() then `chat:{b.chat()}` else nil)
		if not key then
			return {}
		end
		local out = {}
		for _, tab in PanelState.of(key).tabs do
			if tab.kind == "browser" and type(tab.id) == "string" and tab.id ~= "" then
				local web = if type(tab.web) == "string" and tab.web ~= "" then tab.web else `panel-browser-{tab.id}`
				local url = if type(tab.url) == "string" and tab.url ~= "" then tab.url else nil
				local named = BrowserTitles.of(tab.id)
					or (if type(tab.title) == "string" and tab.title ~= "" then tab.title else nil)
				local host = BrowserApi.host_of(url)
				local title = TabLinks.title(named or host)
				local link = TabLinks.link(web, title, url)
				if link then
					local detail = if host and host ~= title then host elseif url and url ~= title then url else nil
					table.insert(out, {
						section = "tabs",
						value = BotMention.word(title),
						label = title,
						detail = detail,
						icon = "global",
						link = link,
					})
				end
			end
		end
		return out
	end
	-- Whether the draft has an `@` anywhere: `@`'s other chats are listed
	-- only then. (They're made from every chat, and the chat list changes
	-- every few seconds while chats work on any device: each change made
	-- them all again for a list no one had open.)
	local at_typed = ui.computed(function(): boolean
		return Draft.holds(b.text, "@")
	end)
	local lists = ui.computed(function(): any
		local given = table.clone(sources:get())
		-- `@`: the bots, the files found, then the other chats, then what's
		-- carried.
		local at = {}
		for _, b in bots() do
			table.insert(at, b)
		end
		for _, f in given["@"] or {} do
			local item = table.clone(f)
			item.section = "files"
			table.insert(at, item)
		end
		for _, tab in tabs() do
			table.insert(at, tab)
		end
		if at_typed:get() then
			for _, c in chats() do
				table.insert(at, c)
			end
		end
		for _, a in attachments() do
			table.insert(at, a)
		end
		given["@"] = at
		-- `/` the agent's commands, `$` its skills (nil while they come).
		local catalog = Invocations.catalog(invocation_key())
		given["/"] = Invocations.items(catalog, "command")
		given["$"] = Invocations.items(catalog, "skill")
		-- No agent to ask: Crosspond's own alone. Its list still coming: nil.
		if b.agent() == nil then
			given["/"] = {}
		elseif given["/"] == nil then
			return given
		end
		local slash = table.clone(given["/"] or {})
		local taken: { [string]: boolean } = {}
		for _, c in slash do
			taken[c.value] = true
		end
		if not prefs.completion(b.agent()).separate then
			for _, skill in given["$"] or {} do
				table.insert(slash, skill)
			end
		end
		-- Then Crosspond's own (named clear of the agent's).
		for _, row in ZeronCommands.rows(taken, b.in_chat()) do
			table.insert(slash, row)
		end
		given["/"] = slash
		return given
	end)
	-- A `/` or `$` opening afresh reads the agent's list again (the last one
	-- showing meanwhile), as does another agent or place while it's open. Kept,
	-- so a reload with it open reads nothing.
	local invocations_open = ui.state(`{b.key}_invocations_open`, nil :: string?)
	ui.effect(function()
		-- (At the draft's end, read there: a long draft isn't copied for it.)
		local t = Draft.end_token(b.text)
		local wanted = t ~= nil and (t.trigger == "/" or (t.trigger == "$" and prefs.completion(b.agent()).dollar))
		local key = if wanted then invocation_key() else nil
		if key == invocations_open:peek() then
			return
		end
		invocations_open:set(key)
		local harness, target = b.agent(), b.target()
		if key and harness and target then
			Invocations.load(harness, target)
		end
	end)
	-- What was last searched for: kept, so a reload doesn't search again.
	local searched = ui.state(`{b.key}_mention_searched`, nil :: string?)
	ui.effect(function()
		-- (At the draft's end, read there: a long draft isn't copied for it.)
		local t = Draft.end_token(b.text)
		if not t or t.trigger ~= "@" then
			return
		end
		-- (A just-created subbot is named here as surely as a bot is: the
		-- account's subbot listing is a one-shot read with no watch behind it,
		-- so asking again as `@` is typed is what lets a subbot made by a bot
		-- or on another device appear without a restart. `ensure` itself
		-- decides freshness, so this costs a peek per keystroke, issue #621.)
		pcall(subbots.ensure)
		local target: any = b.files()
		if not target then
			return
		end
		local key = `{target.device or ""}:{target.chat or target.space or ""}:{t.query}`
		if key == searched:peek() then
			return
		end
		-- (The run before's timer went as this one began: an effect's run owns
		-- what it makes. Written once it searches, so a run that stopped it
		-- before then doesn't count it as searched.)
		ui.after(120, function()
			searched:set(key)
			files.search(target, t.query):after(function(found: any)
				if searched:peek() ~= key then
					return
				end
				local items = {}
				for _, f in found or {} do
					local name = string.match(f.path, "([^/]+)/?$") or f.path
					local folder = string.match(f.path, "^(.*)/[^/]+/?$")
					table.insert(items, {
						value = f.path,
						label = name,
						detail = folder,
						file = not f.dir,
						dir = f.dir,
						-- Sent as Crosspond's file mention (screens/chat/shared).
						link = require("@app/screens/chat/shared").file_link(f.path, f.dir),
					})
				end
				sources:set { ["@"] = items, ["/"] = {}, ["$"] = {} }
			end, function()
				sources:set { ["@"] = {}, ["/"] = {}, ["$"] = {} }
			end)
		end)
	end)
	local sections = {}
	for _, s in SECTIONS do
		table.insert(sections, { id = s.id, label = ui.t(s.key) })
	end
	return {
		lists = lists,
		-- `@` is a launcher with these sections (ds/composer_mentions).
		sections = { ["@"] = sections },
		-- The bots a draft names that this device can hand the message to
		-- (for the page's send, `sessions.mention`): `ds/bot_mention`'s
		-- `mentionable`, over the registry's bots.
		mentionable = function(draft: string): { any }
			return BotMention.mentionable(draft, sessions.bots:get(), subbots_by_bot())
		end,
		-- A command, skill or file picked: what its token stands for; one of
		-- Crosspond's own runs (its token gone).
		on_mention = function(item: any, trigger: string, token: string)
			if item.zeron then
				b.run(item.zeron)
			elseif trigger == "@" then
				Invocations.remember(item, trigger, token)
			else
				Invocations.remember(item, trigger)
			end
		end,
		-- The agent's completion settings: `$` opens the skills only while "Use
		-- $ for skills" is on (else it's ordinary text).
		enabled = function(trigger: string): boolean
			if trigger == "$" then
				return prefs.completion(b.agent()).dollar
			end
			return true
		end,
		-- With "Separate / commands" off, `/` lists the skills too.
		empty = setmetatable({}, {
			__index = function(_, trigger: string): string?
				if trigger == "/" and not prefs.completion(b.agent()).separate then
					return ui.t("chat.composer.commands_or_skills"):get()
				end
				return nil
			end,
		}) :: any,
		-- A draft that is only one of Crosspond's own commands (its token goes;
		-- anything carried stays).
		command_of = function(draft: string): string?
			return ZeronCommands.of_text(draft, (lists:peek() or {})["/"] or {})
		end,
	}
end

return M
