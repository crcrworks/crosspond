import XCTest
@testable import Zeron

/// The seed-drawn wash a bot's row wears, as the desktop draws it
/// (`ds/avatar`, issue #585): the same id gives the same face on every launch
/// and on both platforms, and one fixed id pins the arithmetic.
final class BotWashTests: XCTestCase {
    func testSeedIsStableAndPinnedToTheDesktop() {
        let seed = BotWash.seed("bot_abc")
        // sky 300 / blue 500 / cyan 600: the wheel's base hue, its next and
        // its previous, exactly the desktop's FNV-1a and generator.
        XCTAssertEqual(seed.light, 0x8BD0F4)
        XCTAssertEqual(seed.mid, 0x4B8FF3)
        XCTAssertEqual(seed.deep, 0x058A98)
        XCTAssertEqual(seed.phase.0, 0.7201066554989666, accuracy: 1e-12)
        XCTAssertEqual(seed.phase.1, 0.7668123901821673, accuracy: 1e-12)
    }

    func testSeedKeepsItsFace() {
        XCTAssertEqual(BotWash.seed("bot_abc"), BotWash.seed("bot_abc"))
        XCTAssertNotEqual(BotWash.seed("bot_abc"), BotWash.seed("bot_abd"))
    }

    func testEveryFaceIsThreePaletteSteps() {
        let lights = Set(BotWash.wheel.map(\.light))
        let mids = Set(BotWash.wheel.map(\.mid))
        let deeps = Set(BotWash.wheel.map(\.deep))
        for id in ["bot_abc", "hermes", "x", "bot-7", "0000"] {
            let seed = BotWash.seed(id)
            XCTAssertTrue(lights.contains(seed.light), id)
            XCTAssertTrue(mids.contains(seed.mid), id)
            XCTAssertTrue(deeps.contains(seed.deep), id)
        }
    }

    func testImageIsTheRequestedSize() {
        let image = BotWash.image(seed: "bot_abc", pixels: 57)
        XCTAssertEqual(image.size.width, 57)
        XCTAssertEqual(image.size.height, 57)
    }

    /// The composer's `@` list resolves a bot's avatar from its id through the
    /// same wash the rest of the app draws; a row without an id keeps the
    /// name monogram fallback.
    func testMentionAvatarResolvesWashByBotIdAndFallsBackToMonogram() {
        let side: CGFloat = 26
        let wash = MentionAvatar.image(id: "bot_abc", handle: "abc", name: "Abc", side: side)
        XCTAssertEqual(wash.size.width, side)
        XCTAssertEqual(wash.size.height, side)
        XCTAssertEqual(wash.pngData(), BotWash.avatarImage(seed: "bot_abc", side: side).pngData())

        let fallback = MentionAvatar.image(id: "", handle: "abc", name: "Abc", side: side)
        XCTAssertEqual(fallback.size.width, side)
        XCTAssertEqual(fallback.size.height, side)
        XCTAssertNotEqual(fallback.pngData(), wash.pngData())

        let other = MentionAvatar.image(id: "bot_abd", handle: "abd", name: "Abd", side: side)
        XCTAssertNotEqual(other.pngData(), wash.pngData())
    }
}
