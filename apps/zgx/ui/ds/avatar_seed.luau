-- The seeded materials of a placeholder avatar (`ds/avatar`): the three
-- palette colours a seed draws and the four wave parameters its shader bends
-- them with. Shared with `ds/avatar_icon`, which draws the same seed as an
-- SVG where a shader cannot go (a textarea atom's leading icon).

local palette = require("@self/palette")

local M = {}

-- The hues it draws from, round the wheel (no gray), and the steps it takes
-- them at: a light, a middle and a deep, so the waves have depth.
local WHEEL = {
	"red", "orange", "amber", "yellow", "lime", "green", "emerald", "teal",
	"cyan", "sky", "blue", "indigo", "violet", "purple", "fuchsia", "pink", "rose",
}
local STEPS = { "300", "500", "600" }

-- FNV-1a over the id's bytes, then a little generator off it.
local function hash(s: string): number
	local h = 2166136261
	for i = 1, #s do
		h = bit32.bxor(h, string.byte(s, i))
		-- × 16777619 (2^24 + 403), mod 2^32, exactly (a plain multiply would
		-- pass 2^53 and round).
		h = (bit32.lshift(h, 24) + h * 403) % 4294967296
	end
	return h
end

-- One channel of a "#rrggbb", 0 to 1 (the palette's own colours: a bad
-- one is an error, as ever).
local function channel(hex: string, at: number): number
	local n = tonumber(string.sub(hex, at, at + 1), 16)
	assert(n, "not a #rrggbb colour")
	return n / 255
end

local function rgb(hex: string): { number }
	return { channel(hex, 2), channel(hex, 4), channel(hex, 6), 1 }
end

-- `{ colors = { { r, g, b, a }, … }, params = { angle, tightness, phase, phase } }`.
function M.seed(seed: string): { colors: { { number } }, params: { number } }
	local state = hash(seed)
	local function next(): number
		state = (state * 1664525 + 1013904223) % 4294967296
		return state / 4294967296
	end
	-- A base hue, and its neighbours either side.
	local base = math.floor(next() * #WHEEL)
	local function hue(offset: number): string
		return WHEEL[(base + offset) % #WHEEL + 1]
	end
	return {
		colors = {
			rgb((palette :: any)[hue(0)][STEPS[1]]),
			rgb((palette :: any)[hue(1)][STEPS[2]]),
			rgb((palette :: any)[hue(-1)][STEPS[3]]),
		},
		params = { next(), next(), next(), next() },
	}
end

return M
