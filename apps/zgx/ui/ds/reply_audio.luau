-- An audio file a reply names (`![alt](path)`) or a message carries: an
-- inline player with play/pause, a seek bar, and elapsed/total time.
--
-- Only a file the caller's audio provider resolves is drawn (dgx audio);
-- one that isn't audio, can't be read, or can't be decoded falls back to the
-- caller's node (a reply's quiet link line, or a sent file's chip).
--
-- One track plays at a time globally. The player polls the host's state while
-- it plays (`Media.sync`) and interpolates the position between polls, so
-- the bar moves smoothly without a timer per paused player.

local Icon = require("@self/icon")
local Slider = require("@self/slider")
local ReplyPicture = require("@self/reply_picture")
local Links = require("@ds/links")
local control = require("@self/control")
local locale = require("@self/locale")

local M = {}

export type Media = {
	resolve: (src: string) -> any?,
	fetch: (src: string) -> (),
	track: (src: string) -> string?,
	status: (track: string) -> any,
	sync: () -> (),
	play: (track: string, path: string) -> (),
	pause: (track: string) -> (),
	seek: (track: string, ms: number) -> (),
	stop: (track: string) -> (),
}

export type Props = {
	audio: Media,
	src: string,
	alt: string?,
	name: string?,
	open_link: ((target: string) -> ())?,
	link_menu: ((target: string) -> { Links.Entry }?)?,
	-- What to draw instead when the file can't be read or played (a sent
	-- attachment's chip; default: a quiet line linking to the path).
	fallback: Node?,
	-- A sent attachment is narrower than a reply's full column.
	compact: boolean?,
}

local function name_of(props: Props): string
	if props.name and props.name ~= "" then
		return props.name
	end
	if props.alt and props.alt ~= "" then
		return props.alt
	end
	return string.match(props.src, "([^/\\]+)$") or props.src
end

local function clock(ms: number): string
	local total = math.max(0, math.floor(ms / 1000))
	local h = math.floor(total / 3600)
	local m = math.floor(total / 60) % 60
	local s = total % 60
	if h > 0 then
		return string.format("%d:%02d:%02d", h, m, s)
	end
	return string.format("%d:%02d", m, s)
end

local function now_of(audio: Media, src: string): any
	local p = audio.resolve(src)
	if not p then
		return { state = "failed", error = locale.s("ds.reply_audio.not_audio") }
	end
	return p
end

local function follow(audio: Media, src: string)
	ui.effect(function()
		audio.fetch(src)
	end)
	ui.effect(function()
		local p = audio.resolve(src)
		if p and p.state == "failed" and p.retry then
			ui.after(math.max(0, p.retry - ui.now()), function()
				audio.fetch(src)
			end)
		end
	end)
end

local function fail(props: Props, why: string?): Node
	if props.fallback then
		return props.fallback
	end
	local open = props.open_link
	local asked = props.link_menu
	local name = name_of(props)
	return ReplyPicture.Line {
		icon = "action-play",
		words = locale.s("ds.reply_audio.not_shown", { name = name }),
		reason = ReplyPicture.plain(why),
		on_click = if open
			then function()
				open(props.src)
			end
			else nil,
		context_menu = if open or asked
			then Links.menu_for(props.src, function(): { Links.Entry }?
				local own = if asked then asked(props.src) else nil
				return own or Links.other(props.src, if open
					then function()
						open(props.src)
					end
					else nil)
			end)
			else nil,
	}
end

