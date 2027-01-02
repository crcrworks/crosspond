-- A conversation's prompts as ticks down its trailing edge: a minimap of the
-- person's turns (crates/ui/src/rail.rs, message-rail). One tick per prompt;
-- the turns in view (or the one being read) are lit, hover grows the ticks
-- near the pointer and shows a card with the prompt and the opening of its
-- reply, and a click scrolls the transcript to that prompt. A chat with one
-- exchange shows nothing (a minimap of one exchange is noise, not
-- navigation), and a narrow view hides it (`RAIL_MIN_CONTAINER_WIDTH`).
--
-- The rail sits inboard of the floating scrollbar (ds/rail), opening its card
-- to the left. Its ticks are a capped window over the conversation when there
-- are more than fit: the window follows the prompts on screen, and the wheel
-- over the rail scrolls its ticks by hand while the pointer is on them.
--
-- `MessageRail { messages, offset, sized, view, row_span, top_row, jump }`

local Annotation = require("@self/annotation")
local AttachmentMentions = require("@self/attachment_mentions")
local HoverCard = require("@self/hover_card")
local Icon = require("@self/icon")
local Mark = require("@self/mark")
local MarkdownFind = require("@self/markdown_find")
local look = require("@self/look")
local locale = require("@self/locale")

export type Tick = {
	message_id: string,
	index: number,
	prompt: string,
	sender: { chat: string, title: string }?,
	reply: string?,
}

export type Props = {
	messages: any,
	offset: State<number>,
	sized: () -> number,
	view: () -> { y: number?, w: number?, h: number? },
	band_top: () -> number,
	band_bottom: () -> number,
	row_span: (string) -> (number?, number?),
	top_row: () -> number,
	chat_of: ((string) -> { title: string?, mark: string? }?)?,
	jump: (string) -> (),
}

local M = {}

-- Geometry from the retired rail (crates/ui/src/rail.rs).
local MIN_WIDTH = 768
local TICK_SPACING = 8
local TICK_SLOT = 10
local HEIGHT_SHARE = 0.7
local MAX_HEIGHT = 640
local EDGE_FADE = 24
local HIT_WIDTH = 32
local SIDE_INSET = 16
local CARD_W = 280
local PREVIEW_SOURCE_BYTES = 2048

local function rail_visible(width: number): boolean
	return width >= MIN_WIDTH
end

local function rail_height(n: number): number
	if n <= 1 then
		return 0
	end
	return (n - 1) * TICK_SPACING
end

local function rail_window(content: number, band: number): number
	local most = math.max(TICK_SLOT * 4, math.min(MAX_HEIGHT, band * HEIGHT_SHARE))
	return math.min(content, most)
end

local function tick_offset(ix: number, n: number, height: number): number
	if n <= 1 then
		return 0
	end
	return math.min(ix, n - 1) / (n - 1) * height
end

local function tick_at(n: number, height: number, y: number): number?
	if n <= 0 then
		return nil
	end
	if n == 1 then
		return 0
	end
	local step = height / (n - 1)
	local ix = math.floor(y / step + 0.5)
	return math.clamp(ix, 0, n - 1)
end

local function tick_width(distance: number?): number
	if distance == 0 then
		return 24
	elseif distance == 1 then
		return 16
	elseif distance == 2 then
		return 10
	end
	return 8
end

local function active_tick(ticks: { Tick }, top_row: number): number
	local active = 0
	local found = false
	for ix, tick in ticks do
		if tick.index <= top_row then
			active = ix - 1
			found = true
		else
			break
		end
	end
	return if found then active else 0
end

-- How far the rail's own scroll must move so the span from `top` to
-- `bottom` sits inside the window with a margin (or its top when the span is
-- taller than the window).
local function follow_scroll(
	scroll: number,
	window: number,
	content: number,
	top: number,
	bottom: number,
	margin: number
): number
	local limit = math.max(0, content - window)
	margin = math.min(margin, math.max(0, (window - (bottom - top)) / 2))
	local out = scroll
	if bottom + margin > scroll + window then
		out = bottom + margin - window
	elseif top - margin < scroll then
		out = top - margin
	end
	return math.clamp(out, 0, limit)
end

local function trim(text: string): string
	return (string.gsub(text, "^%s*(.-)%s*$", "%1"))
end

