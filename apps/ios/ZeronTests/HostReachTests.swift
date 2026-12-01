import XCTest
@testable import Zeron

/// A host that stopped answering (ADR 0035): the home page's strip names it,
/// and a session's header says it where the chat runs — from pure inputs, so
/// the wording can be read without a host.
final class HostReachTests: XCTestCase {
    private let now = Date(timeIntervalSince1970: 1_800_000_000)

    private func device(
        _ id: String = "dev_mac",
        name: String = "Mac Studio",
        online: Bool,
        lastSeen: Date? = nil,
        isSelf: Bool = false
    ) -> DeviceView {
        DeviceView(
            id: id,
            name: name,
            platform: "macos",
            online: online,
            lastSeenMs: lastSeen.map { Int64($0.timeIntervalSince1970 * 1000) },
            version: nil,
            capabilities: [],
            isExecutionHost: true,
            isSelf: isSelf,
            sessionCount: 0
        )
    }

    // MARK: The strip

    /// Nothing placed on a host that is gone means nothing to say: a page of
    /// live hosts keeps its list to itself.
    func testEveryHostAnsweringSaysNothing() {
        let reach = HostReach.read(
            devices: [device(online: true), device("dev_linux", name: "Fedora", online: true)],
            placedOn: ["dev_mac", "dev_linux"],
            phoneOffline: false
        )
        XCTAssertTrue(reach.isEmpty)
        XCTAssertEqual(reach.title, "")
    }

    /// One host is named, with how old the rows under it are: this is the
    /// difference between "nothing is running" and "the host is gone".
    func testOneHostGoneIsNamedWithItsLastBeat() {
        let reach = HostReach.read(
            devices: [device(online: false, lastSeen: now.addingTimeInterval(-720))],
            placedOn: ["dev_mac"],
            phoneOffline: false
        )
        XCTAssertFalse(reach.isEmpty)
        XCTAssertEqual(reach.title, "Mac Studio is offline")
        XCTAssertEqual(reach.detail(now: now), "Showing what it last reported · last seen 12m ago.")
    }

    /// A host whose presence carried no beat still reads offline, just
    /// without an age to quote.
    func testHostGoneWithoutABeatHasNoAge() {
        let reach = HostReach.read(devices: [device(online: false)], placedOn: ["dev_mac"], phoneOffline: false)
        XCTAssertEqual(reach.title, "Mac Studio is offline")
        XCTAssertEqual(reach.detail(now: now), "Showing what it last reported.")
    }

    func testSeveralHostsGoneAreCounted() {
        let reach = HostReach.read(
            devices: [
                device(online: false, lastSeen: now.addingTimeInterval(-600)),
                device("dev_linux", name: "Fedora", online: false, lastSeen: now.addingTimeInterval(-25)),
            ],
            placedOn: ["dev_mac", "dev_linux"],
            phoneOffline: false
        )
        XCTAssertEqual(reach.title, "2 hosts are offline")
        // The newest beat is the one the rows are as old as.
        XCTAssertEqual(reach.detail(now: now), "Showing what they last reported · last seen just now.")
    }

    /// A host nothing is placed on (a desktop with no bots or chats of this
    /// account) is not the page's business, and this phone is never a host it
    /// waits on.
    func testOnlyHostsSomethingLivesOnCount() {
        let reach = HostReach.read(
            devices: [device(online: false), device("dev_self", name: "Phone", online: false, isSelf: true)],
            placedOn: ["dev_self"],
            phoneOffline: false
        )
        XCTAssertTrue(reach.isEmpty)

        let other = HostReach.read(
            devices: [device("dev_other", name: "Spare", online: false)],
            placedOn: ["dev_mac"],
            phoneOffline: false
        )
        XCTAssertTrue(other.isEmpty)
    }

    /// With no network on the phone, the hosts' silence is the phone's: the
    /// page says that instead of blaming a host that may be fine.
    func testPhoneOfflineSpeaksForItself() {
        let reach = HostReach.read(
            devices: [device(online: false, lastSeen: now.addingTimeInterval(-720))],
            placedOn: ["dev_mac"],
            phoneOffline: true
        )
        XCTAssertEqual(reach.title, "You're offline")
        XCTAssertEqual(reach.detail(now: now), "Showing what this phone last had — it catches up when you're back.")
    }

    /// A phone with no network still says so when the hosts it last heard
    /// from were (and are cached as) answering: the strip is the phone's
    /// statement first, and the cached hosts are what it cannot refresh.
    func testPhoneOfflineSaysSoWhileCachedHostsReadOnline() {
        let reach = HostReach.read(
            devices: [device(online: true)],
            placedOn: ["dev_mac"],
            phoneOffline: true
        )
        XCTAssertFalse(reach.isEmpty)
        XCTAssertTrue(reach.offline.isEmpty)
        XCTAssertEqual(reach.title, "You're offline")
        XCTAssertEqual(reach.detail(now: now), "Showing what this phone last had — it catches up when you're back.")
    }

    /// The debug rig (`-host-offline`) draws a host that answers as gone, so
    /// the state can be seen and shot without stopping a real engine.
    func testForcedDrawsAReachableHostAsGone() {
        let reach = HostReach.read(
            devices: [device(online: true, lastSeen: now)],
            placedOn: ["dev_mac"],
            phoneOffline: false,
            forced: true
        )
        XCTAssertEqual(reach.title, "Mac Studio is offline")
    }

    // MARK: The session header

    /// Where it runs, and that it cannot be reached there.
    func testHostSubtitleSaysOfflineWhereItRuns() {
        XCTAssertEqual(SessionChrome.hostSubtitle(project: "crosspond", host: "Mac Studio", offline: false), "crosspond @ Mac Studio")
        XCTAssertEqual(SessionChrome.hostSubtitle(project: "crosspond", host: "Mac Studio", offline: true), "crosspond @ Mac Studio · offline")
        XCTAssertEqual(SessionChrome.hostSubtitle(project: "No project", host: nil, offline: false), "No project")
        XCTAssertEqual(SessionChrome.hostSubtitle(project: "No project", host: nil, offline: true), "No project · offline")
    }

    /// The chrome treats "the host is away" as a change of its own: a render
    /// that only flips it must still reach the screen.
    func testHostOfflineIsPartOfTheChrome() {
        var chrome = SessionChrome()
        chrome.subtitle = "crosspond @ Mac Studio"
        var offline = chrome
        offline.hostOffline = true
        offline.banner = .hostOffline
        offline.subtitle = SessionChrome.hostSubtitle(project: "crosspond", host: "Mac Studio", offline: true)
        XCTAssertNotEqual(chrome, offline)
    }
}
