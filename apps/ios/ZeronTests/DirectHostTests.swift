import XCTest
@testable import Zeron

/// A phone paired with a host by its string (ADR 0039): the five fields the
/// Keychain keeps, the name a person reads, and the state Devices shows — all
/// from pure inputs, so the wording and the parse can be read without a host.
final class DirectHostTests: XCTestCase {
    private func paired(
        _ host: String = "mac-studio.tail1a2b.ts.net",
        port: UInt16 = 47821
    ) -> PairedHost {
        PairedHost(
            host: host,
            port: port,
            url: "https://\(host):\(port)",
            token: String(repeating: "a", count: 64),
            fingerprint: String(repeating: "b", count: 64),
            name: nil
        )
    }

    func testAPairingKeepsTheFiveFieldsAndTheHostsBaseUrl() {
        let host = DirectHost(paired())
        XCTAssertEqual(host.host, "mac-studio.tail1a2b.ts.net")
        XCTAssertEqual(host.port, 47821)
        XCTAssertEqual(host.url, "https://mac-studio.tail1a2b.ts.net:47821")
        XCTAssertEqual(host.token, String(repeating: "a", count: 64))
        XCTAssertEqual(host.fingerprint, String(repeating: "b", count: 64))
    }

    func testANameIsItsFirstLabelAndAnAddressIsAllOfIt() {
        XCTAssertEqual(DirectHost(paired()).shortHost, "mac-studio")
        XCTAssertEqual(DirectHost(paired("studio.local")).shortHost, "studio")
        // An address has no label to shorten to.
        XCTAssertEqual(DirectHost(paired("127.0.0.1")).shortHost, "127.0.0.1")
        XCTAssertEqual(DirectHost(paired("::1")).shortHost, "::1")
        XCTAssertEqual(DirectHost(paired()).address, "mac-studio.tail1a2b.ts.net:47821")
    }

    /// A scanned code is the pairing string, once the same parser the paste
    /// sheet uses has read it (issue #531): everything else is refused with
    /// the camera still up.
    func testAScannedCodeMustBeACrosspondPairingString() {
        let pin = String(repeating: "ab", count: 32)
        let pairing = "crosspond-sync://mac-studio.example:47821?token=test-token&pin=\(pin)"
        XCTAssertEqual(PairingScannerController.pairingCode(from: "  \(pairing)\n"), pairing)
        XCTAssertNil(PairingScannerController.pairingCode(from: "https://example.com/\(pairing)"))
        XCTAssertNil(PairingScannerController.pairingCode(from: "crosspond-sync://mac-studio.example:47821?token=test-token"))
        XCTAssertNil(PairingScannerController.pairingCode(from: ""))
    }

    func testNothingDialedIsConnecting() {
        XCTAssertEqual(DirectHostState.read(nil), .connecting)
        XCTAssertEqual(DirectHostState.read(connectivity(.disabled)), .connecting)
        XCTAssertEqual(DirectHostState.read(connectivity(.connected)), .connected)
    }

    func testAGracedRedialIsConnectingUntilAFailureIsNamed() {
        XCTAssertEqual(DirectHostState.read(connectivity(.reconnecting)), .connecting)
        XCTAssertEqual(
            DirectHostState.read(connectivity(.reconnecting, failure: "registry room left")),
            .unreachable("Can't reach the host.")
        )
    }

    /// The two halves of a pairing are named as such, not as a generic outage.
    func testAPinMismatchAndARejectedTokenEachSayWhichHalfIsWrong() {
        let pin = DirectHostState.read(connectivity(.reconnecting, failure: "invalid peer certificate: BadSignature"))
        XCTAssertEqual(pin, .unreachable("This host's certificate doesn't match its pin."))
        XCTAssertEqual(pin.line, "Unreachable — This host's certificate doesn't match its pin.")

        let token = DirectHostState.read(connectivity(.reconnecting, failure: "registry join: 401 Unauthorized"))
        XCTAssertEqual(token, .unreachable("The host rejected this pairing. Pair again."))
    }

