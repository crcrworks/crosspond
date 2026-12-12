import UIKit

/// The hosts this phone works with (issue #436 §3, ADR 0081): every one it
/// paired with, the one in use at the top, and the ways to add another —
/// sweeping the tailnet for a host that answers as Crosspond, pasting the
/// string a host prints, or scanning the QR code it shows (issue #531).
///
/// One authority at a time (ADR 0038) is what the *client* dials: switching
/// stops the live client and opens the other host, the same path a launch
/// takes. The list is the book's (`DirectHostStore`), not a second store.
final class HostBookController: UIViewController, UITableViewDelegate, UITableViewDataSource {
    private let app: AppModel
    private let table = UITableView(frame: .zero, style: .insetGrouped)
    private var rows: [Section] = []

    private struct Section {
        let title: String
        var rows: [Row]
    }

    private enum Row {
        case host(AppModel.DirectHostRow)
        case addFromTailnet
        case addByAddress
        case addByCode
        case addByString
        case scanning(String)
        case discovered(DiscoveredHost)
        case sweepEmpty(String)
        case localNetwork(String)
    }

    private var scan: [DiscoveredHost]?
    private var scanning = false
    private var scanNote: String?
    private var observer: AnyObject?

    init(app: AppModel) {
        self.app = app
        super.init(nibName: nil, bundle: nil)
        title = "Hosts"
    }

    required init?(coder: NSCoder) { fatalError() }

    static func present(from host: UIViewController, app: AppModel) {
        host.navigationController?.pushViewController(HostBookController(app: app), animated: true)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        table.delegate = self
        table.dataSource = self
        table.backgroundColor = .clear
        table.register(UITableViewCell.self, forCellReuseIdentifier: "row")
        table.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(table)
        NSLayoutConstraint.activate([
            table.topAnchor.constraint(equalTo: view.topAnchor),
            table.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            table.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            table.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
        observer = app.observe { [weak self] in self?.reload() }
        reload()
    }

    private func reload() {
        var hosts = Section(
            title: "Paired Hosts",
            rows: app.directHostRows.map { Row.host($0) }
        )
        if hosts.rows.isEmpty {
            hosts.rows = [.addByString]
        }
        var found = Section(title: "On Your Tailnet", rows: [])
        found.rows.append(.addFromTailnet)
        if scanning {
            found.rows.append(.scanning("Looking for hosts…"))
        } else if let scan {
            if scan.isEmpty {
                found.rows.append(.sweepEmpty(scanNote ?? "No unpaired host answered. Pair with a string instead."))
            } else {
                found.rows.append(contentsOf: scan.map { Row.discovered($0) })
            }
        }
        var more = Section(title: "Another Way In", rows: [])
        // A phone has no Tailscale CLI, so the sweep is empty on a device: an
        // address someone tells you is the way in that needs no string, and
        // the QR code is the string without the typing.
        more.rows.append(.addByAddress)
        more.rows.append(.addByCode)
        if !app.directHostRows.isEmpty { more.rows.append(.addByString) }
        more.rows.append(.localNetwork("Direct connections reach a machine on your network. Android asks for Local Network access; iOS asks the first time this phone dials one."))
        rows = [hosts, found, more]
        table.reloadData()
    }

    // MARK: table

    func numberOfSections(in tableView: UITableView) -> Int { rows.count }

    func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
        rows[section].rows.count
    }

    func tableView(_ tableView: UITableView, titleForHeaderInSection section: Int) -> String? {
        rows[section].title
    }

    func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let cell = tableView.dequeueReusableCell(withIdentifier: "row", for: indexPath)
        var content = UIListContentConfiguration.subtitleCell()
        content.textProperties.font = Fonts.ui(.sansMedium, 16)
        content.secondaryTextProperties.font = Fonts.ui(.sans, 13)
        content.secondaryTextProperties.color = Palette.secondary
        switch rows[indexPath.section].rows[indexPath.row] {
        case let .host(host):
            content.text = host.name
            content.secondaryText = [host.active ? "In use" : nil, host.address].compactMap { $0 }.joined(separator: " · ")
            content.image = UIImage(systemName: host.active ? "checkmark.circle.fill" : "desktopcomputer")
            content.imageProperties.tintColor = host.active ? Palette.accent : Palette.secondary
            cell.accessoryType = host.active ? .none : .disclosureIndicator
            cell.accessibilityIdentifier = "host-\(host.address)"
        case .addFromTailnet:
            content.text = scanning ? "Scanning…" : "Find a Host…"
            content.secondaryText = "Sweep your tailnet for Crosspond hosts"
            content.image = UIImage(systemName: "wifi")
            cell.accessoryType = .none
            cell.accessibilityIdentifier = "hosts-scan"
        case .addByAddress:
            content.text = "Add by Address…"
            content.secondaryText = "Type a computer's address and ask it to pair this phone"
            content.image = UIImage(systemName: "number")
            cell.accessoryType = .none
            cell.accessibilityIdentifier = "hosts-address"
        case .addByCode:
            content.text = "Scan Pairing Code…"
            content.secondaryText = "Point the camera at the QR code on your Mac"
            content.image = UIImage(systemName: "qrcode.viewfinder")
            cell.accessoryType = .none
            cell.accessibilityIdentifier = "hosts-scan-code"
        case .addByString:
            content.text = "Pair with a String…"
            content.secondaryText = "Paste the string from the host's Settings → Devices"
            content.image = UIImage(systemName: "link.badge.plus")
            cell.accessoryType = .none
            cell.accessibilityIdentifier = "hosts-paste"
        case let .scanning(why):
            content.text = why
            content.image = UIImage(systemName: "arrow.triangle.2.circlepath")
            cell.accessoryType = .none
        case let .discovered(host):
            content.text = host.name
            let port = host.port == 0 ? "" : ":\(host.port)"
            content.secondaryText = [host.host + port, host.platform, "Not paired"].compactMap { $0 }.joined(separator: " · ")
            content.image = UIImage(systemName: host.platform == "linux" ? "server.rack" : "desktopcomputer")
            cell.accessoryType = .disclosureIndicator
            cell.accessibilityIdentifier = "found-\(host.host):\(host.port)"
        case let .sweepEmpty(note):
            content.text = "No New Hosts"
            content.secondaryText = note
            content.image = UIImage(systemName: "wifi.slash")
            cell.accessoryType = .none
        case let .localNetwork(note):
            content.text = "Local Network"
            content.secondaryText = note
            content.image = UIImage(systemName: "antenna.radiowaves.left.and.right")
            cell.accessoryType = .none
        }
        cell.contentConfiguration = content
        var background = UIBackgroundConfiguration.listGroupedCell()
        background.backgroundColor = Palette.elevated
        cell.backgroundConfiguration = background
        return cell
    }

