import XCTest
@testable import Zeron

/// Bot chats hide the model and reasoning effort chips from the composer (issue #725).
final class ComposerModelChipsTests: XCTestCase {
    func testBotChatsHideModelAndEffortChips() {
        XCTAssertFalse(CoreSessionSource.showsModelAndEffortChips(isBotUserChat: true))
    }

    func testOrdinaryChatsKeepModelAndEffortChips() {
        XCTAssertTrue(CoreSessionSource.showsModelAndEffortChips(isBotUserChat: false))
    }
}