    func testAPhoneWithNoPathSaysSo() {
        XCTAssertEqual(DirectHostState.read(connectivity(.offline)), .unreachable("This phone is offline."))
        XCTAssertFalse(DirectHostState.read(connectivity(.offline)).online)
        XCTAssertTrue(DirectHostState.read(connectivity(.connected)).online)
    }

    private func connectivity(_ state: ConnectivityState, failure: String? = nil) -> Connectivity {
        Connectivity(state: state, retryAtMs: nil, lastFailure: failure, degradedChats: [])
    }
}

/// The book a phone keeps (issue #436 §3, ADR 0082): several hosts, one in
/// use, and the single-host item of ADR 0039 migrated rather than lost.
final class DirectHostBookTests: XCTestCase {
    private func host(_ name: String, _ host: String = "studio.tail.ts.net", port: UInt16 = 47821) -> DirectHost {
        DirectHost(
            PairedHost(
                host: host,
                port: port,
                url: "https://\(host):\(port)",
                token: String(repeating: "a", count: 64),
                fingerprint: String(repeating: "b", count: 64),
                name: name
            )
        )
    }

    func testANewBookWithOneHostMakesItTheOneInUse() {
        var book = DirectHostBook()
        book.upsert(host("Studio"))
        XCTAssertEqual(book.hosts.count, 1)
        XCTAssertEqual(book.active, "studio.tail.ts.net:47821")
        XCTAssertEqual(book.activeHost?.displayName, "Studio")

        let air = host("Air", "air.tail.ts.net")
        book.upsert(air)
        XCTAssertEqual(book.hosts.count, 2)
        // The one in use does not move just because a second was added.
        XCTAssertEqual(book.activeHost?.displayName, "Studio")
        XCTAssertTrue(book.activate(air.id))
        XCTAssertEqual(book.activeHost?.displayName, "Air")
    }

    func testTheSameAddressReplacesItsRowAndKeepsAReLearnedBearer() {
        var book = DirectHostBook()
        book.upsert(host("Studio"))
        // Re-paired: a new bearer, the same address.
        var again = host("Studio")
        again.token = String(repeating: "c", count: 64)
        book.upsert(again)
        XCTAssertEqual(book.hosts.count, 1)
        XCTAssertEqual(book.activeHost?.token, String(repeating: "c", count: 64))
    }

    func testTheNameLearnedFromAHealthAnswerFillsInLater() {
        var book = DirectHostBook()
        book.upsert(host("", "box.tail.ts.net"))
        XCTAssertEqual(book.hosts[0].displayName, "box", "an unnamed host reads as its address")
        book.describe("box.tail.ts.net:47821", name: "CRCR's Mac Studio", platform: "macos")
        XCTAssertEqual(book.hosts[0].displayName, "CRCR's Mac Studio")
        XCTAssertEqual(book.hosts[0].platform, "macos")
    }

    func testRemovingTheOneInUseHandsOverAndTheLastLeavesNothing() {
        var book = DirectHostBook()
        book.upsert(host("Studio"))
        let air = host("Air", "air.tail.ts.net")
        book.upsert(air)
        _ = book.activate(air.id)
        XCTAssertTrue(book.remove(air.id))
        XCTAssertEqual(book.activeHost?.displayName, "Studio")
        XCTAssertFalse(book.remove("nothing:1"))
        XCTAssertTrue(book.remove("studio.tail.ts.net:47821"))
        XCTAssertNil(book.activeHost)
    }