    func tableView(_ tableView: UITableView, canEditRowAt indexPath: IndexPath) -> Bool {
        if case .host = rows[indexPath.section].rows[indexPath.row] { return true }
        return false
    }

    func tableView(
        _ tableView: UITableView,
        trailingSwipeActionsConfigurationForRowAt indexPath: IndexPath
    ) -> UISwipeActionsConfiguration? {
        guard case let .host(host) = rows[indexPath.section].rows[indexPath.row] else { return nil }
        let delete = UIContextualAction(style: .destructive, title: "Remove") { [weak self] _, _, done in
            guard let self else { return done(false) }
            self.confirmRemove(host)
            done(true)
        }
        delete.image = UIImage(systemName: "trash")
        let configuration = UISwipeActionsConfiguration(actions: [delete])
        configuration.performsFirstActionWithFullSwipe = false
        return configuration
    }

    /// Removing any host — the one in use or not — from the list it is in.
    private func confirmRemove(_ host: AppModel.DirectHostRow) {
        let rest = app.directHostRows.filter { $0.id != host.id }
        let message: String
        if rest.isEmpty {
            message = "This phone forgets the pairing and its local copy. The host keeps its own sessions."
        } else if host.active {
            message = "This phone forgets the pairing and its local copy. \(rest[0].name) takes over."
        } else {
            message = "This phone forgets the pairing and its local copy. \(host.name) is not the one in use, so nothing else changes."
        }
        let alert = UIAlertController(title: "Remove \(host.name)?", message: message, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Remove", style: .destructive) { [weak self] _ in
            Task { @MainActor in
                await self?.app.removeHost(host.id)
                self?.reload()
            }
        })
        present(alert, animated: true)
    }

    func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        switch rows[indexPath.section].rows[indexPath.row] {
        case let .host(host):
            guard !host.active else { return }
            switchHost(to: host.id)
        case .addFromTailnet:
            sweep()
        case .addByAddress:
            addByAddress()
        case .addByCode:
            PairingScannerController.present(from: self, app: app)
        case .addByString:
            DirectHostPairingController.present(from: self, app: app)
        case let .discovered(host):
            pair(with: host)
        case .scanning, .sweepEmpty, .localNetwork:
            break
        }
    }

    /// Type a host's address and ask it to pair this phone (issue #436 §3):
    /// the way in on a phone, which has no tailnet sweep to find one with.
    private func addByAddress() {
        let alert = UIAlertController(
            title: "Add by Address",
            message: "The computer's address on your network — a LAN address, or a tailnet one. It must serve direct sync.",
            preferredStyle: .alert
        )
        alert.addTextField { field in
            field.placeholder = "192.168.1.20:47821"
            field.keyboardType = .URL
            field.autocapitalizationType = .none
            field.autocorrectionType = .no
            field.accessibilityIdentifier = "hosts-address-field"
        }
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Ask to Pair", style: .default) { [weak self, weak alert] _ in
            guard let self else { return }
            let text = alert?.textFields?.first?.text ?? ""
            guard let (host, port) = Self.parseAddress(text) else {
                self.present(self.alert("That address doesn't read", "Type it as host or host:port, e.g. 192.168.1.20:47821."), animated: true)
                return
            }
            self.pairWithAddress(host: host, port: port)
        })
        present(alert, animated: true)
    }

    /// "host[:port]" as a host and its port (47821 unless one is named).
    ///
    /// Strict, because a mistyped address fails with "nothing answered" and
    /// looks like a network problem: a bracket-less IPv6 (`::1`) is refused
    /// rather than read as host `""` + port `1`, and a port that is not a
    /// number is refused rather than quietly taken as the default. IPv6 is
    /// written the way a URL writes it — `[::1]:47821`.
    static func parseAddress(_ text: String) -> (String, UInt16)? {
        var trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        for prefix in ["https://", "http://"] where trimmed.hasPrefix(prefix) {
            trimmed.removeFirst(prefix.count)
        }
        while trimmed.hasSuffix("/") { trimmed.removeLast() }
        guard !trimmed.isEmpty else { return nil }

        var host: String
        var portText: String?
        if trimmed.hasPrefix("[") {
            // `[v6]` or `[v6]:port` — the only way a bare `:` can be the host's.
            guard let close = trimmed.firstIndex(of: "]") else { return nil }
            host = String(trimmed[trimmed.index(after: trimmed.startIndex)..<close])
            let rest = trimmed[trimmed.index(after: close)...]
            if rest.isEmpty {
                portText = nil
            } else if rest.hasPrefix(":") {
                portText = String(rest.dropFirst())
            } else {
                return nil
            }
        } else {
            let parts = trimmed.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false).map(String.init)
            host = parts[0]
            portText = parts.count > 1 ? parts[1] : nil
            // A host with a `:` and no brackets is an IPv6 typed the wrong way.
            guard !host.contains(":") else { return nil }
        }
        guard !host.isEmpty, !host.contains(" ") else { return nil }
        guard let portText else { return (host, 47821) }
        // Named, so it must be a port: `host:` and `host:notaport` are typos.
        guard let port = UInt16(portText), port > 0 else { return nil }
        return (host, port)
    }

    private func pairWithAddress(host: String, port: UInt16) {
        let spinner = UIActivityIndicatorView(style: .medium)
        spinner.startAnimating()
        navigationItem.rightBarButtonItem = UIBarButtonItem(customView: spinner)
        Task { @MainActor in
            do {
                try await app.pairWithAddress(host: host, port: port)
                UINotificationFeedbackGenerator().notificationOccurred(.success)
                navigationItem.rightBarButtonItem = nil
                reload()
            } catch {
                navigationItem.rightBarButtonItem = nil
                present(alert("Couldn't pair", (error as? CoreError)?.errorDescription ?? error.localizedDescription), animated: true)
            }
        }
    }

    /// Ask this host to pair us (issue #436 §3). A host that published no pin
    /// cannot be asked this way: the paste sheet is the way in there.
    private func pair(with host: DiscoveredHost) {
        guard let fingerprint = host.fingerprint, fingerprint.count == 64 else {
            present(alert("Pair with its string", "This host is older than pairing by approval. Paste the string from its Settings → Devices."), animated: true)
            return
        }
        let spinner = UIActivityIndicatorView(style: .medium)
        spinner.startAnimating()
        navigationItem.rightBarButtonItem = UIBarButtonItem(customView: spinner)
        Task { @MainActor in
            do {
                try await app.pairWithDiscoveredHost(
                    host: host.host,
                    port: host.port,
                    name: host.name,
                    platform: host.platform,
                    fingerprint: fingerprint
                )
                UINotificationFeedbackGenerator().notificationOccurred(.success)
                navigationItem.rightBarButtonItem = nil
                reload()
            } catch {
                navigationItem.rightBarButtonItem = nil
                present(alert("Couldn't pair", (error as? CoreError)?.errorDescription ?? error.localizedDescription), animated: true)
            }
        }
    }

    private func switchHost(to id: String) {
        Task { @MainActor in
            do {
                try await app.switchHost(to: id)
                UINotificationFeedbackGenerator().notificationOccurred(.success)
                reload()
            } catch {
                present(alert("Couldn't open that host", (error as? CoreError)?.errorDescription ?? error.localizedDescription), animated: true)
            }
        }
    }

    private func sweep() {
        guard !scanning else { return }
        scanning = true
        scanNote = nil
        reload()
        Task { @MainActor in
            let found = await app.discoverHosts()
            scanning = false
            scan = found
            if found.isEmpty {
                scanNote = "Nothing new answered. Phones have no Tailscale CLI, so a sweep here is empty — pair with the host's string instead."
            }
            reload()
        }
    }

    private func alert(_ title: String, _ message: String) -> UIAlertController {
        let alert = UIAlertController(title: title, message: message, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "OK", style: .default))
        return alert
    }
}
