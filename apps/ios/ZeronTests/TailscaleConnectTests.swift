import XCTest
@testable import Zeron

/// The pure half of Connect with Tailscale (issue #525): the OAuth request,
/// the loopback answer, the device-list decode and the address a candidate is
/// dialed at. None of it needs a tailnet, a browser or a host.
final class TailscaleConnectTests: XCTestCase {
    // RFC 7636 Appendix B.
    private let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
    private let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"

    func testPKCEChallengeIsTheRFC7636Vector() {
        XCTAssertEqual(TailscalePKCE(verifier: verifier).challenge, challenge)
    }

    func testAuthorizeURLRequestsOnlyReadOnlyDevicesAndTheLoopbackRedirect() {
        let state = "state-123"
        let url = TailscaleOAuthRequest.authorizeURL(
            clientId: "app-123",
            state: state,
            pkce: TailscalePKCE(verifier: verifier)
        )
        let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
        func value(_ name: String) -> String? { items.first { $0.name == name }?.value }

        XCTAssertEqual(url.host, "login.tailscale.com")
        XCTAssertEqual(value("client_id"), "app-123")
        XCTAssertEqual(value("scope"), "devices:core:read")
        XCTAssertEqual(value("redirect_uri"), "http://127.0.0.1:47822/oauth/callback")
        XCTAssertEqual(value("response_type"), "code")
        XCTAssertEqual(value("state"), state)
        XCTAssertEqual(value("code_challenge"), challenge)
        XCTAssertEqual(value("code_challenge_method"), "S256")
        XCTAssertFalse(url.absoluteString.contains("devices:core&"), "write-capable devices:core is never requested")
    }

    func testTokenFormCarriesTheCodeAndThePinnedRedirect() {
        let form = TailscaleOAuthRequest.tokenForm(
            code: "code 1",
            clientId: "app-123",
            clientSecret: "secret-123",
            pkce: TailscalePKCE(verifier: verifier)
        )
        let items = URLComponents(string: "?\(form)")?.queryItems ?? []
        func value(_ name: String) -> String? { items.first { $0.name == name }?.value }

        XCTAssertEqual(value("grant_type"), "authorization_code")
        XCTAssertEqual(value("code"), "code 1")
        XCTAssertEqual(value("client_id"), "app-123")
        XCTAssertEqual(value("client_secret"), "secret-123")
        XCTAssertEqual(value("redirect_uri"), "http://127.0.0.1:47822/oauth/callback")
        XCTAssertEqual(value("code_verifier"), verifier)
    }

    func testTokenFormIsFormEncodedNotAQueryString() {
        let form = TailscaleOAuthRequest.tokenForm(
            code: "a+b",
            clientId: "app-123",
            clientSecret: "secret-123",
            pkce: TailscalePKCE(verifier: verifier)
        )
        XCTAssertTrue(form.contains("code=a%2Bb"), "a plus in a code is not a space")
        let items = URLComponents(string: "?\(form)")?.queryItems ?? []
        XCTAssertEqual(items.first { $0.name == "code" }?.value, "a+b")
    }

    func testACallbackNeedsTheSameStateAndACode() throws {
        let url = URL(string: "http://127.0.0.1:47822/oauth/callback?code=abc&state=s1")!
        XCTAssertEqual(try TailscaleOAuthCallback.code(from: url, expectedState: "s1"), "abc")
        XCTAssertThrowsError(try TailscaleOAuthCallback.code(from: url, expectedState: "other")) { error in
            XCTAssertEqual(error as? TailscaleError, .callback("Tailscale's answer didn't match this sign-in. Try again."))
        }
        let denied = URL(string: "http://127.0.0.1:47822/oauth/callback?error=access_denied&state=s1")!
        XCTAssertThrowsError(try TailscaleOAuthCallback.code(from: denied, expectedState: "s1"))
    }

    func testDeviceListDecodesAndKeepsOnlyAProbeableHostCandidate() {
        let json = """
        {
          "devices": [
            {"id":"1","nodeId":"n1","name":"studio.tail.ts.net.","hostname":"studio","addresses":["100.64.0.2","fd7a::2"],"os":"macOS","online":true},
            {"id":"2","name":"sleepy.tail.ts.net.","hostname":"sleepy","addresses":["100.64.0.3"],"os":"linux","online":false},
            {"id":"3","name":"phone.tail.ts.net.","hostname":"phone","addresses":["100.64.0.4"],"os":"iOS","online":true},
            {"id":"4","name":"","hostname":"","addresses":["100.64.0.5"],"os":"linux","online":true}
          ]
        }
        """
        let devices = try! JSONDecoder().decode(TailscaleDeviceList.self, from: Data(json.utf8)).devices
        let candidates = TailscaleDevices.candidates(from: devices)

        XCTAssertEqual(candidates.map(\.host), ["studio.tail.ts.net", "100.64.0.5"])
        XCTAssertEqual(candidates[0].name, "studio")
        XCTAssertEqual(candidates[0].platform, "macOS")
        XCTAssertEqual(candidates[0].deviceId, "n1")
        XCTAssertEqual(candidates[1].name, "100.64.0.5")
    }

    func testDialAddressPrefersMagicDNSThenHostnameThenIPv4() {
        let magic = TailscaleDevice(name: "studio.tail.ts.net.", hostname: "studio", addresses: ["fd7a::2", "100.64.0.2"])
        XCTAssertEqual(TailscaleDevices.dialAddress(for: magic), "studio.tail.ts.net")

        let named = TailscaleDevice(name: "", hostname: "studio", addresses: ["100.64.0.2"])
        XCTAssertEqual(TailscaleDevices.dialAddress(for: named), "studio")

        let addressed = TailscaleDevice(name: "", hostname: "", addresses: ["fd7a::2", "100.64.0.2"])
        XCTAssertEqual(TailscaleDevices.dialAddress(for: addressed), "100.64.0.2")

        XCTAssertNil(TailscaleDevices.dialAddress(for: TailscaleDevice(name: "", hostname: "", addresses: [])))
    }

    func testDuplicateAddressesAreProbedOnce() {
        let device = TailscaleDevice(name: "studio.tail.ts.net", hostname: "studio", addresses: ["100.64.0.2"], os: "macOS", online: true)
        var second = device
        second.id = "other"
        let candidates = TailscaleDevices.candidates(from: [device, second])
        XCTAssertEqual(candidates.count, 1)
    }
}

private extension TailscaleDevice {
    init(name: String?, hostname: String?, addresses: [String], os: String? = nil, online: Bool? = true) {
        self.init(
            id: nil,
            nodeId: nil,
            name: name,
            hostname: hostname,
            addresses: addresses,
            os: os,
            online: online
        )
    }
}
