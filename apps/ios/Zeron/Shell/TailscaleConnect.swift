import AuthenticationServices
import CryptoKit
import Foundation
import Network
import UIKit

// MARK: - The OAuth app a tailnet admin creates

/// The per-tailnet OAuth app Crosspond uses to read the device list (issue
/// #525). Tailscale OAuth apps are created by an Owner/Admin for one tailnet;
/// there is no public app registration, so these values belong to the person
/// who set the tailnet up, not to a build.
struct TailscaleOAuthApp: Codable, Equatable, Sendable {
    var clientId: String
    var clientSecret: String

    var isComplete: Bool {
        !clientId.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && !clientSecret.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
}

/// A short-lived API token from the authorization-code exchange. Tailscale's
/// OAuth apps return no refresh token, so this is only useful until it expires.
struct TailscaleAccessToken: Codable, Equatable, Sendable {
    var token: String
    var expiresAt: Date

    var isExpired: Bool { Date() >= expiresAt }
}

enum TailscaleOAuthConfig {
    static let authorizeURL = URL(string: "https://login.tailscale.com/a/oauth_authorize")!
    static let tokenURL = URL(string: "https://api.tailscale.com/api/v2/oauth/token")!
    static let devicesURL = URL(string: "https://api.tailscale.com/api/v2/tailnet/-/devices")!
    static let scope = "devices:core:read"

    /// Tailscale accepts `http` only for loopback redirect URIs, which is the
    /// one shape a native app can receive without a public https domain.
    static let redirectHost = "127.0.0.1"
    static let redirectPort: UInt16 = 47822
    static let redirectPath = "/oauth/callback"
    static var redirectURI: String { "http://\(redirectHost):\(redirectPort)\(redirectPath)" }

    /// The direct listener's default port. The Tailscale device record does
    /// not carry it, so discovery probes this one; a custom port is Add by
    /// Address's job.
    static let directPort: UInt16 = 47821
}

enum TailscaleError: LocalizedError, Equatable {
    case cancelled
    case configuration(String)
    case callback(String)
    case oauth(String)
    case unauthorized
    case api(String)

    var errorDescription: String? {
        switch self {
        case .cancelled:
            return "Tailscale sign-in was cancelled."
        case let .configuration(message), let .callback(message), let .oauth(message), let .api(message):
            return message
        case .unauthorized:
            return "Tailscale rejected the access token. Sign in again."
        }
    }
}

// MARK: - Keychain

enum TailscaleCredentialStore {
    private static let service = "sh.zeron.ios"
    private static let appAccount = "tailscale-oauth-app"
    private static let tokenAccount = "tailscale-access-token"

    static func app() -> TailscaleOAuthApp? {
        Keychain.load(service: service, account: appAccount)
            .flatMap { try? JSONDecoder().decode(TailscaleOAuthApp.self, from: $0) }
    }

    static func save(app: TailscaleOAuthApp) {
        guard let data = try? JSONEncoder().encode(app) else { return }
        Keychain.save(data, service: service, account: appAccount, accessible: kSecAttrAccessibleWhenUnlockedThisDeviceOnly)
    }

    static func clearApp() {
        Keychain.delete(service: service, account: appAccount)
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
        clearApp()
    }
}

// MARK: - PKCE and the authorization request

struct TailscalePKCE: Equatable {
    let verifier: String
    let challenge: String

    init(verifier: String = TailscalePKCE.randomVerifier()) {
        self.verifier = verifier
        let digest = SHA256.hash(data: Data(verifier.utf8))
        challenge = Data(digest).tailscaleBase64URL
    }

    /// 48 random bytes as base64url: 64 characters, inside RFC 7636's 43–128.
    static func randomVerifier() -> String {
        var generator = SystemRandomNumberGenerator()
        var bytes = [UInt8]()
        bytes.reserveCapacity(48)
        for _ in 0..<48 { bytes.append(UInt8.random(in: 0...255, using: &generator)) }
        return Data(bytes).tailscaleBase64URL
    }
}

enum TailscaleOAuthRequest {
    static func authorizeURL(clientId: String, state: String, pkce: TailscalePKCE) -> URL {
        var components = URLComponents(url: TailscaleOAuthConfig.authorizeURL, resolvingAgainstBaseURL: false)!
        components.queryItems = [
            URLQueryItem(name: "client_id", value: clientId),
            URLQueryItem(name: "redirect_uri", value: TailscaleOAuthConfig.redirectURI),
            URLQueryItem(name: "scope", value: TailscaleOAuthConfig.scope),
            URLQueryItem(name: "state", value: state),
            URLQueryItem(name: "response_type", value: "code"),
            URLQueryItem(name: "code_challenge", value: pkce.challenge),
            URLQueryItem(name: "code_challenge_method", value: "S256"),
        ]
        return components.url!
    }

