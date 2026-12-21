-- The shell fixture with an existing room whose saved panel state still has
-- the old new-tab home page open (`home = true`): the shot opens "Design
-- review"'s right panel from that state, which must show the room panel
-- (Participants and Invite a bot), not the old Browser/Terminal home.

local node = require("./shell_fixture")
local panel_state = require("@app/screens/panel/state")
panel_state.sessions:set_key("chat:room-design", { tabs = {}, visited = {}, active = nil, home = true })
return node