    /// ADR 0039's one-item book: its host is the list's first entry and the
    /// active one, so an existing pairing survives the upgrade.
    func testTheSingleHostItemOfBeforeIsTheBooksFirstActiveEntry() throws {
        let dir = try XCTUnwrap(FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first)
            .appendingPathComponent("direct-host-migration-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let legacy = dir.appendingPathComponent("legacy.json")
        try JSONEncoder().encode(host("Studio")).write(to: legacy)
        let decoded = try JSONDecoder().decode(DirectHost.self, from: Data(contentsOf: legacy))
        var book = DirectHostBook()
        book.upsert(decoded)
        XCTAssertEqual(book.activeHost?.fingerprint, String(repeating: "b", count: 64))
        XCTAssertEqual(book.hosts.count, 1)
        try? FileManager.default.removeItem(at: dir)
    }

    func testAPairingStringRoundTripsThroughTheBook() throws {
        let original = host("CRCR's Mac Studio")
        let paired = try parsePairing(pairing: original.pairingString)
        let read = DirectHost(paired)
        XCTAssertEqual(read.host, original.host)
        XCTAssertEqual(read.token, original.token)
        XCTAssertEqual(read.name, "CRCR's Mac Studio")
        // The name a person reads is the machine's, never "Local".
        XCTAssertEqual(read.displayName, "CRCR's Mac Studio")
        XCTAssertNotEqual(read.displayName, "Local")
    }
}

/// The ways a phone adds and removes a host (issue #436 phase 3): the address
/// a person types, and removing any host from the list it is in.
final class HostBookControllerTests: XCTestCase {
    func testAnAddressReadsWithOrWithoutASchemeAndAPort() {
        XCTAssertTrue(HostBookController.parseAddress("studio.tail.ts.net:47821")! == ("studio.tail.ts.net", 47821))
        XCTAssertTrue(HostBookController.parseAddress("192.168.1.20")! == ("192.168.1.20", 47821))
        XCTAssertTrue(HostBookController.parseAddress("https://studio.tail.ts.net:5000/")! == ("studio.tail.ts.net", 5000))
        XCTAssertTrue(HostBookController.parseAddress("  box.local  ")! == ("box.local", 47821))
        XCTAssertNil(HostBookController.parseAddress(""))
        XCTAssertNil(HostBookController.parseAddress("   "))
    }

    /// A misread address fails as "nothing answered", which reads as a network
    /// fault: so it is refused, not guessed at.
    func testAnAddressItCannotReadIsRefusedRatherThanMisread() {
        // IPv6 is written as a URL writes it; a bare one would parse as host
        // "" / host "fd7a" and port 1.
        XCTAssertTrue(HostBookController.parseAddress("[::1]")! == ("::1", 47821))
        XCTAssertTrue(HostBookController.parseAddress("[fd7a::1]:5000")! == ("fd7a::1", 5000))
        XCTAssertNil(HostBookController.parseAddress("::1"))
        XCTAssertNil(HostBookController.parseAddress("fd7a:115c:a1e0::1"))
        XCTAssertNil(HostBookController.parseAddress("[::1]junk"))
        XCTAssertNil(HostBookController.parseAddress("[::1"))
        // A port that is not a port is a typo, not the default.
        XCTAssertNil(HostBookController.parseAddress("host:notaport"))
        XCTAssertNil(HostBookController.parseAddress("host:"))
        XCTAssertNil(HostBookController.parseAddress("host:0"))
        XCTAssertNil(HostBookController.parseAddress("host:70000"))
    }

    /// Removing a host that is not the one in use leaves the active one alone
    /// — the list's own delete (previously only the active host could go).
    func testRemovingAnotherHostKeepsTheOneInUse() {
        var book = DirectHostBook()
        let studio = DirectHost(PairedHost(host: "studio.tail.ts.net", port: 47821, url: "https://studio.tail.ts.net:47821", token: String(repeating: "a", count: 64), fingerprint: String(repeating: "b", count: 64), name: "Studio"))
        let air = DirectHost(PairedHost(host: "air.tail.ts.net", port: 47821, url: "https://air.tail.ts.net:47821", token: String(repeating: "c", count: 64), fingerprint: String(repeating: "d", count: 64), name: "Air"))
        book.upsert(studio)
        book.upsert(air)
        _ = book.activate(studio.id)
        XCTAssertTrue(book.remove(air.id))
        XCTAssertEqual(book.hosts.count, 1)
        XCTAssertEqual(book.activeHost?.displayName, "Studio")
    }
}
