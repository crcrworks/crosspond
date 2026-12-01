import XCTest
@testable import Zeron

/// `@` tokens: a bot token is the typed `@handle` (the host resolves it) and
/// a file token becomes the canonical `zeron-file:` link. The two kinds must
/// never collide, so a file whose basename matches a bot handle is spelled
/// with its folder.
final class MentionIndexTests: XCTestCase {
    func testBotTokenStaysTextual() {
        var index = MentionIndex()
        let token = index.token(for: "hermes")
        XCTAssertEqual(token, "@hermes")
        XCTAssertEqual(index.encode("\(token) what's the queue?"), "@hermes what's the queue?")
    }

    func testFileTokenBecomesALink() {
        var index = MentionIndex()
        let file = FileMatch(path: "crates/proto/src/transcript.rs", isDir: false)
        let token = index.token(for: file)
        XCTAssertEqual(token, "@transcript.rs")
        XCTAssertEqual(
            index.encode("\(token) please"),
            "[transcript.rs](zeron-file:crates/proto/src/transcript.rs) please"
        )
    }

    func testFileNamedLikeABotGetsItsFolder() {
        var index = MentionIndex()
        index.reserve(handles: ["hermes"])
        let file = FileMatch(path: "bots/hermes", isDir: false)
        XCTAssertEqual(index.token(for: file), "@bots/hermes")
        XCTAssertEqual(index.encode("@bots/hermes hi"), "[hermes](zeron-file:bots/hermes) hi")
    }

    func testBotsAreNotRewrittenByALaterFile() {
        var index = MentionIndex()
        index.reserve(handles: ["atlas"])
        _ = index.token(for: "atlas")
        XCTAssertEqual(index.encode("@atlas and @atlas.rs"), "@atlas and @atlas.rs")
    }

    func testTwoFilesSharingABasenameDiverge() {
        var index = MentionIndex()
        let a = index.token(for: FileMatch(path: "src/a/main.rs", isDir: false))
        let b = index.token(for: FileMatch(path: "src/b/main.rs", isDir: false))
        XCTAssertEqual(a, "@main.rs")
        XCTAssertEqual(b, "@b/main.rs")
    }

    func testQueryOnlyAfterAWordBoundary() {
        let text = "mail me at a@b.com"
        XCTAssertNil(MentionIndex.activeQuery(in: text, cursor: (text as NSString).length))
        let mention = "ask @her"
        XCTAssertEqual(MentionIndex.activeQuery(in: mention, cursor: (mention as NSString).length)?.query, "her")
    }
}
