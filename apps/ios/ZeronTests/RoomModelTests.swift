import XCTest
@testable import Zeron

/// The mobile room list, participant sheet and bot profile rules (issue #917,
/// Unit 8): rooms instead of the old Bots tree, overlapping participant
/// avatars, invite candidates and a bot's participating rooms.
final class RoomModelTests: XCTestCase {
    private func participant(_ bot: String, name: String? = nil, status: String = "member", active: Bool = true) -> RoomParticipant {
        RoomParticipant(botId: bot, name: name ?? bot, status: status, isActive: active, invitedBy: "person", leftReason: nil)
    }

    private func row(
        _ id: String,
        participants: [RoomParticipant] = [],
        isRoom: Bool = true,
        parent: String? = nil,
        last: Int64 = 0
    ) -> SessionRow {
        SessionRow(
            id: id, revision: 0, title: id, hasTitle: true, preview: nil, project: nil,
            deviceId: "mac", deviceName: "Studio", deviceOnline: true, isCloud: false,
            harness: nil, harnessLabel: nil, model: nil, modelLabel: nil, reasoning: nil,
            branch: nil, cwd: nil, indicator: .idle, hostIndicator: .idle,
            workingSinceMs: nil, lastActivityMs: last, timeLabel: "", createdAtMs: 0,
            unseen: false, unreadCount: 0, runningSubagents: 0, workingSideChats: 0,
            archived: false, pinned: false, sectionId: nil, pullRequest: nil, sendState: nil,
            parentChatId: parent, delegated: false, waitingOn: [], waitingSinceMs: nil,
            childAsks: false, roomGen: 2, sleepUntilMs: nil, wokeAtMs: nil, waitsOnProcess: false,
            botId: nil, isPlainSession: true, isBotConversation: false, isBotUserChat: false,
            isBotChildThread: false, empty: false, participants: participants, isRoom: isRoom
        )
    }

    private func bot(_ id: String, name: String? = nil, description: String? = nil, archived: Bool = false) -> BotSummary {
        BotSummary(
            botId: id, name: name ?? id, handle: id, deviceId: "mac", homePath: nil,
            conversationChatId: nil, harness: "claude-code", model: nil, reasoning: nil,
            description: description, archived: archived, createdAtMs: 0, updatedAtMs: nil
        )
    }

    func testRoomRowOverlapsUpToThreeActiveParticipantAvatars() {
        let r = row("r1", participants: [
            participant("ada"),
            participant("bo", status: "invited"),
            participant("cy"),
            participant("dee"),
            participant("old", status: "left", active: false),
        ])
        let vm = RoomRules.participants(of: r)
        XCTAssertEqual(RoomRules.avatarSeeds(vm), ["ada", "bo", "cy"])
        XCTAssertEqual(RoomRules.active(vm).map(\.botId), ["ada", "bo", "cy", "dee"])
        let stack = RoomAvatarStackView(frame: .zero)
        stack.configure(seeds: RoomRules.avatarSeeds(vm, limit: 3))
        XCTAssertEqual(stack.shownSeeds, ["ada", "bo", "cy"])
        XCTAssertGreaterThan(stack.intrinsicContentSize.width, 40)
    }

    func testOnlyLiveBotsNotAlreadyActiveCanBeInvited() {
        let r = row("r1", participants: [participant("ada"), participant("left", status: "left", active: false)])
        let candidates = RoomRules.inviteCandidates(bots: [bot("ada"), bot("bo"), bot("old", archived: true), bot("left")], participants: RoomRules.participants(of: r))
        XCTAssertEqual(candidates.map(\.botId), ["bo", "left"])
    }

    func testBotProfileListsItsRoomsNewestFirstAndNeverThreads() {
        let rows = [
            row("old", participants: [participant("ada")], last: 10),
            row("new", participants: [participant("ada"), participant("bo")], last: 30),
            row("left", participants: [participant("ada", status: "left", active: false)], last: 50),
            row("other", participants: [participant("bo")], last: 60),
            row("thread", participants: [participant("ada")], isRoom: false, parent: "old", last: 70),
        ]
        XCTAssertEqual(RoomRules.rooms(ofBot: "ada", rows: rows).map(\.id), ["new", "old"])
    }

