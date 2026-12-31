-- Settings → Workflow's update-available state (issue #849): a locally edited
-- seeded workflow with a newer bundled copy shows a Callout with diff/review
-- and explicit Update / Keep mine actions. Never overwrites without Update.
-- On ui/workflow_updates_fixture.luau.

local PAGE = "#settings-page"
local CARD = "#settings-workflow-update-sora-development"

local function open(command: string): any
	local app = mount("workflow_updates_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:command("fixture.bots")
	app:command("settings_stub.workflow_updates")
	app:command(command)
	app:frames(40)
	expect(app:error()).to_be(nil)
	return app
end

local function calls(app: any): { string }
	return (app:state("settings_stub_calls") :: any) or {}
end

local function asked(app: any, entry: string): boolean
	for _, c in calls(app) do
		if c == entry then
			return true
		end
	end
	return false
end

test("Workflow shows a Callout for a locally modified seeded pair with diff/review and Update / Keep mine", function()
	local app = open("workflow_updates.open")
	expect(app:state("shell_route_path")).to_be("/settings/workflows")
	local card = app:tree(CARD)
	expect(card).to_contain("Development · Sora")
	expect(card).to_contain("Your saved copy is different from the newer bundled workflow")
	expect(card).to_contain("Review")
	expect(card).to_contain("Update")
	expect(card).to_contain("Keep mine")
	-- The diff is behind Review until asked for.
	expect(app:tree(PAGE)).never.to_contain("review-fix limit: 3")
	app:click(`{CARD} >> role:button "Review"`)
	app:frames(30)
	local diff = app:tree(`{CARD}-diff`)
	expect(diff).to_contain("development.yaml")
	expect(diff).to_contain("development.md")
	expect(diff).to_contain("review-fix limit: 5")
	expect(diff).to_contain("review-fix limit: 3")
	expect(diff).to_contain("A newer shipped sentence.")
	expect(app:error()).to_be_nil()
end)

test("Update overwrites with the bundled copy only when clicked", function()
	local app = open("workflow_updates.open")
	expect(asked(app, "workflows.update")).to_be(false)
	app:click(`{CARD} >> role:button "Update"`)
	app:frames(30)
	expect(asked(app, "workflows.update")).to_be(true)
	expect(app:has(`{CARD} >> role:button "Keep mine"`)).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("Keep mine leaves the local file and silences the update until it changes", function()
	local app = open("workflow_updates.open")
	app:click(`{CARD} >> role:button "Keep mine"`)
	app:frames(30)
	expect(asked(app, "workflows.keep")).to_be(true)
	expect(app:has(`{CARD} >> role:button "Keep mine"`)).to_be(false)
	expect(app:tree(CARD)).to_contain("Keeping your local copy")
	expect(app:tree(CARD)).to_contain("Locally modified")
	expect(app:error()).to_be_nil()
end)
