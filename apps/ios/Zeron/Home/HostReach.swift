import Foundation

/// The hosts the home page's rows are drawn from, and which of them answer.
///
/// Presence is a heartbeat (`WorkspaceSnapshot::devices`, ADR 0035): a host
/// that stopped beating — its engine stopped, the laptop slept — keeps its
/// last rows in the registry, so a page drawn from those rows alone would
/// show them as if they were live. A bot that read `Working` simply reads
/// `Idle`, and the person cannot tell "nothing is running" from "the host is
/// gone". This says which hosts are silent, so the page can say it too.
///
/// Pure and synchronous: the same devices and placements give the same
/// reading, so a test can read the wording without a host.
struct HostReach: Equatable {
    /// A host a bot or a listed chat is placed on that is not answering.
    struct Host: Equatable, Hashable {
        let id: String
        let name: String
        /// Its last presence beat, when the registry carried one.
        let lastSeen: Date?
    }

    /// In registry order; empty when every host the rows live on answers.
    var offline: [Host] = []
    /// This phone has no network. The hosts' silence is then this phone's,
    /// so the page says that instead of blaming them.
    var phoneOffline = false

    /// Nothing to say: every host the rows live on answers (or nothing is
    /// placed anywhere) and this phone can reach them. A phone with no network
    /// is something to say on its own, even while the cached hosts still read
    /// online (a phone that cannot reach the edge cannot refresh them).
    var isEmpty: Bool { offline.isEmpty && !phoneOffline }

    /// The strip's first line: which host is gone, by name when there is one.
    /// Empty when there is nothing to say — the page draws no strip then.
    var title: String {
        if phoneOffline { return "You're offline" }
        if offline.isEmpty { return "" }
        if offline.count == 1 { return "\(offline[0].name) is offline" }
        return "\(offline.count) hosts are offline"
    }

    /// The strip's second line: what the rows below it are, and how old.
    func detail(now: Date = Date()) -> String {
        if phoneOffline {
            return "Showing what this phone last had — it catches up when you're back."
        }
        let what = offline.count == 1 ? "what it last reported" : "what they last reported"
        guard let newest = offline.compactMap(\.lastSeen).max() else {
            return "Showing \(what)."
        }
        return "Showing \(what) · last seen \(Self.ago(newest, now: now))."
    }

    /// Read the workspace's devices against where this account's bots and
    /// listed chats live. Cloud machines are online by definition (their own
    /// wake/start state is a session's business, not a presence beat), and
    /// this phone is never one of the hosts a row waits on.
    ///
    /// `forced` is the debug rig's `-host-offline`: a host that answers is
    /// still drawn as gone, so the page's offline state can be seen and shot
    /// on a simulator without stopping a real engine.
    static func read(
        devices: [DeviceView],
        placedOn: Set<String>,
        phoneOffline: Bool,
        forced: Bool = false
    ) -> HostReach {
        var offline: [Host] = []
        for device in devices where placedOn.contains(device.id) && !device.isSelf {
            guard forced || !device.online else { continue }
            offline.append(Host(
                id: device.id,
                name: device.name,
                // The rig draws an answering host as gone, so it has no beat
                // to quote; a real one stopped, and its last beat is the age
                // of the rows under the strip.
                lastSeen: forced ? nil : device.lastSeenMs.map { Date(timeIntervalSince1970: TimeInterval($0) / 1000) }
            ))
        }
        return HostReach(offline: offline, phoneOffline: phoneOffline)
    }

    private static func ago(_ date: Date, now: Date) -> String {
        let ms = Int64(date.timeIntervalSince1970 * 1000)
        return BotActivityTime.ago(ms, now: now)
    }
}

/// The debug rig's "every host is gone" switch: a simulator on the demo
/// dataset has no engine to stop, and the offline home/session states still
/// need to be looked at (and shot for the issue). Release builds never set it.
enum HostOfflineRig {
    static let forced: Bool = {
        #if DEBUG
        return ProcessInfo.processInfo.arguments.contains("-host-offline")
        #else
        return false
        #endif
    }()
}
