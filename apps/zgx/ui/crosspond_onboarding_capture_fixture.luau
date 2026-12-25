-- Onboarding demo, for the before/after pictures in
-- docs/screenshots/crosspond-rename: the hero and step header as the design
-- system's Onboarding page draws them.
ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
return require("@demos/onboarding").demo()
