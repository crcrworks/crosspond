import Darwin
import Foundation

// MARK: - The OAuth client a tailnet admin creates

/// The per-tailnet OAuth client Crosspond uses to read the device list (issue
/// #525). Unlike an OAuth app, an OAuth client's device read is documented:
/// the Trust credentials page offers `devices:core:read`, and the client
/// credentials grant mints an API bearer for it. The client is created by an
/// Owner/Admin for one tailnet, so these values belong to the person who set
/// the tailnet up, not to a build.
struct TailscaleClientCredentials: Codable, Equatable, Sendable {
    var clientId: String
    var clientSecret: String

    var isComplete: Bool {
        !clientId.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && !clientSecret.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
}

/// A short-lived API token from the client-credentials grant. Tailscale
/// returns no refresh token; another grant mints a new one when this expires.
struct TailscaleAccessToken: Codable, Equatable, Sendable {
    var token: String
    var expiresAt: Date

    var isExpired: Bool { Date() >= expiresAt }
}

enum TailscaleOAuthConfig {
    static let tokenURL = URL(string: "https://api.tailscale.com/api/v2/oauth/token")!
    static let devicesURL = URL(string: "https://api.tailscale.com/api/v2/tailnet/-/devices")!
    /// The documented read-only scope for `GET /tailnet/{tailnet}/devices`.
    /// Never `devices:core`: discovery has no reason to authorize or remove a
    /// machine.
    static let scope = "devices:core:read"

    /// The direct listener's default port. The Tailscale device record does
    /// not carry it, so discovery probes this one; a custom port is Add by
    /// Address's job.
    static let directPort: UInt16 = 47821
}

enum TailscaleError: LocalizedError, Equatable {
    case configuration(String)
    case unauthorized
    case api(String)
    case network(String)

    var errorDescription: String? {
        switch self {
        case let .configuration(message), let .api(message), let .network(message):
            return message
        case .unauthorized:
            return "Tailscale rejected the access token. Check the OAuth client and try again."
        }
    }
}

// MARK: - Keychain

enum TailscaleCredentialStore {
    private static let service = "sh.zeron.ios"
    private static let clientAccount = "tailscale-oauth-client"
    private static let tokenAccount = "tailscale-access-token"

    static func client() -> TailscaleClientCredentials? {
        Keychain.load(service: service, account: clientAccount)
            .flatMap { try? JSONDecoder().decode(TailscaleClientCredentials.self, from: $0) }
    }

    static func save(client: TailscaleClientCredentials) {
        guard let data = try? JSONEncoder().encode(client) else { return }
        Keychain.save(data, service: service, account: clientAccount, accessible: kSecAttrAccessibleWhenUnlockedThisDeviceOnly)
    }

    static func clearClient() {
        Keychain.delete(service: service, account: clientAccount)
    }

    static func token() -> TailscaleAccessToken? {
        guard let token = Keychain.load(service: service, account: tokenAccount)
            .flatMap({ try? JSONDecoder().decode(TailscaleAccessToken.self, from: $0) }),
            !token.isExpired
        else { return nil }
        return token
    }

    static func save(token: TailscaleAccessToken) {
        guard let data = try? JSONEncoder().encode(token) else { return }
        Keychain.save(data, service: service, account: tokenAccount, accessible: kSecAttrAccessibleWhenUnlockedThisDeviceOnly)
    }

    static func clearToken() {
        Keychain.delete(service: service, account: tokenAccount)
    }

    static func clear() {
        clearToken()
        clearClient()
    }
}

// MARK: - The client-credentials request

enum TailscaleClientCredentialsRequest {
    /// The `application/x-www-form-urlencoded` body for
    /// `grant_type=client_credentials`. `scope` asks only for the read-only
    /// device scope the OAuth client was created with.
    static func tokenForm(clientId: String, clientSecret: String) -> String {
        [
            ("grant_type", "client_credentials"),
            ("client_id", clientId),
            ("client_secret", clientSecret),
            ("scope", TailscaleOAuthConfig.scope),
        ]
        .map { "\(formEncode($0.0))=\(formEncode($0.1))" }
        .joined(separator: "&")
    }

