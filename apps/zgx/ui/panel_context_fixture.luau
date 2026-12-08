-- Real shell, panel tabs and composers over the in-memory files host.
require("@app/files_stub")
local shell = require("@app/shell_fixture")
local Panel = require("@app/screens/panel")
local lanes = require("@app/screens/chat/lanes")
local shared = require("@app/screens/chat/shared")
local state = require("@app/screens/panel/state")

ui.command { id = "context.file", title = "Open context file", run = function()
	Panel.open_file("a1", "notes.md")
end }
ui.command { id = "context.side", title = "Open source side chat", run = function()
	lanes.open("a1", { kind = "side_chat", id = "s1", title = "Look into the flake" })
end }
ui.command { id = "context.other", title = "Open destination side chat", run = function()
	lanes.open("a1", { kind = "side_chat", id = "s2", title = "Write the changelog" })
end }
ui.command { id = "context.unsent", title = "Open unsent side chat", run = function()
	lanes.new_side_chat("a1")
end }
ui.command { id = "context.pick", title = "Pick another file in the existing tab", run = function()
	local Files = require("@app/screens/files")
	for _, tab in state.of("chat:a1").tabs do
		if tab.kind == "files" then
			Files.show_in_tab(tab.id, "long.txt")
		end
	end
end }
-- A task of a1 holding a thread that asks the person (issue #424's review):
-- the deck's Tasks tab is drawn by every composer, so the side-chat lane
-- tab's has to answer a press there as the chat page's does.
ui.command { id = "context.task_asks", title = "a1's task holds a thread that asks", run = function()
	local sessions = require("@account/sessions")
	local tasks = require("@account/tasks")
	local at = os.time()
	local now = table.clone(sessions.now:peek() :: any)
	local children = table.clone(now.children or {})
	children.s1 = {
		{ id = "k80", parent = "s1", title = "the task's own thread", device = "mac", status = "input", child_kind = "subagent", since = at - 30, updated = at - 30, created = at - 900 },
	}
	now.children = children
	sessions.now:set(now)
	tasks.seed("s1", {
		{
			id = "tk80", bot = "ada", chat = "s1", title = "Ship the invoice import",
			status = "inProgress", open = true, criteria = {},
			threads = { { id = "k80", chat = "k80", added = at - 900 } },
			created = at - 900, updated = at - 30, closed = 0,
		},
	})
	ui.shared("chat.ask_details", {} :: { [string]: any }):set({ k80 = { request = "r80", kind = "approval", command = "cargo fuzz run parse80" } })
	ui.shared("chat.asks", {} :: { [string]: string }):set({ k80 = "approval" })
end }

local snapshot = ui.state("context.snapshot", {} :: any)
ui.command { id = "context.snapshot", title = "Read context drafts and tabs", run = function()
	snapshot:set({
		main = shared.peek_cargo("a1"),
		side = shared.peek_cargo("s2"),
		source = shared.peek_cargo("s1"),
		tabs = state.of("chat:a1"),
	})
end }

return shell