-- The routing header another chat's message carries (proto/agent_messages.rs
-- `agent_message_sender`): the sender and the words under it, or the text
-- as typed.
local function routing_sender(text: string): (string, { chat: string, title: string }?)
	local prefix = "[Message from Crosspond chat "
	if string.sub(text, 1, #prefix) ~= prefix then
		return text, nil
	end
	local marker = "]\n\n"
	local close = string.find(text, marker, #prefix + 1, true)
	if not close then
		return text, nil
	end
	local header = string.sub(text, #prefix + 1, close - 1)
	local body = string.sub(text, close + #marker)
	local phrases = {
		". Reply to it with the Crosspond `send_message` tool, chat ",
		". Your final reply goes back to it by itself: don't message it to report. Chat ",
		". This is a notice: no reply is needed, and none should be sent. Chat ",
	}
	local best, phrase = nil, nil
	for _, p in phrases do
		local at = string.find(header, p, 1, true)
		if at and (best == nil or at > best) then
			best, phrase = at, p
		end
	end
	if not best or not phrase then
		return text, nil
	end
	local label = string.sub(header, 1, best - 1)
	local id = string.sub(header, best + #phrase)
	if string.sub(id, -1) ~= "." then
		return text, nil
	end
	id = string.sub(id, 1, -2)
	local title = label
	local bare = string.match(label, "^(.*) %(([^%(]-)%)$")
	if bare then
		local short = string.match(label, "(%([^%(]-)%)$")
		if short and string.sub(short, 2, -2) ~= "" and string.sub(id, 1, #short - 2) == string.sub(short, 2, -2) then
			title = bare
		end
	end
	title = trim((string.gsub(title, "%s+", " ")))
	return body, { chat = id, title = title }
end

local function strip_host(text: string): string
	local trailers = {
		"Attached images (local files — open them to view):",
		"Selected from this conversation:",
		"Review comments (each cites the workspace file and line it belongs to):",
		"Comments on the diff (each cites the file and line it belongs to; L = line number in the original file, R = in the changed file):",
		"Chats attached:",
	}
	for _, header in trailers do
		local marker = "\n\n" .. header
		local at = string.find(text, marker, 1, true)
		if at then
			text = string.sub(text, 1, at - 1)
		elseif string.sub(text, 1, #header + 2) == header .. "\n" then
			text = ""
		end
	end
	if text == "See the attached image(s)." or text == "See the attached file(s)." then
		return ""
	end
	return text
end

local function plain_words(text: string): string
	text = strip_host(text)
	-- A browse pick's token links to nothing a preview can open: its label.
	text = string.gsub(text, "%[([^%]\n]-)%]%(zeron%-annotation:[^%)]*%)", "%1")
	-- Attachments mentioned by their canonical links, and the legacy form.
	text = AttachmentMentions.prompt(text)
	text = string.gsub(text, "%(attachment: ([^%)\n]+)%)", "%1")
	return trim(text)
end

local function attachment_label(m: any): string
	local files, all_images = 0, true
	for _, a in m.attachments or {} do
		local kind = a.kind
		if kind == "image" or kind == "audio" or kind == "file" then
			files += 1
			if kind ~= "image" then
				all_images = false
			end
		end
	end
	if files == 0 then
		return ""
	end
	local kind = if all_images then "image" else "file"
	if files == 1 then
		return locale.s(if kind == "image" then "ds.transcript.rail_attached_image" else "ds.transcript.rail_attached_file")
	end
	return locale.s(
		if kind == "image" then "ds.transcript.rail_attached_images" else "ds.transcript.rail_attached_files",
		{ n = files }
	)
end

local function extract_ticks(messages: any): { Tick }
	local out: { Tick } = {}
	local n = messages:len()
	local i = 1
	while i <= n do
		local m = messages:at(i)
		if m and m.role == "user" then
			local body, routed = routing_sender(m.text or "")
			local prompt = plain_words(body)
			if prompt == "" then
				prompt = attachment_label(m)
			end
			local reply: string? = nil
			local j = i + 1
			while j <= n do
				local r = messages:at(j)
				if not r or r.role == "user" then
					break
				end
				if r.role == "assistant" then
					local words = plain_words(r.text or "")
					if words ~= "" then
						reply = words
						break
					end
				end
				j += 1
			end
			table.insert(out, {
				message_id = m.id,
				index = i,
				prompt = prompt,
				sender = m.sender or routed,
				reply = reply,
			})
		end
		i += 1
	end
	return out
end

-- ---------------------------------------------------------------------------
-- A preview's Markdown flattened to prose (rail.rs `preview_runs`).
-- ---------------------------------------------------------------------------

type InlineRun = { text: string, bold: boolean?, italic: boolean?, code: boolean?, strike: boolean?, link: boolean? }

local function copy_run(r: any, bold: boolean?): InlineRun
	return {
		text = if type(r.x) == "string" then r.x else "",
		bold = r.b or bold,
		italic = r.i,
		code = r.c,
		strike = r.s,
		link = r.a ~= nil,
	}
end

local function push_inline(runs: { InlineRun }, inlines: { any }, bold: boolean?)
	for _, r in inlines or {} do
		if r.img then
			table.insert(runs, copy_run({ x = if type(r.x) == "string" and r.x ~= "" then r.x else (string.match(r.img, "([^/]+)$") or r.img), b = r.b, i = r.i, c = r.c, s = r.s }, bold))
		elseif type(r.x) == "string" then
			table.insert(runs, copy_run(r, bold))
		end
	end
end

local function first_code_line(block: any): string?
	if not block then
		return nil
	end
	if block.t == "code" then
		for line in string.gmatch(block.text or "", "[^\n]*") do
			local cut = trim(line)
			if cut ~= "" then
				return cut
			end
		end
		return nil
	elseif block.t == "quote" then
		for _, child in block.b or {} do
			local line = first_code_line(child)
			if line then
				return line
			end
		end
	elseif block.t == "ul" or block.t == "ol" then
		for _, item in block.items or {} do
			for _, child in item do
				local line = first_code_line(child)
				if line then
					return line
				end
			end
		end
	end
	return nil
end

local function push_block(block: any, runs: { InlineRun })
	local t = block.t
	if t == "p" then
		push_inline(runs, block.s, false)
	elseif t == "h" then
		push_inline(runs, block.s, true)
	elseif t == "ul" or t == "ol" then
		for _, item in block.items or {} do
			for _, child in item do
				push_block(child, runs)
			end
		end
	else
		-- A fence, quote, table or rule would spend the card's few lines on
		-- its least telling part.
		return
	end
	table.insert(runs, { text = " " })
end

local function is_space(cp: number): boolean
	return cp == 32
		or (cp >= 9 and cp <= 13)
		or cp == 0x85
		or cp == 0xA0
		or cp == 0x1680
		or (cp >= 0x2000 and cp <= 0x200A)
		or cp == 0x2028
		or cp == 0x2029
		or cp == 0x202F
		or cp == 0x205F
		or cp == 0x3000
end

local function collapse(runs: { InlineRun }): { InlineRun }
	local out: { InlineRun } = {}
	local space = false
	for _, run in runs do
		local chars = {}
		local text = ""
		for _, cp in utf8.codes(run.text) do
			local ch = utf8.char(cp)
			if is_space(cp) then
				space = #out > 0 or #chars > 0
			else
				if space then
					if #chars == 0 then
						table.insert(out, { text = " " })
					else
						table.insert(chars, " ")
					end
					space = false
				end
				table.insert(chars, ch)
			end
		end
		text = table.concat(chars)
		if #text > 0 then
			table.insert(out, {
				text = text,
				bold = run.bold,
				italic = run.italic,
				code = run.code,
				strike = run.strike,
				link = run.link,
			})
		end
	end
	return out
end

local function preview_runs(source: string): { InlineRun }
	local text = source
	if #text > PREVIEW_SOURCE_BYTES then
		local cut = PREVIEW_SOURCE_BYTES
		while cut > 0 do
			local piece = string.sub(text, 1, cut)
			if utf8.len(piece) then
				text = piece
				break
			end
			cut -= 1
		end
	end
	local blocks = MarkdownFind.parse(text, { breaks = true })
	local runs: { InlineRun } = {}
	for _, block in blocks do
		push_block(block, runs)
	end
	local prose = false
	for _, run in runs do
		if trim(run.text) ~= "" then
			prose = true
			break
		end
	end
	if not prose then
		runs = {}
		for _, block in blocks do
			local line = first_code_line(block)
			if line then
				table.insert(runs, { text = line, code = true })
				break
			end
		end
	end
	return collapse(runs)
end

-- A preview's Markdown as rich text at the card's size: styling kept, block
-- structure flattened (preview_runs above), inline code on its wash.
local function Preview(props: { source: string, color: string, size: string, lines: number })
	local runs = preview_runs(props.source)
	if #runs == 0 then
		return nil
	end
	local spans: { any } = {}
	for _, run in runs do
		local span: { [any]: any } = { run.text, literal = true }
		if run.bold then
			span.weight = ui.raw(600, "semibold; a span's weight takes no token")
		end
		if run.italic then
			span.italic = true
		end
		if run.strike then
			span.strike = true
		end
		if run.link then
			span.underline = true
			span.underline_offset = 3
		end
		if run.code then
			span.font = look.code_family()
			span.bg = "$zeron.prose.code_wash"
			span.color = look.accented_ink("$text.primary")
			span.padding = { 2, 0 }
			span.radius = ui.raw(3.5, "the preview card's inline code corner")
		end
		table.insert(spans, ui.span(span))
	end
	local rich: { [any]: any } = {
		color = props.color,
		text_size = props.size,
		line_height = props.size,
		wrap = true,
		lines = props.lines,
		truncate = true,
	}
	for _, span in spans do
		table.insert(rich, span)
	end
	return ui.rich(rich)
end

-- ---------------------------------------------------------------------------
-- The rail
-- ---------------------------------------------------------------------------

return ui.component(function(props: Props): Node
	local hover = ui.use_state(nil :: number?)
	local scroll = ui.use_state(0)
	local last_follow = ui.use_state("")
	local card_h = ui.use_state(120)

	local ticks = ui.computed(function(): { Tick }
		return extract_ticks(props.messages)
	end)

	local function geometry()
		local ticks_now = ticks:get()
		local n = #ticks_now
		local view = props.view()
		local width = view.w or 0
		local view_h = if (view.h or 0) > 0 then (view.h :: number) else 600
		local band_top = props.band_top()
		local band_bottom = props.band_bottom()
		local band = math.max(0, view_h - band_top - band_bottom)
		local height = rail_height(n)
		local content = height + TICK_SLOT
		local window_h = rail_window(content, band)
		local scrolls = content > window_h + 0.5
		return {
			ticks = ticks_now,
			n = n,
			width = width,
			view = view,
			view_h = view_h,
			band_top = band_top,
			band_bottom = band_bottom,
			band = band,
			height = height,
			content = content,
			window_h = window_h,
			scrolls = scrolls,
		}
	end

	-- Which ticks are in view (their row spans overlap the inset viewport),
	-- or the active one when none are.
	local info = ui.computed(function()
		local st = geometry()
		-- (A scroll or a row measuring again changes where the ticks are.)
		props.offset:get()
		props.sized()
		local view = props.view()
		local list_y = view.y or 0
		local list_h = if (view.h or 0) > 0 then (view.h :: number) else st.view_h
		local view_top = list_y + st.band_top
		local view_bottom = list_y + list_h - st.band_bottom
		local top_row = props.top_row()
		local active = active_tick(st.ticks, top_row)
		local lit: { boolean } = {}
		local any = false
		for ix, tick in st.ticks do
			local top, bottom = props.row_span(tick.message_id)
			local inside = top ~= nil and bottom ~= nil and bottom > view_top and top < view_bottom
			lit[ix] = inside
			any = any or inside
		end
		local first_lit: number?, last_lit: number? = nil, nil
		for ix, inside in lit do
			if inside or (not any and ix - 1 == active) then
				if first_lit == nil then
					first_lit = ix - 1
				end
				last_lit = ix - 1
			end
		end
		st.active = active
		st.lit = lit
		st.any = any
		st.first_lit = first_lit
		st.last_lit = last_lit
		st.visible = rail_visible(st.width) and st.n >= 2
		return st
	end)

	-- The rail's own scroll follows the prompts on screen, unless the pointer
	-- is on it (then a wheel scroll stays where it was put).
	local follow = ui.computed(function()
		local st = info:get()
		local hi = hover:get()
		if not st.visible or not st.scrolls or (hi ~= nil and hi < st.n) then
			return nil
		end
		if st.first_lit == nil or st.last_lit == nil then
			return nil
		end
		local first = st.ticks[(st.first_lit :: number) + 1]
		local last = st.ticks[(st.last_lit :: number) + 1]
		-- (The window is part of the key: if the band settles larger after the
		-- first frame the rail follows again instead of keeping a scroll past
		-- its new end.)
		local key = first.message_id
			.. "\0"
			.. last.message_id
			.. "\0"
			.. tostring(math.floor(st.window_h + 0.5))
		local top = tick_offset(st.first_lit :: number, st.n, st.height)
		local bottom = tick_offset(st.last_lit :: number, st.n, st.height) + TICK_SLOT
		local target = follow_scroll(scroll:peek(), st.window_h, st.content, top, bottom, EDGE_FADE)
		return { key = key, target = target }
	end)
	ui.effect(function()
		local f = follow:get()
		if not f or last_follow:peek() == f.key then
			return
		end
		last_follow:set(f.key)
		scroll:set(f.target)
	end)
	-- A band that grew clamps a hand-scrolled rail back into its window.
	ui.effect(function()
		local st = info:get()
		local limit = math.max(0, st.content - st.window_h)
		if scroll:get() > limit then
			scroll:set(limit)
		end
	end)

	local function pointer_tick(local_y: number): number?
		local st = info:get()
		if not st.visible then
			return nil
		end
		local body_top = (st.band - st.window_h) / 2
		local inside = local_y >= body_top and local_y <= body_top + st.window_h
		if not inside then
			return nil
		end
		local y = (local_y - body_top) + scroll:peek() - TICK_SLOT / 2
		return tick_at(st.n, st.height, y)
	end

	local function move_at(local_y: number)
		local ix = pointer_tick(local_y)
		if ix ~= hover:peek() then
			hover:set(ix)
		end
	end

	local function jump(ix: number)
		local st = info:get()
		local tick = st.ticks[ix + 1]
		if tick then
			props.jump(tick.message_id)
		end
	end

	local function card_for(ix: number): Node?
		local st = info:get()
		local tick = st.ticks[ix + 1]
		if not tick then
			return nil
		end
		local now = if props.chat_of and tick.sender and tick.sender.chat then props.chat_of(tick.sender.chat) else nil
		local title = if now and now.title and now.title ~= "" then now.title else (if tick.sender then tick.sender.title else "")
		local mark = if now then now.mark else nil
		local sender_node: Node? = nil
		if tick.sender then
			sender_node = ui.row {
				gap = ui.raw(6, "Crosspond's caption gap"),
				items = "center",
				min_w = 0,
				max_w = "80%",
				text_size = "$font.size.xs",
				color = "$text.secondary",
				selectable = false,
				ui.text { locale.t("ds.transcript.message_from"), shrink = 0 },
				ui.row {
					gap = ui.raw(5, "Crosspond's caption mark-to-name gap"),
					items = "center",
					min_w = 0,
					shrink = 0,
					if mark then
						ui.div {
							aria_hidden = true,
							Mark { name = mark :: any, size = 14, bare = true },
						}
					else
						ui.div {
							aria_hidden = true,
							Icon { name = "chat-round-line", size = 14 },
						},
					ui.text {
						title,
						literal = true,
						truncate = true,
						weight = "$font.weight.medium",
					},
				},
			}
		end
		local prompt = if tick.prompt ~= "" then tick.prompt else nil
		local prompt_node = if prompt then Preview { source = prompt, color = "$text.primary", size = "$font.size.sm", lines = 3 } else nil
		local reply_node = if tick.reply then Preview { source = tick.reply, color = "$text.secondary", size = "$font.size.xs", lines = 4 } else nil
		if not sender_node and not prompt_node and not reply_node then
			return nil
		end
		return HoverCard.Card {
			w = CARD_W,
			p = "$space.2",
			gap = ui.raw(6, "the card's lines sit close"),
			sender_node,
			prompt_node,
			reply_node,
		}
	end

	local function fade(): { number }
		local st = info:get()
		local at = scroll:get()
		if not st.scrolls then
			return { 0, 0 }
		end
		return {
			if at > 0.5 then EDGE_FADE else 0,
			if at + st.window_h < st.content - 0.5 then EDGE_FADE else 0,
		}
	end

	-- The windowed tick rows, derived from the scroll, the view and the
	-- pointer (only the ticks inside the rail's own window are built).
	type Row = { key: string, y: number, color: string, width: number }
	local rows = ui.computed(function(): { Row }
		local st = info:get()
		local at = scroll:get()
		local raw_hi = hover:get()
		local hi = if raw_hi ~= nil and raw_hi < st.n then raw_hi else nil
		local out: { Row } = {}
		if st.n < 2 then
			return out
		end
		local top = at - TICK_SLOT
		local bottom = at + st.window_h + TICK_SLOT
		for ix = 0, st.n - 1 do
			local y = tick_offset(ix, st.n, st.height) - at
			if y + TICK_SLOT > top and y < bottom then
				local distance = if hi ~= nil then math.abs(hi - ix) else nil
				local lit = st.lit[ix + 1] or (not st.any and ix == st.active)
				local color = if hi == ix
					then "$text.primary"
					elseif lit then "$text.secondary"
					else "$border.strong"
				table.insert(out, {
					key = st.ticks[ix + 1].message_id,
					y = y,
					color = color,
					width = tick_width(distance),
				})
			end
		end
		return out
	end)

	return ui.show(function(): boolean
		return info:get().visible
	end, function(): Node
		local function tick_row(r: Row): Node
			return ui.div {
				absolute = true,
				left = 0,
				top = ui.raw(r.y, "a tick's place in the rail's window"),
				w_full = true,
				h = TICK_SLOT,
				pointer_events = "none",
				ui.row {
					w_full = true,
					h = TICK_SLOT,
					justify = "end",
					items = "center",
					ui.div {
						h = 2,
						w = ui.raw(r.width, "a tick grows toward the pointer"),
						rounded = ui.raw(1, "a tick is a 2-point bar rounded at its ends"),
						bg = r.color,
					},
				},
			}
		end

		local body = ui.div {
			w = HIT_WIDTH,
			h = function(): number
				return info:get().window_h
			end,
			relative = true,
			overflow = "clip",
			fade = fade,
			pointer_events = "none",
			ui.each(rows, tick_row, {
				key = function(r: Row): string
					return r.key
				end,
			}),
		}

		local card = ui.show(function(): boolean
			local st = info:get()
			local ix = hover:get()
			return ix ~= nil and ix >= 0 and ix < st.n and st.band > 0
		end, function(): Node
			return ui.div {
				id = "message-rail-card",
				absolute = true,
				right = ui.raw(HIT_WIDTH + 4, "clear of the rail's hit strip"),
				top = function(): number
					local st = info:get()
					local ix = hover:get() or 0
					local at = scroll:get()
					local body_top = (st.band - st.window_h) / 2
					local center = body_top + tick_offset(ix, st.n, st.height) - at + TICK_SLOT / 2
					local h = card_h:get()
					local most = math.max(0, st.band - h)
					return math.clamp(center - h / 2, 0, most)
				end,
				w = CARD_W,
				pointer_events = "none",
				on_resize = function(size: { w: number, h: number })
					if card_h:peek() ~= size.h then
						card_h:set(size.h)
					end
				end,
				ui.presence(function(): string?
					local st = info:get()
					local ix = hover:get()
					if ix == nil or ix < 0 or ix >= st.n then
						return nil
					end
					local tick = st.ticks[ix + 1]
					if not tick then
						return nil
					end
					local has = tick.sender ~= nil or tick.prompt ~= "" or tick.reply ~= nil
					if not has then
						return nil
					end
					-- (A streaming reply or a changed prompt rebuilds the
					-- card's content; the hovered tick's place stays.)
					return tostring(ix)
						.. ":"
						.. tick.message_id
						.. ":"
						.. tostring(#tick.prompt)
						.. ":"
						.. tostring(if tick.reply then #tick.reply else -1)
				end, function(key: string): Node
					local ix = tonumber(string.match(key, "^(%d+):")) or 0
					local node = card_for(ix)
					return node or ui.div { w = 0, h = 0 }
				end, { pointer_events = "none" }),
			}
		end)

		return ui.div {
			id = "message-rail",
			-- Pointer-only: Tab goes through the messages, never the rail.
			focusable = false,
			absolute = true,
			right = SIDE_INSET,
			top = function(): number
				return info:get().band_top
			end,
			w = HIT_WIDTH,
			h = function(): number
				return info:get().band
			end,
			relative = true,
			cursor = "pointer",
			on_wheel = function(e: WheelEvent): boolean?
				local s = info:get()
				if not s.scrolls then
					return nil
				end
				if e.dy ~= 0 then
					local limit = math.max(0, s.content - s.window_h)
					scroll:set(math.clamp(scroll:peek() + e.dy, 0, limit))
				end
				return true
			end,
			on_pointer_move = function(e: PointerEvent)
				move_at(e.local_y or 0)
			end,
			on_press = function(e: PointerEvent)
				move_at(e.local_y or 0)
			end,
			on_click = function()
				local ix = hover:peek()
				local s = info:get()
				if ix ~= nil and ix < s.n then
					jump(ix)
				end
			end,
			on_hover = function(inside: boolean)
				if not inside then
					hover:set(nil)
				end
			end,
			ui.column {
				w_full = true,
				h_full = true,
				relative = true,
				justify = "center",
				items = "end",
				pointer_events = "none",
				card,
				body,
			},
		}
	end)
end)
