-- The sessions behind the main window, as the host keeps them
-- (src/sessions.rs): the chats, the projects they work in, the devices
-- they run on, each chat's state, and where sessions are put by hand.
-- Screens read `sessions.now` and ask for what changes it. Every item
-- carries an `id`, so a page keys its rows by it and they update in place.
--
--   sessions.now:get()     { state = "loading" | "ready", here?, bots, devices,
--                            projects, chats, archived, places, places_ready }
--   sessions.create(req)   a new chat: a promise of its id
--                          ({ project?, device?, config?, branch?, cwd?, title?,
--                          parent? }: with `parent`, a side chat of it, where it is;
--                          with `cloud`, on a Cloud machine of its own: a
--                          promise of { id, cwd }, or why not in words)
--   sessions.fork(source, parent?, id?, boundary?)  a side chat starting as a
--                          copy of `source` (through its latest finished reply,
--                          or the boundary entry id): a promise of its id, or
--                          the engine's words for why not
--   sessions.bots          the bots a message can name with `@handle`
--                          (`{ id, name, handle, device, here, conversation,
--                          backend }`; an archived one is left out, as the
--                          engine refuses a mention of it)
--   sessions.mention(chat, text, title?)  a message that names bots: a
--                          promise of `{ reached, unresolved }` — the handles
--                          that went nowhere each with why (the bots' answers
--                          arrive in the chat as `bot` rows)
--   sessions.children(id)  a chat's side chats, newest first (tracked)
--   sessions.descendants(id)  every chat below it, all levels deep (a
--                          workflow's review thread is under the implement
--                          thread, issue #374), each once, a cycle ended
--   sessions.chat_for_bot(bot)  a chat the bot actually has — a chat the
--                          person talks to it in, else "" — for a read that
--                          needs a chat and must not key on the legacy
--                          `conversation` field
--   sessions.archive(id), sessions.unarchive(id)
--   sessions.set_bot_archived(bot, archived)  archive a bot or bring it back
--                          (it leaves the Bots list and `@`, and stands in
--                          Settings → Archived until restored)
--   sessions.rename(id, title)  what the chat is called, everywhere; an
--                          emptied title is no name at all, so the chat takes
--                          back the name the engine generates for it (a bot's
--                          chat its number, issue #267)
--   sessions.rename_project(id, name)
--   sessions.set_project_icon(id, icon)  its picture, whole, everywhere: a
--                          promise ({ emoji?, image?, hue? }; nil, its
--                          default tile again)
--   sessions.rename_device(id, name)  a promise (Settings → Devices)
--   sessions.remove_device(id)  another of your devices off the account, on
--                          every device: a promise, refused "here" (this
--                          one), "online" (it's on now), "cloud", "outdated"
--                          or "offline"; its sessions and projects stay
--   sessions.rename_project_or_say(id, name)  rename_project, as a promise
--   sessions.delete(id)    gone for good: a promise
--   sessions.deleted_with(id)  what its delete takes with it: a promise of
--                          { subagents, sides } (theirs in turn; archived too)
--   sessions.link(id)      its Crosspond conversation link: a promise
--   sessions.collapse(id, folded)  a section of yours folded, everywhere
--   sessions.seen(id)      its finished state seen, on every device
--   sessions.mark_unread(id, message)  mark this chat unread from a message
--                          (the message menu's Mark unread), on every device
--   sessions.sleep(id, until?)  asleep until `until` (Unix seconds), on every
--                          device; none, awake (its host wakes it early when
--                          it asks for you)
--   sessions.stop(id)      its turn stopped, wherever it runs: a promise
--   sessions.stop_waiting(id)  what its agent said it waits on no longer
--                          holds it
--   sessions.place(places) where sessions and bots are put by hand, as the
--                          sidebar has them now ({ pinned, sections, bots })
--
-- A chat: { id, title, project?, device, branch?, cwd?, status?, updated,
-- created, harness?, agent?, model?, empty? }: `status` the sidebar's state
-- ("working", "waiting" on background work that will wake it, "input",
-- "failed", "done"), nil idle; `updated` and `created`
-- Unix seconds; `agent` ds.Mark's name for its harness. A project: { id,
-- name, device, path, git, github? }. A device: { id, name, platform, here }.

local M = {}

export type Chat = {
	id: string,
	title: string,
	project: string?,
	device: string,
	branch: string?,
	cwd: string?,
	status: string?,
	updated: number,
	created: number,
	harness: string?,
	agent: string?,
	model: string?,
	-- Its harness's own id for the conversation (a Codex thread's).
	harness_session: string?,
	-- Its subagents streaming now (the sidebar's pill), and its side chats:
	-- how many, and how many are working — those under them too, as a review
	-- thread works under the implement thread that started it (issue #351).
	running_subagents: number?,
	side_chats: number?,
	working_side_chats: number?,
	-- How many of its messages the person has not read (the engine's count,
	-- issue #161): the numeral its row says beside its title.
	unread: number?,
	-- What its agent waits on after its turn (status "waiting").
	waiting: { WaitingOn }?,
	-- Since when, in Unix seconds.
	waiting_since: number?,
	-- Put to sleep: until when; or, woken and not looked at since, when it
	-- woke (Unix seconds).
	sleep_until: number?,
	woke: number?,
	-- The last turn its agent finished (an opaque mark, nil before its
	-- first), and whether its session row was fresh as that was read: what
	-- the "finished" chime rings on moving (screens/settings/chimes).
	turn: string?,
	turn_fresh: boolean?,
	-- Nothing has been said in it yet (its row has no `lastMessageAt`): the
	-- chat a bot's `+` opens instead of making another empty one (issue #212).
	empty: boolean?,
	-- The chat that opened this one, when a bot did (`createdByChatId`,
	-- engine-stamped; issue #894): nil for a chat the person made. An empty
	-- chat a bot opened is shown in lists, unlike a person's empty `+` chat.
	created_by_chat: string?,
	-- The subbot this chat runs as, when it is one more specific than its bot's
	-- implicit `worker` (ADR 0046, issue #385): a workflow's implementer, its
	-- reviewer, or a subbot a thread was started as. Nil everywhere else — a
	-- bot's own conversation, a side chat, and every thread that runs the
	-- `worker`, which *is* the bot.
	subbot: string?,
	-- The bot whose conversation or thread this is, and its kind ("chat" or
	-- "thread"); nil for the person's own chats.
	bot: string?,
	bot_kind: string?,
}
-- ("agent" and "process": its own runtime's; "chat": a child chat it
-- delegated to, with which, where, on what agent, and since when.)
export type WaitingOn = { id: string, kind: string, label: string, chat: string?, device: string?, harness_name: string?, since: number? }
-- A side chat: a chat under another (its `parent`).
export type Child = {
	id: string,
	parent: string,
	-- The bot this chat belongs to (its host, for a child chat): with
	-- `subbot`, who its words are (issue #717).
	bot: string?,
	title: string,
	device: string,
	-- A thread's worktree checkout: its project, branch and folder (issue #787).
	project: string?,
	branch: string?,
	source_branch: string?,
	cwd: string?,
	status: string?,
	updated: number,
	created: number,
	harness: string?,
	agent: string?,
	-- Started by a Crosspond chat (through Crosspond's tools), as a subagent or a
	-- side chat: "subagent" | "side"; nil for one the person started.
	child_kind: string?,
	-- The subbot it runs as, when that is more specific than its bot's
	-- `worker` (issue #385): who its words are, in the tray and in its lane.
	subbot: string?,
	harness_name: string?,
	model: string?,
	-- At work (or asking): since when, in Unix seconds.
	since: number?,
	-- How many of its messages the person has not read (shown on its lane chip).
	unread: number?,
}
-- `github`: its GitHub repository (`owner/name`), the one a Cloud chat of it
-- clones.
-- A project's chosen picture: an emoji, or an uploaded image's https URL,
-- on a palette hue (each optional; none of them is no icon).
export type ProjectIcon = { emoji: string?, image: string?, hue: string? }
export type Project = { id: string, name: string, device: string, path: string, git: boolean, github: string?, repository: string?, created: number?, icon: ProjectIcon? }
-- `online`: its presence heartbeat fresh (this device always), published
-- again as that changes; `seen`: while it's away, its last beat, in unix
-- seconds ("last seen …"; online, none: its beat moves every few seconds and
-- shows nowhere).
-- `cloud`: one of Cloud's (the account's, or a session's machine): never a
-- device to pick.
export type Device = { id: string, name: string, platform: string, here: boolean, online: boolean?, seen: number?, version: string?, cloud: boolean? }
export type Section = { id: string, name: string, sessions: { string }, collapsed: boolean? }
export type Places = { pinned: { string }, sections: { Section }, bots: { string }? }
-- A bot a message can name (`@handle`): its handle is derived from its name
-- by the engine, so listing it here is what the send resolves against.
-- What a bot's turns run: its agent, and the model and effort it pins
-- (absent: not pinned here, so the run takes the agent's own default).
export type BotBinding = { harness: string?, model: string?, reasoning: string? }
-- One project a bot may work in (ADR 0013, issue #305): the app's own
-- project, by id, and what the bot is to it in its own words (absent when
-- the project's name says enough). The folder, its device and its name are
-- the project's (`M.projects`), never a copy here.
export type BotProject = { spaceId: string, role: string?, linkedAt: string? }
-- The bot's optional zeron tool profile (issue #659): `profile` is `default`
-- or `full`, and `categories` names any enabled `plugins`/`templates`/
-- `themes` groups on the default profile. Absent means the default profile.
export type BotToolProfile = { profile: string?, categories: { string }? }
export type Bot = {
	id: string,
	name: string,
	handle: string,
	device: string,
	here: boolean,
	conversation: string?,
	-- The bot's binding (`WatchBots`, the engine's `BotBinding`): its
	-- conversation runs this, not its chat's config (issue #18).
	backend: BotBinding?,
	-- The projects this bot may work in (ADR 0013, issue #305): its links, as
	-- its row keeps them. Empty (or absent, on a row written before links
	-- existed) means its threads work in its home.
	projects: { BotProject }?,
	-- This bot's own thread limits, over this device's (issue #406, #453):
	-- `{openPerBot?, maxPerTask?}`, a field absent meaning the device's choice
	-- holds. `@account/limits` is where they are read and written; the row
	-- here is the engine's, unchanged.
	threadLimits: { openPerBot: number?, maxPerTask: number? }?,
	-- What its threads run when they run as the bot itself (issue #639): the
	-- thread model binding (absent: follows `backend`). The setting lives on
	-- the bot row, not a subbot.
	threads: { model: BotBinding? }?,
	-- The dedicated model its workflow judged stages decide with (ADR 0091):
	-- absent means the stage's decision role, else the reviewer role, else the
	-- bot itself resolves as before.
	decisionModel: BotBinding?,
	-- The harness/model pinned for this bot's automatic chat titles. Absent
	-- inherits the device's title settings, then Auto (the chat's session
	-- harness and selected model).
	titleModel: BotBinding?,
	-- How a message sent while one of this bot's turns runs reaches it
	-- (issue #428): "queue" or "steer", absent meaning this device's default
	-- holds. `@account/send_mode` is where it is read and written; the row
	-- here is the engine's, unchanged.
	sendMode: string?,
	-- The MCP servers attached to this bot, by server id (issue #659): empty
	-- (or absent) means none, never every server. Written whole through
	-- `SetBotMcpServers`.
	mcpServers: { string }?,
	-- The optional zeron tool categories this bot may be offered (issue
	-- #659): absent is the default core-only profile. The Settings bot is
	-- always full, as the engine keeps it.
	toolProfile: BotToolProfile?,
	-- Whether this bot offers the engine's `development` workflow (issue
	-- #999): true by default, including on rows written before the setting
	-- existed. Written through `SetBotDevelopmentWorkflow`.
	developmentWorkflow: boolean?,
}

export type Now = {
	state: string,
	here: string?,
	-- The bots this profile knows, newest last; an archived one is left out
	-- (the engine refuses a mention of one) and stands in `archived_bots`.
	bots: { Bot },
	-- The archived bots, for Settings → Archived: name-level rows that leave
	-- the Bots list and `@` until restored (`SetBotArchived`).
	archived_bots: { Bot }?,
	devices: { Device },
	projects: { Project },
	chats: { Chat },
	-- Archived ones, as chats are, the most recently moved first.
	archived: { Chat },
	-- Each chat's side chats, by its id, newest first.
	children: { [string]: { Child } }?,
	places: Places,
	places_ready: boolean,
	-- The engine's connection, when it's not healthy (the sidebar's line):
	-- "unsaved" (a chat's changes couldn't be saved), "offline",
	-- "reconnecting"; nil, fine.
	connection: string?,
}

M.now = ui.shared("sessions", {
	state = "loading",
	bots = {},
	archived_bots = {},
	devices = {},
	projects = {},
	chats = {},
	archived = {},
	places = { pinned = {}, sections = {} },
	places_ready = false,
} :: Now)

-- Its parts, each followed on its own: a chat's message changes `chats`
-- (every few seconds while chats run), and what reads only the projects,
-- the devices or the places doesn't run again for it. Read one of these,
-- not `now:get().projects`, where the part is all that's used.
M.projects = ui.computed(function(): { Project }
	return M.now:get().projects
end)
M.bots = ui.computed(function(): { Bot }
	return M.now:get().bots or {}
end)
M.archived_bots = ui.computed(function(): { Bot }
	return M.now:get().archived_bots or {}
end)
M.devices = ui.computed(function(): { Device }
	return M.now:get().devices
end)
M.places = ui.computed(function(): Places
	return M.now:get().places
end)
M.here = ui.computed(function(): string?
	return M.now:get().here
end)
-- The device a fresh chat works on: the active paired host when it is a peer
-- whose engine device is listed, else this machine (issue #1200). Local mode
-- and a viewer-only pairing always get this machine.
function M.default_device(devices: { Device }?): string?
	local direct = require("@account/direct_hosts")
	local host = direct.engine_device()
	if host then
		for _, d in devices or M.now:get().devices or {} do
			if d.id == host then
				return host
			end
		end
	end
	return M.here:get()
end
M.state = ui.computed(function(): string
	return M.now:get().state
end)
M.archived = ui.computed(function(): { Chat }
	return M.now:get().archived or {}
end)
M.connection = ui.computed(function(): string?
	return M.now:get().connection
end)

-- A bot as a transcript row names its speaker (ds/speaker_card's speaker): the
-- engine stamps an entry with a bot's id where the chat's own bot cannot say
-- who spoke — a collaboration thread's member (issue #159, ADR 0036) — and the
-- name comes from the bot rows. Every surface that draws a transcript names a
-- stamped speaker through this, so no identifiable speaker reads as "A bot"
-- (issue #184).
export type Speaker = { kind: string, id: string, name: string?, handle: string? }

function M.speaker_by_id(id: string): Speaker
	for _, bot in M.bots:get() do
		if bot.id == id then
			return { kind = "bot", id = bot.id, name = bot.name, handle = bot.handle }
		end
	end
	-- (A bot this profile doesn't know — an old mention, a member since
	-- archived — is still a bot: it keeps its id, and its card its face.)
	return { kind = "bot", id = id }
end

-- The bot a chat's own session is (a bot's conversation), as a speaker; nil
-- for any other chat, whose rows are the person's or the agent's.
function M.bot_speaker(id: string?): Speaker?
	if not id or id == "" then
		return nil
	end
	return M.speaker_by_id(id)
end

-- The subbot identities (`@account/subbots`), registered here rather than
-- required: that store reads this one, so requiring it back would be a cycle.
-- A subbot is a bot entity that acts in threads (ADR 0046) and never speaks in
-- the person's chats, so only what a transcript names it by is kept: its id
-- and its name.
export type SubbotName = { id: string, name: string }
local subbot_names: State<{ [string]: SubbotName }>? = nil

-- What names a subbot in a transcript (`@account/subbots` calls this as its
-- rows arrive): a thread that runs as one names it over its words instead of
-- the bot it answers to (issue #385).
function M.subbots(rows: { [string]: SubbotName })
	if subbot_names == nil then
		subbot_names = ui.shared("sessions.subbot_names", {} :: { [string]: SubbotName })
	end
	subbot_names:set(rows)
end

-- The `worker` a bot's threads run when they name no other subbot (ADR 0046):
-- every bot has it, it cannot be removed, and it is the bot's own identity.
-- The engine says a thread runs it by the worker's id, `<botId>:worker`.
M.WORKER_SUFFIX = ":worker"

-- The subbot `id`, as a speaker: a thread that runs as it says so, its own
-- avatar seeded by its id (ds/speaker_card).
--
-- `fallback` is the speaker a row gets when the subbot is not known here — a
-- row written by another device whose subbots have not synced yet, or one
-- since retired — so the card still names who the work answers to rather than
-- reading as "A bot". A **worker** is the one identity that never needs a row
-- to be read: every bot has it by definition (ADR 0046 §2), so `<botId>:worker`
-- is named `worker` at once, without waiting for its (usually absent) row.
function M.subbot_speaker(id: string?, fallback: Speaker?): Speaker?
	if not id or id == "" then
		return fallback
	end
	local known = if subbot_names then subbot_names:get()[id] else nil
	if known ~= nil and known.name ~= "" then
		return { kind = "bot", id = known.id, name = known.name }
	end
	if id == "worker" or string.sub(id, -#M.WORKER_SUFFIX) == M.WORKER_SUFFIX then
		-- Legacy `worker` ids are the bot itself (issue #639).
		return fallback
	end
	return fallback
end

-- The speaker of a chat's own words (issue #385): the subbot it runs as —
-- `implementer`, `reviewer`, `worker` — when it is a thread of one, else the
-- bot whose chat it is. A thread that names no subbot runs its bot's `worker`,
-- and says so; the bot's own conversations and a side chat are the bot
-- speaking, and keep its name.
function M.chat_speaker(bot: string?, subbot: string?): Speaker?
	local fallback = M.bot_speaker(bot)
	if subbot == nil or subbot == "" then
		return fallback
	end
	return M.subbot_speaker(subbot, fallback)
end

-- The name a surface shows for a speaker (issue #717): the resolved subbot's
-- name when one is named and known, else the bot's name, else the surface's
-- own fallback. Callers read it inside the row's text function, so a subbot
-- catalog that lands after the row was built names it in place.
function M.speaker_name(speaker: Speaker?, fallback: string): string
	local name = if speaker then speaker.name else nil
	if name ~= nil and name ~= "" then
		return name
	end
	return fallback
end

local function quietly(): (any) -> ()
	return function() end
end

function M.create(req: { [string]: any }): any
	return ui.call("sessions.create", req)
end

-- A message that names bots (`@handle`): `{ reached, unresolved }`, the
-- handles that went nowhere each with why. The bots' turns are the engine's
-- from here; their answers arrive in the chat as `bot` rows.
-- What a bot's turns run (`SetBotBinding`): its agent, and its model and
-- effort when pinned. A bot's conversation runs this instead of its chat's
-- config — the engine validates the model against what the agent declares and
-- lands the binding on the conversation's row too, so this is the one write.
-- `model` and `reasoning` left out mean *not pinned*, never a guess.
local function bot_device(bot: string?): string?
	if bot == nil or bot == "" then
		return nil
	end
	for _, b in M.bots:get() do
		if b.id == bot then
			return b.device
		end
	end
	return nil
end

function M.set_bot_binding(req: { bot: string, harness: string, model: string?, reasoning: string?, targetDeviceId: string? }): any
	local call = table.clone(req) :: any
	call.targetDeviceId = req.targetDeviceId or bot_device(req.bot)
	return ui.call("sessions.set_bot_binding", call)
end

-- What a bot's threads run when they run as the bot itself (issue #639):
-- `{ bot, model?: { inherit, harness?, model?, reasoning? } }`, written
-- through `SetBotThreads`. A model with `inherit = true` clears the thread
-- binding so it follows the bot's own.
function M.set_bot_threads(req: {
	bot: string,
	model: { inherit: boolean, harness: string?, model: string?, reasoning: string? }?,
	targetDeviceId: string?,
}): any
	return ui.call("sessions.set_bot_threads", {
		bot = req.bot,
		modelInherit = if req.model ~= nil then (if req.model.inherit then "true" else "false") else nil,
		harness = if req.model ~= nil then req.model.harness else nil,
		model = if req.model ~= nil then req.model.model else nil,
		reasoning = if req.model ~= nil then req.model.reasoning else nil,
		targetDeviceId = req.targetDeviceId or bot_device(req.bot),
	})
end

-- The dedicated model a bot's workflow judged stages decide with (ADR 0091):
-- `{ bot, harness, model?, reasoning? }` pins it, `{ bot, clear = true }` clears
-- it so the stage's decision role or the reviewer role resolves as before.
-- Written through `SetBotDecisionModel`; the bot's row comes back through
-- `WatchBots`.
function M.set_bot_decision_model(req: {
	bot: string,
	clear: boolean?,
	harness: string?,
	model: string?,
	reasoning: string?,
	targetDeviceId: string?,
}): any
	return ui.call("sessions.set_bot_decision_model", {
		bot = req.bot,
		clear = if req.clear ~= nil then (if req.clear then "true" else "false") else nil,
		harness = req.harness,
		model = req.model,
		reasoning = req.reasoning,
		targetDeviceId = req.targetDeviceId or bot_device(req.bot),
	})
end

-- The harness/model pinned for a bot's automatic chat titles: `{ bot,
-- harness, model?, reasoning? }` pins it, `{ bot, clear = true }` clears it so
-- the device's title settings then Auto apply. Written through
-- `SetBotTitleModel`; the bot's row comes back through `WatchBots`.
function M.set_bot_title_model(req: {
	bot: string,
	clear: boolean?,
	harness: string?,
	model: string?,
	reasoning: string?,
	targetDeviceId: string?,
}): any
	return ui.call("sessions.set_bot_title_model", {
		bot = req.bot,
		clear = if req.clear ~= nil then (if req.clear then "true" else "false") else nil,
		harness = req.harness,
		model = req.model,
		reasoning = req.reasoning,
		targetDeviceId = req.targetDeviceId or bot_device(req.bot),
	})
end

-- The MCP servers attached to a bot (issue #659): the whole set of server
-- ids, written through `SetBotMcpServers`. The bot's row comes back through
-- `WatchBots`.
function M.set_bot_mcp_servers(bot: string, servers: { string }): any
	return ui.call("sessions.set_bot_mcp_servers", { bot = bot, mcpServers = servers })
end

-- Whether a bot offers the engine's `development` workflow (issue #999),
-- written through `SetBotDevelopmentWorkflow`; the bot's row comes back
-- through `WatchBots`.
function M.set_bot_development_workflow(bot: string, enabled: boolean): any
	return ui.call("sessions.set_bot_development_workflow", { bot = bot, enabled = if enabled then "true" else "false" })
end

-- The bot's optional zeron tool profile (issue #659), written through
-- `SetBotToolProfile`: `profile` is `default` or `full`, or `categories` is
-- the whole list of enabled `plugins`/`templates`/`themes` groups.
function M.set_bot_tool_profile(req: {
	bot: string,
	profile: string?,
	categories: { string }?,
}): any
	return ui.call("sessions.set_bot_tool_profile", req)
end

-- The bot's name as its pane edits it (`RenameBot`): its row comes back
-- through `WatchBots`, as everything of a bot does.
function M.rename_bot(bot: string, name: string): any
	return ui.call("sessions.rename_bot", { bot = bot, name = name })
end

-- Archive a bot or bring it back (`SetBotArchived`): it leaves the Bots list
-- and `@`, and stands in Settings → Archived until restored. The row moves
-- through `WatchBots`; this reads again only for a fixture that does not.
function M.set_bot_archived(bot: string, archived: boolean): any
	return ui.call("sessions.set_bot_archived", { bot = bot, archived = if archived then "true" else "false" })
end

-- The projects a bot may work in (ADR 0013, issue #305), written from its own
-- settings: `LinkBotProject` / `UnlinkBotProject`, the app's calls (a link
-- widens where a bot's threads run, so no agent has it). The link lands on the
-- bot's row and comes back with `WatchBots`; the project itself stays the app's
-- project, so Settings → Devices → Projects lists the same one.
function M.link_bot_project(bot: string, project: string): any
	return ui.call("sessions.link_bot_project", { bot = bot, project = project })
end
function M.unlink_bot_project(bot: string, project: string): any
	return ui.call("sessions.unlink_bot_project", { bot = bot, project = project })
end

-- One more chat with a bot (`NewBotChat`, issue #180): its id. The chat runs
-- the bot's identity (`SetBotBinding`'s binding), so there is nothing else to
-- choose; its title is the bot's own name and a number unless `title` says.
function M.new_bot_chat(bot: string, title: string?, targetDeviceId: string?): any
	return ui.call("sessions.new_bot_chat", {
		bot = bot,
		title = title,
		-- (The bot's own device, so the chat is made by the engine that owns
		-- the bot rather than the local one — issue #1200.)
		targetDeviceId = targetDeviceId or bot_device(bot),
	})
end

function M.mention(chat: string, text: string, title: string?): any
	return ui.call("sessions.mention", { chat = chat, text = text, title = title })
end

function M.fork(source: string, parent: string?, id: string?, boundary: string?): any
	return ui.call("sessions.fork", { source = source, parent = parent, id = id, boundary = boundary })
end

-- How a device is called (`""` when it isn't known here).
function M.device_name(id: string?): string
	for _, d in M.now:get().devices or {} do
		if d.id == id then
			return d.name or ""
		end
	end
	return ""
end

function M.children(id: string?): { Child }
	if id == nil then
		return {}
	end
	return (M.now:get().children or {})[id] or {}
end

-- Everything below `id`, at every level, each chat once and in the order the
-- lists hold them (a parent before its children, siblings as their list has
-- them). The host's `children` is one level (src/sessions.rs: a chat under its
-- own `parentChatId`), and a workflow's review thread is a grandchild of the
-- conversation it belongs to -- a thread under the implement thread that did
-- the work, `crates/engine/src/rpc/workflows.rs`'s `open_review` (issue #374).
-- A list naming a chat twice shows it once, and a cycle in the parents ends the
-- walk: nothing is visited twice, so the tray cannot loop or double-count.
function M.descendants(id: string?): { Child }
	if id == nil then
		return {}
	end
	local lists = M.now:get().children or {}
	local out: { Child } = {}
	local seen: { [string]: boolean } = { [id] = true }
	local frontier = { id }
	while #frontier > 0 do
		local parent = table.remove(frontier, 1) :: string
		for _, c in lists[parent] or {} do
			if not seen[c.id] then
				seen[c.id] = true
				table.insert(out, c)
				table.insert(frontier, c.id)
			end
		end
	end
	return out
end

-- A chat `bot` actually has, for a read that needs one: a chat the person talks
-- to it in (the most recently moved one), else the chat its row still names as
-- its legacy conversation, else "". A bot may have no `conversation` at all
-- since issue
-- #425's Phase 3 — `CreateBot` makes none and `OpenBotConversation` refuses —
-- so keying such a read on that field alone reads the wrong chat (or none);
-- but a row written before `botKind` existed still has only that chat, and it
-- must keep working (the same no-kind fallback `Chat::is_bot_user_chat` and
-- `bot_sections.is_person_chat` use).
function M.chat_for_bot(bot: string?): string
	if bot == nil or bot == "" then
		return ""
	end
	local now = M.now:get()
	local best: string = ""
	local at = -1
	for _, list in { now.chats or {}, now.archived or {} } do
		for _, c in list do
			if (c :: any).bot == bot and (c :: any).bot_kind == "chat" then
				local u = c.updated or 0
				if u > at then
					best, at = c.id, u
				end
			end
		end
	end
	if best ~= "" then
		return best
	end
	-- (A legacy conversation: the chat the bot row names, whatever its kind —
	-- a row from before `botChatKind` carries none, and it is the only chat
	-- such a bot has.)
	local legacy: string? = nil
	for _, b in now.bots or {} do
		if b.id == bot then
			legacy = b.conversation
		end
	end
	if legacy ~= nil and legacy ~= "" then
		for _, list in { now.chats or {}, now.archived or {} } do
			for _, c in list do
				if c.id == legacy then
					return legacy :: string
				end
			end
		end
	end
	return ""
end

-- What a chat runs on, in words: its agent, and its device where that isn't
-- the one it was started from ("Codex · Build box"). Nil with nothing to say.
function M.ran_on(c: { [string]: any }): string?
	local now = M.now:get()
	local home: string? = nil
	if c.parent then
		for _, p in now.chats do
			if p.id == c.parent then
				home = p.device
				break
			end
		end
	end
	local said: { string } = {}
	if c.harness_name and c.harness_name ~= "" then
		table.insert(said, c.harness_name)
	end
	for _, d in now.devices or {} do
		if d.id == c.device then
			-- (A chat of its own: where it isn't this device.)
			local away = if home then home ~= d.id else not d.here
			if away and d.name and d.name ~= "" then
				table.insert(said, d.name)
			end
			break
		end
	end
	return if #said > 0 then table.concat(said, " · ") else nil
end

function M.archive(id: string)
	ui.call("sessions.archive", id):after(function() end, quietly())
end

function M.unarchive(id: string)
	ui.call("sessions.unarchive", id):after(function() end, quietly())
end

function M.rename(id: string, title: string)
	ui.call("sessions.rename", { id = id, title = title }):after(function() end, quietly())
end

function M.rename_project(id: string, name: string)
	ui.call("sessions.rename_project", { id = id, name = name }):after(function() end, quietly())
end

function M.set_project_icon(id: string, icon: ProjectIcon?): any
	local i = icon or {}
	return ui.call("sessions.set_project_icon", { id = id, emoji = i.emoji, image = i.image, hue = i.hue })
end

function M.rename_device(id: string, name: string): any
	return ui.call("sessions.rename_device", { id = id, name = name })
end

function M.remove_device(id: string): any
	return ui.call("sessions.remove_device", id)
end

-- (Settings → Projects says when it didn't go; the sidebar's editor doesn't.)
function M.rename_project_or_say(id: string, name: string): any
	return ui.call("sessions.rename_project", { id = id, name = name })
end

-- Its Crosspond conversation link (`zeron://open/chat/…`, the shipping app's,
-- so either opens it): a promise; refused while it can't be known yet.
function M.link(id: string): any
	return ui.call("sessions.link", id)
end
function M.delete(id: string): any
	return ui.call("sessions.delete", id)
end

function M.deleted_with(id: string): any
	return ui.call("sessions.deleted_with", id)
end

function M.collapse(id: string, folded: boolean)
	ui.invoke("sessions.collapse", { id = id, collapsed = folded })
end

function M.seen(id: string)
	ui.invoke("sessions.seen", id)
end

-- Mark a chat unread from one of its messages (the message menu's Mark
-- unread): its host engine counts the replies from there and every device
-- shows the badge and the unread separator at that message until it's seen.
function M.mark_unread(id: string, message: string)
	ui.invoke("sessions.mark_unread", { id = id, message = message })
end

function M.sleep(id: string, until_at: number?): any
	-- (`until` is Luau's word: a key spelled out.)
	return ui.call("sessions.sleep", { id = id, ["until"] = until_at })
end

-- Its turn stopped, wherever it runs (the composer's Stop): a promise.
function M.stop(id: string): any
	return ui.call("chat.interrupt", id)
end

function M.stop_waiting(id: string): any
	return ui.call("chat.stop_waiting", id)
end

function M.place(places: Places)
	ui.invoke("sessions.places", places)
end

-- Your own computers among the devices: not a Cloud session's machine (it
-- belongs to its session) and, with `computers_only`, not a phone. This
-- one first.
function M.computers(devices: { Device }?, computers_only: boolean?): { Device }
	local out: { Device } = {}
	for _, d in devices or {} do
		local phone = d.platform == "ios" or d.platform == "android"
		if not d.cloud and d.platform ~= "cloud" and not (computers_only and phone) then
			table.insert(out, if d.here then 1 else #out + 1, d)
		end
	end
	return out
end

return M
