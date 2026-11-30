-- The same conversation as `bot_conversation_fixture.luau`, in the rows a bot
-- conversation had before issue #55: no `speaker` (so no card, no header), no
-- `turn`, no `notice` — a machine's label as the bubble's first line, another
-- bot's mail as the person's bubble with a sender line over it, the reply as
-- free-floating markdown. Kept beside the after picture: `compare/`.
--
-- Here, beside app.luau, as a mounted script loads modules from its own
-- directory down.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local T = require("@ds/transcript")

local REPLY = [[The parser fix is in, and the fuzz run that failed yesterday passes.

**What changed:**
- `parse_label` reads the bracket's inner text in one pass, so a `]` inside a quoted name no longer closes it.
- The fixture at `crates/proto/fixtures/labels.json` carries the two cases that broke.

```rust
fn parse_label(text: &str) -> Option<(String, &str)> {
    let inner = text.strip_prefix('[')?.strip_suffix(']')?;
    Some((inner.to_owned(), text))
}
```

Nothing else moved: the runner's golden files are byte-identical.]]

local function groups(live: boolean): { any }
	return {
		{
			id = "g:t1",
			kind = "tools",
			summary = "Thought process",
			live = live,
			tools = {
				{
					id = "t1",
					kind = "thought",
					verb = "Thought process",
					call = "The fuzz case is a label with a bracket in the name.",
					prose = true,
				},
			},
		},
		{
			id = "g:t2",
			kind = "tools",
			summary = "Ran 2 commands",
			live = live,
			tools = {
				{ id = "t2", kind = "exec", verb = "Ran", target = "cargo test -p zeron-proto labels" },
				{ id = "t3", kind = "exec", verb = "Ran", target = "cargo run -p zeron-fuzz -- --seed 41" },
			},
		},
	}
end

-- Its reply as the host gives it: its words, then the work it did.
local function tale(live: boolean): { any }
	local blocks = groups(live)
	if not live then
		table.insert(blocks, 1, { id = "p1", kind = "text", text = REPLY })
	end
	return blocks
end

local streaming = ui.state("test_bot_card_streaming", false)

local messages = ui.computed(function(): { any }
	local live = streaming:get()
	return {
		{ id = "p1", role = "user", text = "Morning, Ada. Did the parser fix land?", at = "9:02 AM", copy = "Morning, Ada. Did the parser fix land?" },
		{ id = "n1", role = "user", text = "[result for pond parser]\n\nThe fuzz run passed.", at = "9:04 AM" },
		{ id = "a1", role = "assistant", text = "", blocks = tale(live), streaming = live, started = ui.now() / 1000, at = if live then nil else "9:05 AM", copy = if live then nil else REPLY },
		{
			id = "p2",
			role = "user",
			text = "Ada — the fixture needs the new name, and the notes are stale.",
			sender = { chat = "", title = "Pond" },
			at = "9:10 AM",
			copy = "Ada — the fixture needs the new name, and the notes are stale.",
		},
		{ id = "a2", role = "assistant", text = "On it: the fixture renamed, the notes brought up to date.", at = "9:11 AM", copy = "On it: the fixture renamed, the notes brought up to date." },
	}
end)

return ui.column {
	w_full = true,
	h_full = true,
	ui.presence(function(): string
		return "one"
	end, function(): Node
		return T.Transcript {
			messages = messages,
			measure = 760,
		}
	end),
}
