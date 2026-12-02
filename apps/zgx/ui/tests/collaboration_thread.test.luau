-- A collaboration thread (issue #159) reads as speakers, not as machinery: a
-- member's addressed turn is the sender's own card, labelled as the thread's,
-- and the guest's answer is the guest's. A decline and a spent turn budget are
-- backstage rows — the second arrives open, because the person has to act.
--
-- On ui/collaboration_thread_fixture.luau.

local function open(): any
	local app = mount("collaboration_thread_fixture.luau")
	app:resize(1000, 2400)
	app:frames(30)
	return app
end

test("a collaboration's turns are each speaking bot's card", function()
	local app = open()
	-- The host's addressed turn, and the guest's answer: two speakers, two cards.
	expect(app:has('.message-bot-speech >> "Ada"')).to_be(true)
	expect(app:has('.message-bot-speech >> "Bo"')).to_be(true)
	-- The invitation, the guest's answer, the host's turn and the guest's
	-- answer to it, and the host's closing report (issue #185): five cards,
	-- one voice each, and no notice pretending to be speech.
	expect(app:count('.message-bot-speech')).to_be(5)
	-- Every one of them is identifiable, so none reads as the fallback an
	-- unnamed speaker gets (issue #184): the addressed turns and the answers
	-- both name their bot.
	expect(app:tree()).never.to_contain("A bot")
	expect(app:error()).to_be(nil)
end)

test("a decline is backstage and a spent budget needs the person", function()
	local app = open()
	expect(app:has('.message-backstage >> ~"Cy declined the collaboration"')).to_be(true)
	expect(app:has('.message-backstage >> ~"paused after its bot turns"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

-- Issue #185: closing a thread used to leave the outcome inside the thread,
-- which the person does not read. The close now comes back as a backstage row
-- in the host's own conversation, and the synthesis under it is the host's.
test("a close comes back to the host's conversation, with the report", function()
	local app = open()
	expect(app:has('.message-backstage >> ~"closed, and its outcome came back here"')).to_be(true)
	expect(app:has('.message-bot-speech >> ~"the fuzz target is green"')).to_be(true)
	expect(app:error()).to_be(nil)
end)
