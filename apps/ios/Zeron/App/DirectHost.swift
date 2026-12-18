import Foundation

/// A host this phone paired with by its pairing string (ADR 0038, ADR 0081),
/// kept in the Keychain: where the host listens, the bearer it minted, and the
/// certificate pin its TLS is checked against. Nothing here is an account —
/// there is no sign-in, no organization, and no edge in the middle.
struct DirectHost: Codable, Equatable {
    var host: String
    var port: UInt16
    /// `https://host:port` — the host's base URL, and the client's `edge_url`.
    var url: String
    var token: String
    /// Lowercase hex SHA-256 of the host's certificate.
    var fingerprint: String
    /// The host's machine name (issue #436 §4): the `name=` a pairing string
    /// carries, the same name its own screen and its device row use. `nil` for
    /// a host that printed none, or one paired before names were carried —
    /// `name` falls back to the address then.
    var name: String? = nil
    /// The OS the host runs (`macOS`, `linux`, …), when this phone learnt it
    /// from a discovery row.
    var platform: String? = nil

    init(_ paired: PairedHost) {
        host = paired.host
        port = paired.port
        url = paired.url
        token = paired.token
        fingerprint = paired.fingerprint
        name = paired.name?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
        platform = nil
    }

    /// What this host's row is keyed by: its address (`host:port`), the same
    /// key the engine's host book uses (ADR 0081). Adding the same address
    /// again replaces its row rather than growing the list.
    var id: String { "\(host):\(port)" }

    /// "mac-studio" — the first label of the name the host was given. An
    /// address is all of it: `127.0.0.1` has no name to shorten to.
    var shortHost: String {
        let labels = host.split(separator: ".").map(String.init)
        let isAddress = labels.count == 4 && labels.allSatisfy { label in
            !label.isEmpty && label.allSatisfy { $0.isNumber }
        }
        guard !isAddress, !host.contains(":"), let first = labels.first, !first.isEmpty else { return host }
        return first
    }

    /// The machine name a person reads (issue #436 §4): the host's own name
    /// when it printed one, else the first label of its address. Never
    /// `"Local"` — that is a connection scope, not a computer.
    var displayName: String { name ?? shortHost }

    /// "mac-studio.tail1a2b.ts.net:47821" — the whole address, shown small.
    var address: String { "\(host):\(port)" }

    /// The pairing string this record keeps, for the engine's book and for
    /// `-pairing` rigs. A credential: never logged, never listed to a peer.
    var pairingString: String {
        var text = "crosspond-sync://\(host):\(port)?token=\(token)&pin=\(fingerprint)"
        if let name, let encoded = name.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed), !encoded.isEmpty {
            text += "&name=\(encoded)"
        }
        return text
    }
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

/// The hosts this phone keeps (ADR 0038: one authority, ADR 0081: several
/// registrations, one active). The Keychain item holds the whole book — the
/// hosts and which one is in use — so adding, switching and removing are one
/// write, and an unpair of the active host is one delete.
///
/// The item that predates this holds **one** host in `"direct-host"` (five
/// fields, JSON). It is migrated on first read: that host becomes the list's
/// first entry and the active one, so an existing pairing is never lost. The
/// old item is then deleted, so a downgrade cannot see two books.
struct DirectHostBook: Codable, Equatable {
    var hosts: [DirectHost] = []
    /// The id (`host:port`) of the host this phone works with now: the one
    /// authority ADR 0038 assumes. `nil` with an empty list.
    var active: String? = nil

    init(hosts: [DirectHost] = [], active: String? = nil) {
        self.hosts = hosts
        self.active = active
    }

    var activeHost: DirectHost? {
        guard let id = active ?? hosts.first?.id else { return nil }
        return hosts.first { $0.id == id }
    }

    /// Add (or replace) a host and, with an empty book, make it the one in
    /// use — a phone with one host has nothing to choose.
    mutating func upsert(_ host: DirectHost) {
        if let i = hosts.firstIndex(where: { $0.id == host.id }) {
            // A re-pair mints a new bearer and may learn a name it lacked.
            var merged = host
            if merged.name == nil { merged.name = hosts[i].name }
            if merged.platform == nil { merged.platform = hosts[i].platform }
            hosts[i] = merged
        } else {
            hosts.append(host)
            if active == nil { active = host.id }
        }
        if active == nil { active = host.id }
    }

    /// Work with `id` from now on.
    mutating func activate(_ id: String) -> Bool {
        guard hosts.contains(where: { $0.id == id }) else { return false }
        active = id
        return true
    }

    /// Forget one host. Removing the active one hands over to the first that
    /// is left (or nothing at all).
    mutating func remove(_ id: String) -> Bool {
        let before = hosts.count
        hosts.removeAll { $0.id == id }
        guard hosts.count != before else { return false }
        if active == id { active = hosts.first?.id }
        return true
    }

    /// The book with one host's machine name and OS filled in, as a discovery
    /// row or a `/healthz` answer said them (issue #436 §4).
    mutating func describe(_ id: String, name: String?, platform: String?) {
        guard let i = hosts.firstIndex(where: { $0.id == id }) else { return }
        if let name = name?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty { hosts[i].name = name }
        if let platform = platform?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty { hosts[i].platform = platform }
    }
}

enum DirectHostStore {
    private static let service = "com.crcrworks.crosspond"
    /// The book (this slice).
    private static let account = "direct-hosts"
    /// The one host before it (ADR 0039): migrated on read, deleted after.
    private static let legacyAccount = "direct-host"

    /// The hosts this phone keeps, migrating the single-host item the first
    /// time it is read.
    static func load() -> DirectHostBook {
        if let data = Keychain.load(service: service, account: account),
           let book = try? JSONDecoder().decode(DirectHostBook.self, from: data) {
            return book
        }
        guard let data = Keychain.load(service: service, account: legacyAccount),
              let host = try? JSONDecoder().decode(DirectHost.self, from: data)
        else { return DirectHostBook() }
        // One host, as before: the list's first entry, and the active one.
        var book = DirectHostBook()
        book.upsert(host)
        book.active = host.id
        save(book)
        // The old item goes only once the book is written: a failed write
        // leaves the pairing where it was.
        if Keychain.load(service: service, account: account) != nil {
            Keychain.delete(service: service, account: legacyAccount)
        }
        return book
    }

    /// The host in use, for the launch path and the Devices row.
    static func active() -> DirectHost? { load().activeHost }

    static func save(_ book: DirectHostBook) {
        if let data = try? JSONEncoder().encode(book) {
            Keychain.save(data, service: service, account: account)
        }
    }

    /// Keep one host (adding it or replacing its row) and switch to it.
    @discardableResult
    static func add(_ host: DirectHost, activate: Bool = true) -> DirectHostBook {
        var book = load()
        book.upsert(host)
        if activate { _ = book.activate(host.id) }
        save(book)
        return book
    }

    @discardableResult
    static func activate(_ id: String) -> DirectHostBook {
        var book = load()
        _ = book.activate(id)
        save(book)
        return book
    }

    @discardableResult
    static func remove(_ id: String) -> DirectHostBook {
        var book = load()
        _ = book.remove(id)
        save(book)
        return book
    }

    /// Forget every host: an unpair of the last one, and what `-unpair` does.
    static func clear() {
        Keychain.delete(service: service, account: account)
        Keychain.delete(service: service, account: legacyAccount)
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

extension String {
    /// The trimmed string, or `nil` when nothing is left: a pairing string's
    /// `name=` and a `/healthz` answer are both "absent" when empty.
    var nilIfEmpty: String? {
        let trimmed = trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }
}
