import XCTest
@testable import Zeron

/// The bot chat's navigation-bar identity (issue #721): its washed avatar
/// and name, named for VoiceOver and bounded so it cannot crowd the actions.
final class SessionBotHeaderTests: XCTestCase {
    func testHeaderNamesTheBotAndStaysBounded() {
        let header = SessionBotTitleView()
        header.configure(botId: "bot-hermes", name: "Hermes", handle: "hermes")
        header.setNeedsLayout()
        header.layoutIfNeeded()
        XCTAssertEqual(header.accessibilityIdentifier, "session-bot-header")
        XCTAssertEqual(header.accessibilityLabel, "Hermes, @hermes")
        let fitting = header.systemLayoutSizeFitting(UIView.layoutFittingCompressedSize)
        XCTAssertLessThanOrEqual(fitting.width, 160.5, "the title waits for room between back and the action pill")
        XCTAssertEqual(fitting.height, 28, accuracy: 0.5)
    }

    func testLongNameFitsTheBar() {
        let header = SessionBotTitleView()
        header.configure(botId: "bot-long", name: "A bot with a remarkably long display name", handle: "long")
        header.setNeedsLayout()
        header.layoutIfNeeded()
        let fitting = header.systemLayoutSizeFitting(UIView.layoutFittingCompressedSize)
        XCTAssertLessThanOrEqual(fitting.width, 160.5)
    }
}
