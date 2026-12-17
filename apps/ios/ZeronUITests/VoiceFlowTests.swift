import XCTest

/// Voice controls around a scripted call (`-voice-preview`: no audio, host or relay).
final class VoiceFlowTests: XCTestCase {
    override func setUpWithError() throws {
        continueAfterFailure = false
        try XCTSkipUnless(UIDevice.current.userInterfaceIdiom == .phone, "iPhone tab shell")
    }

    private func launch(_ args: [String]) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-demo", "-fast", "-voice-preview"] + args
        app.launch()
        return app
    }

    /// The home footer carries no voice button (issue #711): the call stage
    /// still opens on its own, and minimizing leaves no live strip on home.
    func testHomeFooterHasNoVoiceButton() {
        let app = launch(["-voice-stage"])
        let stage = app.otherElements["voice-stage"]
        XCTAssertTrue(stage.waitForExistence(timeout: 10))
        app.buttons["voice-minimize"].tap()
        XCTAssertFalse(app.buttons["bottom-voice"].waitForExistence(timeout: 2))
        XCTAssertFalse(app.buttons["voice-live"].exists)
    }

    /// Settings → Voice lists hosts and call tips; the voice is a pop-up menu.
    func testVoiceSettings() {
        let app = XCUIApplication()
        app.launchArguments = ["-demo", "-fast", "-remote-voice", "-route", "more"]
        app.launch()
        let row = app.cells["settings-voice"]
        XCTAssertTrue(row.waitForExistence(timeout: 10))
        row.tap()
        let style = app.cells["voice-style"]
        XCTAssertTrue(style.waitForExistence(timeout: 5))
        snapshot(app, "voice-settings")
        style.tap()
        let maple = app.buttons["Maple"]
        XCTAssertTrue(maple.waitForExistence(timeout: 5))
        snapshot(app, "voice-settings-menu")
        maple.tap()
        XCTAssertTrue(style.staticTexts["Maple"].waitForExistence(timeout: 5), "the chosen voice shows in the row")
        app.swipeUp()
        snapshot(app, "voice-settings-scrolled")
    }

    private func snapshot(_ app: XCUIApplication, _ name: String) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