local Player = ui.component(function(props: {
	audio: Media,
	track: string,
	file: string,
	name: string,
	compact: boolean?,
}): Node
	local audio, track, name = props.audio, props.track, props.name
	local tick = ui.use_state(0)
	local ticking = ui.use_state(false)
	local gen = ui.use_state(0)
	local function st(): any
		tick:get()
		return audio.status(track)
	end
	local playing = function(): boolean
		return st().status == "playing"
	end
	ui.effect(function()
		if playing() and not ticking:peek() then
			ticking:set(true)
			local mine = gen:peek() + 1
			gen:set(mine)
			local function step()
				if gen:peek() ~= mine or not ticking:peek() then
					return
				end
				audio.sync()
				tick:set(tick:peek() + 1)
				if audio.status(track).status == "playing" then
					ui.after(100, step)
				else
					ticking:set(false)
				end
			end
			ui.after(100, step)
		elseif not playing() and ticking:peek() then
			ticking:set(false)
			gen:set(gen:peek() + 1)
		end
	end)
	local function toggle()
		if st().status == "playing" then
			audio.pause(track)
		else
			audio.play(track, props.file)
		end
	end
	local bar = ui.ref()
	local function duration(): number
		local d = st().duration or 0
		return if d > 0 then d else 0
	end
	local function fraction(): number
		local d = duration()
		if d <= 0 then
			return 0
		end
		return math.clamp((st().position or 0) / d, 0, 1)
	end
	local function seek_ms(ms: number)
		local d = duration()
		if d <= 0 then
			return
		end
		local v = math.clamp(ms, 0, d)
		audio.seek(track, v)
		tick:set(tick:peek() + 1)
	end
	local function at(local_x: number)
		seek_ms(math.clamp(local_x / math.max(1, bar.width or 1), 0, 1) * duration())
	end
	local held = ui.use_state(false)
	local focused = ui.use_state(false)
	local function label(): string
		if st().status == "playing" then
			return locale.s("ds.reply_audio.pause_named", { name = name })
		end
		return locale.s("ds.reply_audio.play_named", { name = name })
	end
	local seek_label = locale.s("ds.reply_audio.seek_named", { name = name })
	local ring = control.ring_when(function(): boolean
		return focused:get()
	end)
	return ui.row {
		class = "md-audio",
		w_full = true,
		max_w = if props.compact then 320 else 460,
		items = "center",
		gap = "$space.3",
		px = "$space.3",
		py = "$space.2",
		rounded = "$radius.lg",
		bg = "$zeron.prose.bubble.bg",
		border = 1,
		border_color = "$border",
		ui.button {
			w = 32,
			h = 32,
			p = 0,
			shrink = 0,
			rounded = "$radius.full",
			bg = "$hover",
			hover = { bg = "$pressed" },
			active = { bg = "$pressed" },
			cursor = "pointer",
			focus = control.ring,
			label = label,
			on_click = toggle,
			Icon {
				name = function(): any
					return if playing() then "pause" else "action-play"
				end,
				size = 14,
			},
		},
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$space.1",
			ui.text {
				name,
				literal = true,
				truncate = true,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.primary",
				weight = "$font.weight.medium",
			},
			ui.div {
				ref = bar,
				role = "slider",
				label = seek_label,
				min = 0,
				max = 1_000_000_000,
				step = 1,
				value = function(): number
					return st().position or 0
				end,
				value_text = function(): string
					return clock(st().position or 0) .. " / " .. clock(duration())
				end,
				on_change = function(v: number)
					seek_ms(v)
				end,
				focusable = true,
				focus = {},
				outline = ring.outline,
				outline_offset = ring.outline_offset,
				outline_color = ring.outline_color,
				on_focus = function()
					focused:set(true)
				end,
				on_blur = function()
					focused:set(false)
				end,
				cursor = "pointer",
				relative = true,
				h = 16,
				w_full = true,
				on_press = function(e: any)
					held:set(true)
					at(e.local_x or 0)
				end,
				on_pointer_move = function(e: any)
					if held:peek() then
						at(e.local_x or 0)
					end
				end,
				on_release = function()
					held:set(false)
				end,
				on_key = function(e: any): boolean
					local d = duration()
					if d <= 0 then
						return false
					end
					local step = d / 20
					local now = st().position or 0
					if e.key == "ArrowRight" or e.key == "ArrowUp" then
						seek_ms(now + step)
					elseif e.key == "ArrowLeft" or e.key == "ArrowDown" then
						seek_ms(now - step)
					elseif e.key == "Home" then
						seek_ms(0)
					elseif e.key == "End" then
						seek_ms(d)
					else
						return false
					end
					return true
				end,
				ui.div {
					absolute = true,
					left = 0,
					right = 0,
					top = 6,
					h = 4,
					rounded = "$radius.full",
					bg = "$zeron.switch.track",
					pointer_events = "none",
				},
				ui.div {
					absolute = true,
					left = 0,
					top = 6,
					h = 4,
					rounded = "$radius.full",
					bg = "$zeron.switch.on",
					pointer_events = "none",
					w = function(): number
						return fraction() * (bar.width or 0)
					end,
				},
				ui.div {
					absolute = true,
					top = 1,
					left = 0,
					w = 14,
					h = 14,
					rounded = "$radius.full",
					bg = "$zeron.switch.knob",
					shadow = "$zeron.switch.knob_lift",
					border = 1,
					border_color = "$border.subtle",
					pointer_events = "none",
					x = function(): number
						return fraction() * math.max(0, (bar.width or 0) - 14)
					end,
				},
			},
		},
		ui.column {
			shrink = 0,
			items = "end",
			gap = 0,
			ui.text {
				(function(): string
					local d = duration()
					local pos = math.clamp(st().position or 0, 0, if d > 0 then d else math.huge)
					return `{clock(pos)} / {clock(d)}`
				end),
				tabular = true,
				text_size = "$font.size.xs",
				line_height = "$font.line.xs",
				color = "$text.tertiary",
			},
		},
	}
end)

return ui.component(function(props: Props): Node
	local audio = props.audio
	local src = props.src
	follow(audio, src)
	local name = name_of(props)
	local track = audio.track(src) or src
	return ui.presence(function(): string
		local p = now_of(audio, src)
		if p.state == "failed" then
			return "failed"
		end
		if p.state ~= "ready" or not p.src then
			return "loading"
		end
		if audio.status(track).status == "error" then
			return "error"
		end
		return "ready"
	end, function(kind: string): Node
		if kind == "failed" then
			return fail(props, now_of(audio, src).error)
		end
		if kind == "error" then
			return fail(props, audio.status(track).error)
		end
		if kind == "loading" then
			return ui.row {
				class = "md-audio",
				w_full = true,
				max_w = if props.compact then 320 else 460,
				h = 72,
				items = "center",
				gap = "$space.3",
				px = "$space.3",
				rounded = "$radius.lg",
				bg = "$zeron.prose.bubble.bg",
				border = 1,
				border_color = "$border",
				color = "$text.tertiary",
				ui.row {
					opacity = 0.55,
					color = "$text.tertiary",
					Icon { name = "action-play", size = 18 },
				},
				ui.text {
					locale.t("ds.reply_audio.loading", { name = name }),
					truncate = true,
					text_size = "$font.size.sm",
					color = "$text.tertiary",
				},
			}
		end
		local p = now_of(audio, src)
		return Player {
			audio = audio,
			track = track,
			file = p.src :: string,
			name = name,
			compact = props.compact,
		}
	end, { w_full = true, min_w = 0 })
end)
