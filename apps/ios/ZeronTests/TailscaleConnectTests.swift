import XCTest
@testable import Zeron

/// The pure half of Connect with Tailscale (issue #525): the OAuth client
/// credentials request, the device-list decode, the address a candidate is
/// dialed at, and the tailnet interface check. None of it needs a tailnet, a
/// token or a host.
final class TailscaleConnectTests: XCTestCase {
    func testTokenFormRequestsOnlyTheReadOnlyDeviceScope() {
        let form = TailscaleClientCredentialsRequest.tokenForm(
            clientId: "client-123",
            clientSecret: "secret-123"
        )
        let items = URLComponents(string: "?\(form)")?.queryItems ?? []
        func value(_ name: String) -> String? { items.first { $0.name == name }?.value }

        XCTAssertEqual(value("grant_type"), "client_credentials")
        XCTAssertEqual(value("client_id"), "client-123")
        XCTAssertEqual(value("client_secret"), "secret-123")
        XCTAssertEqual(value("scope"), "devices:core:read")
        XCTAssertFalse(form.contains("devices:core&"), "write-capable devices:core is never requested")
    }

    func testTokenFormIsFormEncodedNotAQueryString() {
        let form = TailscaleClientCredentialsRequest.tokenForm(
            clientId: "client-123",
            clientSecret: "a+b"
        )
        XCTAssertTrue(form.contains("client_secret=a%2Bb"), "a plus in a secret is not a space")
        let items = URLComponents(string: "?\(form)")?.queryItems ?? []
        XCTAssertEqual(items.first { $0.name == "client_secret" }?.value, "a+b")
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

    func testTailscaleAddressRanges() {
        XCTAssertTrue(TailscaleReachability.isTailscaleAddress("100.64.0.1"))
        XCTAssertTrue(TailscaleReachability.isTailscaleAddress("100.127.255.254"))
        XCTAssertFalse(TailscaleReachability.isTailscaleAddress("100.63.255.255"))
        XCTAssertFalse(TailscaleReachability.isTailscaleAddress("100.128.0.1"))
        XCTAssertFalse(TailscaleReachability.isTailscaleAddress("192.168.1.2"))

        XCTAssertTrue(TailscaleReachability.isTailscaleAddress("fd7a:115c:a1e0::1"))
        XCTAssertFalse(TailscaleReachability.isTailscaleAddress("fd7a:115c:a1e1::1"))
        XCTAssertFalse(TailscaleReachability.isTailscaleAddress("2606:4700::1"))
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