    /// `application/x-www-form-urlencoded`, not a URL query string: a `+` in
    /// a credential is a plus here, never a space.
    private static func formEncode(_ value: String) -> String {
        var allowed = CharacterSet.alphanumerics
        allowed.insert(charactersIn: "-._~")
        return value.addingPercentEncoding(withAllowedCharacters: allowed) ?? ""
    }
}

// MARK: - Tailnet devices

/// One `GET /tailnet/-/devices` row, trimmed to what discovery reads.
struct TailscaleDevice: Decodable, Equatable, Sendable {
    var id: String?
    var nodeId: String?
    var name: String?
    var hostname: String?
    var addresses: [String]?
    var os: String?
    var online: Bool?
}

struct TailscaleDeviceList: Decodable, Sendable {
    var devices: [TailscaleDevice]
}

/// A device worth dialing: online, not a phone, and with an address this iOS
/// device can resolve. Nothing here is proof it is a Crosspond host; that is
/// `/healthz`'s answer.
struct TailscaleDeviceCandidate: Equatable, Sendable {
    var host: String
    var name: String
    var platform: String?
    var deviceId: String?
}

enum TailscaleDevices {
    static func candidates(from devices: [TailscaleDevice]) -> [TailscaleDeviceCandidate] {
        var seen = Set<String>()
        return devices.compactMap { device in
            // Offline devices cannot be probed; an older API answer without
            // an online flag is still worth one try.
            if device.online == false { return nil }
            let platform = device.os?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
            if let platform, ["ios", "android"].contains(platform.lowercased()) { return nil }
            guard let host = dialAddress(for: device) else { return nil }
            let key = host.lowercased()
            guard seen.insert(key).inserted else { return nil }
            return TailscaleDeviceCandidate(
                host: host,
                name: displayName(for: device, fallback: host),
                platform: platform,
                deviceId: device.nodeId?.nilIfEmpty ?? device.id?.nilIfEmpty
            )
        }
    }

    /// Dial MagicDNS first, then the short host name, then an address. A
    /// tailnet without MagicDNS still gives the API's `addresses`.
    static func dialAddress(for device: TailscaleDevice) -> String? {
        if let name = magicDNSName(device.name) { return name }
        if let hostname = device.hostname?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty,
           !hostname.contains(" ") {
            return hostname
        }
        guard let addresses = device.addresses else { return nil }
        let usable = addresses.filter { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        // IPv4 first: a tailnet's v6 route is less consistently usable from
        // an iPhone's current network than its v4 one.
        return usable.first { !$0.contains(":") } ?? usable.first
    }

    static func displayName(for device: TailscaleDevice, fallback: String) -> String {
        if let hostname = device.hostname?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty {
            return hostname
        }
        if let name = magicDNSName(device.name) {
            return name.split(separator: ".").first.map(String.init) ?? name
        }
        return fallback
    }

    /// MagicDNS names end in a dot in the API (`host.tailnet.ts.net.`); a URL
    /// host must not.
    static func magicDNSName(_ raw: String?) -> String? {
        guard var name = raw?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty else { return nil }
        while name.hasSuffix(".") { name.removeLast() }
        guard !name.isEmpty, !name.contains(" "), !name.contains("/") else { return nil }
        return name
    }
}

// MARK: - The Tailscale API

enum TailscaleAPI {
    static func clientCredentialsToken(
        clientId: String,
        clientSecret: String,
        session: URLSession = .shared
    ) async throws -> TailscaleAccessToken {
        var request = URLRequest(url: TailscaleOAuthConfig.tokenURL)
        request.httpMethod = "POST"
        request.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.timeoutInterval = 20
        request.httpBody = TailscaleClientCredentialsRequest.tokenForm(
            clientId: clientId,
            clientSecret: clientSecret
        ).data(using: .utf8)

        let (data, response) = try await session.data(for: request)
        guard let http = response as? HTTPURLResponse else {
            throw TailscaleError.network("Tailscale didn't answer the token request. Try again.")
        }
        guard (200..<300).contains(http.statusCode) else {
            let answer = try? JSONDecoder().decode(TailscaleTokenError.self, from: data)
            let detail = answer?.errorDescription ?? answer?.error ?? "HTTP \(http.statusCode)"
            throw TailscaleError.configuration("Tailscale refused the OAuth client: \(detail)")
        }
        do {
            let answer = try JSONDecoder().decode(TailscaleTokenAnswer.self, from: data)
            return TailscaleAccessToken(
                token: answer.accessToken,
                expiresAt: Date().addingTimeInterval(TimeInterval(answer.expiresIn ?? 3600))
            )
        } catch {
            throw TailscaleError.network("Tailscale's token answer didn't read. Try again.")
        }
    }

