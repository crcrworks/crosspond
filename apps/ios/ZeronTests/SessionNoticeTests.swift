import XCTest
@testable import Zeron

/// What an empty transcript says about itself (the core decides which one:
/// `crates/client/src/session/snapshot.rs`).
final class SessionNoticeTests: XCTestCase {
    func testTheEmptyStatesUseTheCoresWords() {
        XCTAssertEqual(SessionChrome.EmptyNotice.syncing.text, "Syncing…")
        XCTAssertEqual(SessionChrome.EmptyNotice.reconnecting.text, "Reconnecting…")
        XCTAssertEqual(SessionChrome.EmptyNotice.offline.text, "Offline — this chat loads when you're back online")
        XCTAssertEqual(
            SessionChrome.EmptyNotice.hostAway.text,
            "This chat lives on another device — it loads when that device is back online"
        )
        XCTAssertEqual(SessionChrome.EmptyNotice.unpublished.text, "Waiting for the host to share this chat")
    }

    func testOnlyStatesWhereSomethingIsHappeningGetASpinner() {
        XCTAssertTrue(SessionChrome.EmptyNotice.syncing.isWorking)
        XCTAssertTrue(SessionChrome.EmptyNotice.reconnecting.isWorking)
        XCTAssertFalse(SessionChrome.EmptyNotice.offline.isWorking)
        XCTAssertFalse(SessionChrome.EmptyNotice.hostAway.isWorking)
        XCTAssertFalse(SessionChrome.EmptyNotice.unpublished.isWorking)
    }
}