    /// The `application/x-www-form-urlencoded` body for the code exchange.
    /// `code_verifier` rides beside the secret even though Tailscale's guide
    /// only documents the secret: it costs nothing and protects the code if
    /// Tailscale starts supporting public clients.
    static func tokenForm(
        code: String,
        clientId: String,
        clientSecret: String,
        pkce: TailscalePKCE
    ) -> String {
        [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", clientId),
            ("client_secret", clientSecret),
            ("redirect_uri", TailscaleOAuthConfig.redirectURI),
            ("code_verifier", pkce.verifier),
        ]
        .map { "\(formEncode($0.0))=\(formEncode($0.1))" }
        .joined(separator: "&")
    }

    /// `application/x-www-form-urlencoded`, not a URL query string: a `+` in
    /// a code is a plus here, never a space.
    private static func formEncode(_ value: String) -> String {
        var allowed = CharacterSet.alphanumerics
        allowed.insert(charactersIn: "-._~")
        return value.addingPercentEncoding(withAllowedCharacters: allowed) ?? ""
    }
}

enum TailscaleOAuthCallback {
    /// The `code` from a loopback callback, after checking `state`. An
    /// `error=access_denied` answer is surfaced as the refusal it is, not as
    /// a missing code.
    static func code(from url: URL, expectedState: String) throws -> String {
        let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
        func value(_ name: String) -> String? {
            items.first { $0.name == name }?.value
        }
        if let error = value("error") {
            let detail = value("error_description") ?? error
            throw TailscaleError.oauth("Tailscale didn't authorize this app: \(detail)")
        }
        guard value("state") == expectedState else {
            throw TailscaleError.callback("Tailscale's answer didn't match this sign-in. Try again.")
        }
        guard let code = value("code"), !code.isEmpty else {
            throw TailscaleError.callback("Tailscale didn't return an authorization code. Try again.")
        }
        return code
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

enum TailscaleAPI {
    static func listDevices(token: String, session: URLSession = .shared) async throws -> [TailscaleDevice] {
        var request = URLRequest(url: TailscaleOAuthConfig.devicesURL)
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.timeoutInterval = 20
        let (data, response) = try await session.data(for: request)
        guard let http = response as? HTTPURLResponse else {
            throw TailscaleError.api("Tailscale didn't answer. Try again.")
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

// MARK: - Loopback callback

/// Receives `http://127.0.0.1:47822/oauth/callback?…` while the browser sheet
/// shows Tailscale's consent page. Tailscale allows `http` only for a loopback
/// redirect, and a loopback port is the one redirect a native app can own
/// without a public https domain.
final class LoopbackCallbackServer {
    private let port: UInt16
    private let onResult: (Result<URL, Error>) -> Void
    private let queue = DispatchQueue(label: "sh.zeron.tailscale.callback")
    private let lock = NSLock()
    private var listener: NWListener?
    private var finished = false

    init(port: UInt16, onResult: @escaping (Result<URL, Error>) -> Void) {
        self.port = port
        self.onResult = onResult
    }

    func start() throws {
        guard let nwPort = NWEndpoint.Port(rawValue: port) else {
            throw TailscaleError.callback("Couldn't open the Tailscale callback port.")
        }
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(
            host: NWEndpoint.Host(TailscaleOAuthConfig.redirectHost),
            port: nwPort
        )
        let listener = try NWListener(using: parameters)
        listener.stateUpdateHandler = { [weak self] state in
            guard case let .failed(error) = state else { return }
            self?.finish(.failure(error))
        }
        listener.newConnectionHandler = { [weak self] connection in
            self?.accept(connection)
        }
        listener.start(queue: queue)
        self.listener = listener
    }

    func stop() {
        lock.lock()
        finished = true
        lock.unlock()
        listener?.cancel()
        listener = nil
    }

    private func accept(_ connection: NWConnection) {
        connection.start(queue: queue)
        connection.receive(minimumIncompleteLength: 1, maximumLength: 16 * 1024) { [weak self] data, _, _, _ in
            guard let self else {
                connection.cancel()
                return
            }
            if let data, let text = String(data: data, encoding: .utf8),
               let first = text.split(separator: "\r\n").first {
                let parts = first.split(separator: " ")
                if parts.count >= 2 {
                    let path = String(parts[1])
                    if path.hasPrefix(TailscaleOAuthConfig.redirectPath),
                       let url = URL(string: "http://\(TailscaleOAuthConfig.redirectHost):\(self.port)\(path)") {
                        self.respond(connection, status: "200 OK", body: "<!doctype html><meta name=viewport content='width=device-width'><body style='font:17px -apple-system;padding:2em'>You can close this window and return to Zeron.</body>")
                        self.finish(.success(url))
                        return
                    }
                }
            }
            self.respond(connection, status: "404 Not Found", body: "Not found")
            connection.cancel()
        }
    }

    private func respond(_ connection: NWConnection, status: String, body: String) {
        let bodyData = Data(body.utf8)
        let head = "HTTP/1.1 \(status)\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: \(bodyData.count)\r\nConnection: close\r\n\r\n"
        var response = Data(head.utf8)
        response.append(bodyData)
        connection.send(content: response, completion: .contentProcessed { _ in connection.cancel() })
    }

    private func finish(_ result: Result<URL, Error>) {
        lock.lock()
        if finished {
            lock.unlock()
            return
        }
        finished = true
        lock.unlock()
        listener?.cancel()
        listener = nil
        onResult(result)
    }
}

// MARK: - OAuth session

/// One call resumes the continuation, whichever of the browser sheet, the
/// loopback server or an error gets there first.
private final class TailscaleOnce {
    private let lock = NSLock()
    private var done = false
    private let body: (Result<String, Error>) -> Void

    init(_ body: @escaping (Result<String, Error>) -> Void) {
        self.body = body
    }

    func finish(_ result: Result<String, Error>) {
        lock.lock()
        if done {
            lock.unlock()
            return
        }
        done = true
        lock.unlock()
        body(result)
    }
}

@MainActor
final class TailscaleOAuth: NSObject, ASWebAuthenticationPresentationContextProviding {
    private var session: ASWebAuthenticationSession?
    private var server: LoopbackCallbackServer?
    private weak var anchor: UIViewController?

    /// Show Tailscale's consent page and exchange the code. The access token
    /// is returned to the caller, which stores it only for its short life.
    func accessToken(app: TailscaleOAuthApp, from host: UIViewController) async throws -> TailscaleAccessToken {
        guard app.isComplete else { throw TailscaleError.configuration("Add the OAuth app's client ID and secret first.") }
        anchor = host
        let state = UUID().uuidString
        let pkce = TailscalePKCE()
        let url = TailscaleOAuthRequest.authorizeURL(clientId: app.clientId, state: state, pkce: pkce)
        let code = try await callbackCode(authorizeURL: url, state: state)
        return try await exchange(code: code, app: app, pkce: pkce)
    }

    private func callbackCode(authorizeURL: URL, state: String) async throws -> String {
        try await withCheckedThrowingContinuation { continuation in
            let once = TailscaleOnce { result in
                Task { @MainActor in
                    self.session?.cancel()
                    self.session = nil
                    self.server?.stop()
                    self.server = nil
                    continuation.resume(with: result)
                }
            }
            do {
                let server = LoopbackCallbackServer(port: TailscaleOAuthConfig.redirectPort) { result in
                    switch result {
                    case let .success(callback):
                        do {
                            once.finish(.success(try TailscaleOAuthCallback.code(from: callback, expectedState: state)))
                        } catch {
                            once.finish(.failure(error))
                        }
                    case let .failure(error):
                        once.finish(.failure(error))
                    }
                }
                try server.start()
                self.server = server

                // The real answer comes back through the loopback server. The
                // session's own completion only says that the person closed
                // the sheet (or that the session couldn't start).
                let session = ASWebAuthenticationSession(
                    url: authorizeURL,
                    callbackURLScheme: "zeron-tailscale"
                ) { callback, error in
                    if let callback,
                       let code = try? TailscaleOAuthCallback.code(from: callback, expectedState: state) {
                        once.finish(.success(code))
                        return
                    }
                    if let error = error as? ASWebAuthenticationSessionError, error.code == .canceledLogin {
                        once.finish(.failure(TailscaleError.cancelled))
                    } else if let error {
                        once.finish(.failure(error))
                    } else {
                        once.finish(.failure(TailscaleError.callback("Tailscale didn't return an authorization code.")))
                    }
                }
                session.presentationContextProvider = self
                session.prefersEphemeralWebBrowserSession = false
                self.session = session
                if !session.start() {
                    once.finish(.failure(TailscaleError.oauth("Couldn't open Tailscale's sign-in page.")))
                }
            } catch {
                once.finish(.failure(error))
            }
        }
    }

    private func exchange(code: String, app: TailscaleOAuthApp, pkce: TailscalePKCE) async throws -> TailscaleAccessToken {
        var request = URLRequest(url: TailscaleOAuthConfig.tokenURL)
        request.httpMethod = "POST"
        request.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.timeoutInterval = 20
        request.httpBody = TailscaleOAuthRequest.tokenForm(
            code: code,
            clientId: app.clientId,
            clientSecret: app.clientSecret,
            pkce: pkce
        ).data(using: .utf8)

        let (data, response) = try await URLSession.shared.data(for: request)
        guard let http = response as? HTTPURLResponse else {
            throw TailscaleError.oauth("Tailscale didn't answer the token request. Try again.")
        }
        guard (200..<300).contains(http.statusCode) else {
            let answer = try? JSONDecoder().decode(TailscaleTokenError.self, from: data)
            let detail = answer?.errorDescription ?? answer?.error ?? "HTTP \(http.statusCode)"
            throw TailscaleError.oauth("Tailscale refused the sign-in: \(detail)")
        }
        do {
            let answer = try JSONDecoder().decode(TailscaleTokenAnswer.self, from: data)
            return TailscaleAccessToken(
                token: answer.accessToken,
                expiresAt: Date().addingTimeInterval(TimeInterval(answer.expiresIn ?? 3600))
            )
        } catch {
            throw TailscaleError.oauth("Tailscale's token answer didn't read. Try again.")
        }
    }

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        anchor?.view.window ?? ASPresentationAnchor()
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

extension Data {
    var tailscaleBase64URL: String {
        base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }
}
