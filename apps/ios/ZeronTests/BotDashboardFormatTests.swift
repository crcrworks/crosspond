import XCTest
@testable import Zeron

/// The Bot Dashboard's reading of a bot's conversations (issue #425, #496):
/// the words and glyphs each row gets, and which chat is the bot's main one.
/// No host, no view — a conversation's main-ness comes from the bot's row, so
/// a title is never parsed to decide it.
final class BotDashboardFormatTests: XCTestCase {
    func testTheMainConversationIsNamedByItsIdNotItsTitle() {
        let row = conversation(id: "chat-ada", title: "Ada", main: false)
        XCTAssertFalse(row.isMainConversation)
        let main = conversation(id: "chat-ada", title: "Ada", main: true)
        XCTAssertTrue(main.isMainConversation)
        // A chat whose title reads like the bot's name is still an ordinary
        // chat when the bot's row names another id as its conversation.
        let other = conversation(id: "chat-ada-2", title: "Ada", main: false)
        XCTAssertFalse(other.isMainConversation)
    }

    func testConversationWordsSpeakTheSurfaceNotTheWire() {
        XCTAssertEqual(word(.working), "Working")
        XCTAssertEqual(word(.waiting), "Working")
        XCTAssertEqual(word(.awaitingInput), "Needs input")
        XCTAssertEqual(word(.errored), "Failed")
        XCTAssertEqual(word(.completed, unseen: true), "New")
        XCTAssertNil(word(.completed, unseen: false), "a settled, read conversation is quiet")
        XCTAssertNil(word(.idle))
    }

    func testAnUntitledConversationReadsAsNewRatherThanTheEnginesPlaceholder() {
        var row = conversation(id: "chat-1", title: "New session", main: false)
        row.hasTitle = false
        XCTAssertEqual(BotDashboardFormat.conversationTitle(row), "New conversation")
        row.title = "Fix the parser"
        row.hasTitle = true
        XCTAssertEqual(BotDashboardFormat.conversationTitle(row), "Fix the parser")
        // A blank title, even flagged as a name, still has nothing to say.
        row.title = "  "
        XCTAssertEqual(BotDashboardFormat.conversationTitle(row), "New conversation")
    }

    func testAConversationSubtitleLeadsWithWhatItIsToTheBot() {
        var row = conversation(id: "chat-ada", title: "Ada", main: true)
        row.harness = "claude-code"
        row.timeLabel = "34m"
        XCTAssertEqual(
            BotDashboardFormat.conversationSubtitle(row, deviceName: "Studio"),
            "Main conversation · claude-code @ Studio · 34m"
        )
        row.isMainConversation = false
        row.archived = true
        XCTAssertEqual(
            BotDashboardFormat.conversationSubtitle(row, deviceName: "Studio"),
            "claude-code @ Studio · archived"
        )
        // A host the registry does not name still says where it runs.
        XCTAssertEqual(
            BotDashboardFormat.conversationSubtitle(row, deviceName: ""),
            "claude-code · archived"
        )
    }

    func testConversationGlyphsKeepUnseenSettledWorkVisible() {
        XCTAssertEqual(BotDashboardFormat.conversationGlyph(indicator: .completed, unseen: true), .check(StatusTone.done))
        XCTAssertEqual(BotDashboardFormat.conversationGlyph(indicator: .completed, unseen: false), .dot(StatusTone.done))
        XCTAssertEqual(BotDashboardFormat.conversationGlyph(indicator: .errored, unseen: false), .dot(Palette.danger))
        XCTAssertEqual(BotDashboardFormat.conversationGlyph(indicator: .idle, unseen: true), .dot(StatusTone.idle))
    }

    func testTheAccessibilityLabelNamesTheMainConversation() {
        let main = conversation(id: "chat-ada", title: "Ada", main: true)
        XCTAssertEqual(BotDashboardFormat.conversationAccessibilityLabel(main), "Ada, Main conversation")
        var archived = conversation(id: "chat-2", title: "Parser", main: false)
        archived.archived = true
        archived.indicator = .awaitingInput
        XCTAssertEqual(BotDashboardFormat.conversationAccessibilityLabel(archived), "Parser, Archived, Needs input")
    }

    func testAHostWithoutANameFallsBackToItsIdNeverBlank() {
        XCTAssertEqual(BotDashboardFormat.hostName("Studio", id: "mac"), "Studio")
        XCTAssertEqual(BotDashboardFormat.hostName(nil, id: "mac"), "mac")
        XCTAssertEqual(BotDashboardFormat.hostName("", id: "mac"), "mac")
    }

    // MARK: Helpers

    private func word(_ indicator: ChatIndicator, unseen: Bool = false) -> String? {
        BotDashboardFormat.conversationWord(conversation(id: "c", title: "t", main: false, indicator: indicator, unseen: unseen))
    }

    private func conversation(
        id: String,
        title: String,
        main: Bool,
        indicator: ChatIndicator = .idle,
        unseen: Bool = false
    ) -> BotConversationSummary {
        BotConversationSummary(
            chatId: id,
            botId: "ada",
            title: title,
            hasTitle: true,
            isMainConversation: main,
            archived: false,
            indicator: indicator,
            unseen: unseen,
            lastActivityMs: 0,
            timeLabel: "now",
            deviceId: "mac",
            deviceName: "Studio",
            deviceOnline: true,
            harness: nil,
            model: nil,
            createdAtMs: 0,
            empty: false
        )
    }
}
