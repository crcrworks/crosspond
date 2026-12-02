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
            fingerprint: String(repeating: "b", count: 64)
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
        XCTAssertEqual(DirectHost(paired()).name, "mac-studio")
        XCTAssertEqual(DirectHost(paired("studio.local")).name, "studio")
        // An address has no label to shorten to.
        XCTAssertEqual(DirectHost(paired("127.0.0.1")).name, "127.0.0.1")
        XCTAssertEqual(DirectHost(paired("::1")).name, "::1")
        XCTAssertEqual(DirectHost(paired()).address, "mac-studio.tail1a2b.ts.net:47821")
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