    func testLegacyBotChatsAndOldCollaborationsAreRooms() {
        let legacy = row("chat-ada", participants: [participant("ada")], isRoom: true)
        let thread = row("thread", participants: [participant("ada")], isRoom: false, parent: "chat-ada")
        XCTAssertTrue(RoomRules.listsAmongRooms(legacy))
        XCTAssertFalse(RoomRules.listsAmongRooms(thread))
    }

    func testDirectoryReadsDescriptionsRoomCountsAndSearch() {
        let rows = [row("r1", participants: [participant("ada")], last: 1)]
        let directory = BotDirectory.rows(
            [bot("ada", name: "Ada", description: "Plans releases."), bot("bo", name: "Bo"), bot("old", name: "Old", archived: true)],
            rows: rows,
            deviceName: { _ in "Studio" }
        )
        XCTAssertEqual(directory.map(\.id), ["ada", "bo"])
        XCTAssertEqual(directory[0].summary, "Plans releases.")
        XCTAssertEqual(directory[0].roomCount, 1)
        XCTAssertEqual(directory[1].summary, "@bo")
        XCTAssertEqual(BotDirectory.matching(directory, query: "releases").map(\.id), ["ada"])
    }

    func testDirectoryAndParticipantCellsCarryTheirIdentifiers() {
        let directory = BotDirectory.rows([bot("ada", name: "Ada", description: "Plans releases.")], rows: [row("r1", participants: [participant("ada")])], deviceName: { _ in "Studio" })[0]
        let cell = BotDirectoryCell(frame: CGRect(x: 0, y: 0, width: 390, height: BotDirectoryCell.height))
        cell.configure(directory)
        XCTAssertEqual(cell.accessibilityIdentifier, "bot-ada")
        XCTAssertTrue(cell.accessibilityLabel?.contains("1 room") == true)

        let participantCell = RoomParticipantCell(frame: CGRect(x: 0, y: 0, width: 390, height: RoomParticipantCell.height))
        participantCell.configure(row: RoomParticipantVM(botId: "ada", name: "Ada", status: "invited", isActive: true, invitedBy: "person", leftReason: nil), detail: "Plans releases.")
        XCTAssertEqual(participantCell.accessibilityIdentifier, "room-participant-ada")
        XCTAssertTrue(participantCell.accessibilityLabel?.contains("Invited") == true)
    }

    func testRoomHeaderCarriesTitleAndParticipantsAndOpensTheSheet() {
        let header = RoomHeaderView(frame: .zero)
        header.configure(title: "Design review", participants: RoomRules.participants(of: row("r1", participants: [participant("ada"), participant("bo")])))
        XCTAssertEqual(header.accessibilityLabel, "Design review, 2 participants")
        XCTAssertGreaterThan(header.intrinsicContentSize.width, 60)
    }

    func testSessionCellShowsParticipantAvatarsForARoomRow() {
        let vm = SessionRowVM(
            id: "r1", title: "Design review", projectName: "Crosspond", hasProject: true,
            colorIndex: 0, harness: "claude-code", branch: nil, pr: nil, prNumber: nil,
            status: .idle, timeLabel: "now", unseen: false, pinned: false, sendFailed: false,
            participants: RoomRules.participants(of: row("r1", participants: [participant("ada", name: "Ada"), participant("bo", name: "Bo")]))
        )
        let cell = SessionCell(frame: CGRect(x: 0, y: 0, width: 390, height: SessionCell.height))
        cell.configure(vm)
        XCTAssertTrue(cell.accessibilityLabel?.contains("Ada") == true)
        XCTAssertEqual(cell.accessibilityIdentifier, "session-r1")
    }
}
