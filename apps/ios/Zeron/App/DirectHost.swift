import Foundation

/// A host this phone paired with by its pairing string (ADR 0038), kept in the
/// Keychain: where the host listens, the bearer it minted, and the certificate
/// pin its TLS is checked against. Nothing here is an account — there is no
/// sign-in, no organization, and no edge in the middle.
struct DirectHost: Codable, Equatable {
    var host: String
    var port: UInt16
    /// `https://host:port` — the host's base URL, and the client's `edge_url`.
    var url: String
    var token: String
    /// Lowercase hex SHA-256 of the host's certificate.
    var fingerprint: String

    init(_ paired: PairedHost) {
        host = paired.host
        port = paired.port
        url = paired.url
        token = paired.token
        fingerprint = paired.fingerprint
    }

    /// "mac-studio" — the first label of the name the host was given. An
    /// address is all of it: `127.0.0.1` has no name to shorten to.
    var name: String {
        let labels = host.split(separator: ".").map(String.init)
        let isAddress = labels.count == 4 && labels.allSatisfy { label in
            !label.isEmpty && label.allSatisfy { $0.isNumber }
        }
        guard !isAddress, !host.contains(":"), let first = labels.first, !first.isEmpty else { return host }
        return first
    }

    /// "mac-studio.tail1a2b.ts.net:47821" — the whole address, shown small.
    var address: String { "\(host):\(port)" }
}

/// The pairing, read at launch from `-pairing <string>` (screenshots and UI
/// tests): the same parse the paste sheet runs, without the probe — a host
/// that is not up yet still opens, as Unreachable.
extension DirectHost {
    static func launchArgument() -> DirectHost? {
        let args = ProcessInfo.processInfo.arguments
        guard let i = args.firstIndex(of: "-pairing"), i + 1 < args.count,
              let paired = try? parsePairing(pairing: args[i + 1])
        else { return nil }
        return DirectHost(paired)
    }
}

/// The one paired host this device keeps (ADR 0038: a phone pairs with a host,
/// not a list of them). The Keychain item holds all five pieces together, so
/// an unpair is one delete.
enum DirectHostStore {
    private static let service = "sh.zeron.ios"
    private static let account = "direct-host"

    static func load() -> DirectHost? {
        Keychain.load(service: service, account: account)
            .flatMap { try? JSONDecoder().decode(DirectHost.self, from: $0) }
    }

    static func save(_ host: DirectHost) {
        if let data = try? JSONEncoder().encode(host) {
            Keychain.save(data, service: service, account: account)
        }
    }

    static func clear() {
        Keychain.delete(service: service, account: account)
    }
}

/// The paired host's link, as Devices and the welcome page say it: the core's
/// connectivity, read as one host's reachability (the pin check, the bearer,
/// and the path all land in the same state).
enum DirectHostState: Equatable {
    case connecting
    case connected
    case unreachable(String)

    static func read(_ connectivity: Connectivity?) -> DirectHostState {
        guard let connectivity else { return .connecting }
        switch connectivity.state {
        case .connected:
            return .connected
        case .offline:
            return .unreachable("This phone is offline.")
        case .reconnecting:
            let failure = connectivity.lastFailure?.trimmingCharacters(in: .whitespacesAndNewlines)
            guard let failure, !failure.isEmpty else { return .connecting }
            return .unreachable(Self.friendly(failure))
        case .disabled:
            // Nothing dialed yet: the first dial is the connecting state.
            return .connecting
        }
    }

    /// The core's failure text, said the way the pairing sheet says it: which
    /// half of the pairing is wrong, when that is what it is.
    private static func friendly(_ failure: String) -> String {
        let lower = failure.lowercased()
        if lower.contains("certificate") { return "This host's certificate doesn't match its pin." }
        if lower.contains("unauthorized") || lower.contains("forbidden") || lower.contains("token")
            || lower.contains("401") || lower.contains("403") {
            return "The host rejected this pairing. Pair again."
        }
        return "Can't reach the host."
    }

    var online: Bool { self == .connected }

    /// One line under the host's name: the state, then why when it is not up.
    var line: String {
        switch self {
        case .connecting: return "Connecting to the host…"
        case .connected: return "Connected directly"
        case let .unreachable(why): return "Unreachable — \(why)"
        }
    }
}
