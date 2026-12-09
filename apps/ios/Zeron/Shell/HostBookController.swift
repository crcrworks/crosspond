import UIKit

/// The hosts this phone works with (issue #436 §3, ADR 0081): every one it
/// paired with, the one in use at the top, and the ways to add another —
/// sweeping the tailnet for a host that answers as Crosspond, or pasting the
/// string a host prints.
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

    func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        switch rows[indexPath.section].rows[indexPath.row] {
        case let .host(host):
            guard !host.active else { return }
            switchHost(to: host.id)
        case .addFromTailnet:
            sweep()
        case .addByString:
            DirectHostPairingController.present(from: self, app: app)
        case let .discovered(host):
            pair(with: host)
        case .scanning, .sweepEmpty, .localNetwork:
            break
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
