-- The flat SVG form of `ds/avatar`'s seeded placeholder: the same seed, the
-- same three palette colours and angle, drawn as a circular gradient. It
-- stands in where only an SVG can be shown — the leading icon of a composer
-- atom (`ds/composer_atoms`) — so a bot or subbot mention wears the face it
-- has everywhere else in the app.

local AvatarSeed = require("@self/avatar_seed")

local M = {}

local function hex(c: { number }): string
	local function channel(v: number): number
		return math.clamp(math.floor(v * 255 + 0.5), 0, 255)
	end
	return string.format("#%02x%02x%02x", channel(c[1]), channel(c[2]), channel(c[3]))
end

function M.svg(seed: string): string
	local s = AvatarSeed.seed(seed)
	local angle = string.format("%.1f", s.params[1] * 360)
	local a, b, c = hex(s.colors[1]), hex(s.colors[2]), hex(s.colors[3])
	return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><defs><linearGradient id="a" x1="0" y1="0" x2="1" y2="1" gradientTransform="rotate({angle} .5 .5)"><stop offset="0" stop-color="{a}"/><stop offset="0.5" stop-color="{b}"/><stop offset="1" stop-color="{c}"/></linearGradient></defs><circle cx="16" cy="16" r="16" fill="url(#a)"/></svg>`
end

return M