    static func listDevices(token: String, session: URLSession = .shared) async throws -> [TailscaleDevice] {
        var request = URLRequest(url: TailscaleOAuthConfig.devicesURL)
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.timeoutInterval = 20
        let (data, response) = try await session.data(for: request)
        guard let http = response as? HTTPURLResponse else {
            throw TailscaleError.network("Tailscale didn't answer. Try again.")
        }
        switch http.statusCode {
        case 200..<300:
            do {
                return try JSONDecoder().decode(TailscaleDeviceList.self, from: data).devices
            } catch {
                throw TailscaleError.api("Tailscale's device list didn't read. Try again.")
            }
        case 401, 403:
            throw TailscaleError.unauthorized
        default:
            throw TailscaleError.api("Tailscale answered \(http.statusCode) for the device list.")
        }
    }
}

// MARK: - Is this phone on a tailnet?

/// Tailscale for iOS has no CLI and no documented deep link, so the phone
/// cannot ask it directly. What it can see is the tunnel's own interface: a
/// `utun` device holding an address in Tailscale's IPv4 CGNAT range
/// (`100.64.0.0/10`) or IPv6 ULA (`fd7a:115c:a1e0::/48`). That is the
/// "connected to the tailnet" check the pairing screen makes before it asks
/// Tailscale for a device list.
enum TailscaleReachability {
    static func isConnected() -> Bool {
        var head: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&head) == 0, let first = head else { return false }
        defer { freeifaddrs(first) }
        var cursor: UnsafeMutablePointer<ifaddrs>? = first
        while let pointer = cursor {
            let interface = pointer.pointee
            defer { cursor = interface.ifa_next }
            guard String(cString: interface.ifa_name).hasPrefix("utun"),
                  let address = interface.ifa_addr
            else { continue }
            let family = address.pointee.sa_family
            guard family == sa_family_t(AF_INET) || family == sa_family_t(AF_INET6) else { continue }
            var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            guard getnameinfo(
                address,
                socklen_t(address.pointee.sa_len),
                &host,
                socklen_t(host.count),
                nil,
                0,
                NI_NUMERICHOST
            ) == 0 else { continue }
            if isTailscaleAddress(String(cString: host)) { return true }
        }
        return false
    }

    /// A Tailscale address on any interface, for the tests and for the one
    /// check above. Carrier CGNAT on `pdp_ip0` is why the caller also requires
    /// a `utun` interface.
    static func isTailscaleAddress(_ address: String) -> Bool {
        let address = address.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if address.contains(":") {
            return address.hasPrefix("fd7a:115c:a1e0:")
        }
        let parts = address.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 4,
              let first = UInt8(parts[0]),
              let second = UInt8(parts[1]),
              parts.dropFirst(2).allSatisfy({ UInt8($0) != nil })
        else { return false }
        return first == 100 && (64...127).contains(second)
    }
}

private struct TailscaleTokenAnswer: Decodable {
    var accessToken: String
    var expiresIn: Int?

    enum CodingKeys: String, CodingKey {
        case accessToken = "access_token"
        case expiresIn = "expires_in"
    }
}

private struct TailscaleTokenError: Decodable {
    var error: String?
    var errorDescription: String?

    enum CodingKeys: String, CodingKey {
        case error
        case errorDescription = "error_description"
    }
}
