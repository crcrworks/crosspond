import UIKit

/// "Connect with Tailscale": read the tailnet's device list through an
/// OAuth client the tailnet admin created with the documented
/// `devices:core:read` scope, ask each candidate whether it is a Crosspond
/// host, and pair the one a person picks by approval (issue #525).
///
/// Tailscale has no public app registration, so this is opt-in: the admin's
/// OAuth client credentials live in the Keychain on this phone, never in the
/// build. Every failure falls back to the manual address and pairing-string
/// paths.
final class TailscaleConnectController: UIViewController {
    private let app: AppModel
    private var configured: TailscaleClientCredentials?
    private var busy = false

    private let clientIdField = UITextField()
    private let clientSecretField = UITextField()
    private var setupGroup: UIStackView!
    private var scanButton: UIButton!
    private var forgetButton: UIButton!
    private let reachability = UILabel()
    private var getTailscale: UIButton!
    private let status = UILabel()
    private let results = CloudCard(rows: [])
    private let scroll = UIScrollView()
    private let column = UIStackView()

    init(app: AppModel) {
        self.app = app
        super.init(nibName: nil, bundle: nil)
        modalPresentationStyle = .pageSheet
        if let sheet = sheetPresentationController {
            sheet.detents = [.medium(), .large()]
            sheet.prefersGrabberVisible = true
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    static func present(from host: UIViewController, app: AppModel) {
        host.present(TailscaleConnectController(app: app), animated: true)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        configured = TailscaleCredentialStore.client()

        let title = UILabel()
        title.text = "Connect with Tailscale"
        title.font = Fonts.ui(.sansSemibold, 24)
        title.textColor = Palette.text
        title.numberOfLines = 0

        let blurb = UILabel()
        blurb.text = "Find a Crosspond host on your tailnet without copying its pairing string. Discovery only lists candidates; a person at the host still approves this phone once."
        blurb.font = Fonts.ui(.sans, 15)
        blurb.textColor = Palette.secondary
        blurb.numberOfLines = 0

        let setupTitle = UILabel()
        setupTitle.text = "Tailnet OAuth client"
        setupTitle.font = Fonts.ui(.sansMedium, 15)
        setupTitle.textColor = Palette.text

        let setupNote = UILabel()
        setupNote.text = "Tailscale has no public app registration, so a tailnet Owner or Admin creates this once in the admin console: Trust credentials → OAuth client, with Devices: Core → Read. It grants \(TailscaleOAuthConfig.scope), the documented read-only scope for listing devices. Paste its client ID and secret here — they stay in this phone's Keychain."
        setupNote.font = Fonts.ui(.sans, 13)
        setupNote.textColor = Palette.secondary
        setupNote.numberOfLines = 0

        clientIdField.attributedPlaceholder = NSAttributedString(
            string: "Client ID (app-…)",
            attributes: [.foregroundColor: Palette.tertiary]
        )
        clientSecretField.attributedPlaceholder = NSAttributedString(
            string: "Client secret (tskey-app-…)",
            attributes: [.foregroundColor: Palette.tertiary]
        )
        for field in [clientIdField, clientSecretField] {
            field.font = Fonts.ui(.mono, 13)
            field.textColor = Palette.text
            field.tintColor = Palette.accent
            field.backgroundColor = Palette.controlFill
            field.layer.cornerRadius = 10
            field.layer.cornerCurve = .continuous
            field.autocapitalizationType = .none
            field.autocorrectionType = .no
            field.spellCheckingType = .no
            field.clearButtonMode = .whileEditing
            field.leftView = UIView(frame: CGRect(x: 0, y: 0, width: 12, height: 1))
            field.leftViewMode = .always
            field.heightAnchor.constraint(equalToConstant: 44).isActive = true
        }
        clientIdField.accessibilityIdentifier = "tailscale-client-id"
        clientSecretField.accessibilityIdentifier = "tailscale-client-secret"
        clientSecretField.isSecureTextEntry = true
        clientSecretField.textContentType = .password

        let docs = CloudUI.plainButton("Open Tailscale OAuth docs") {
            guard let url = URL(string: "https://tailscale.com/docs/features/oauth-clients") else { return }
            UIApplication.shared.open(url)
        }
        docs.accessibilityIdentifier = "tailscale-docs"

        setupGroup = UIStackView(arrangedSubviews: [setupTitle, setupNote, clientIdField, clientSecretField, docs])
        setupGroup.axis = .vertical
        setupGroup.spacing = 10

        reachability.font = Fonts.ui(.sans, 13)
        reachability.numberOfLines = 0
        reachability.accessibilityIdentifier = "tailscale-reachability"

        getTailscale = CloudUI.plainButton("Get Tailscale") {
            guard let url = URL(string: "https://apps.apple.com/us/app/tailscale/id1470499037") else { return }
            UIApplication.shared.open(url)
        }
        getTailscale.accessibilityIdentifier = "tailscale-get-app"

        status.font = Fonts.ui(.sans, 14)
        status.textColor = Palette.secondary
        status.numberOfLines = 0
        status.isHidden = true
        status.accessibilityIdentifier = "tailscale-status"

        scanButton = CloudUI.primaryButton("Find My Hosts") { [weak self] in self?.scanTapped() }
        scanButton.accessibilityIdentifier = "tailscale-scan"

        forgetButton = CloudUI.plainButton("Forget Tailscale Access") { [weak self] in self?.forgetTapped() }
        forgetButton.accessibilityIdentifier = "tailscale-forget"

        results.isHidden = true

        let address = CloudUI.plainButton("Add by Address…") { [weak self] in self?.addByAddress() }
        address.accessibilityIdentifier = "tailscale-add-address"
        let string = CloudUI.plainButton("Pair with a String…") { [weak self] in self?.pairWithString() }
        string.accessibilityIdentifier = "tailscale-pair-string"
        let fallback = UIStackView(arrangedSubviews: [address, string])
        fallback.axis = .horizontal
        fallback.spacing = 8
        fallback.distribution = .fillEqually

        column.axis = .vertical
        column.spacing = 16
        column.setCustomSpacing(8, after: title)
        column.addArrangedSubview(title)
        column.addArrangedSubview(blurb)
        column.addArrangedSubview(setupGroup)
        column.addArrangedSubview(reachability)
        column.addArrangedSubview(getTailscale)
        column.addArrangedSubview(status)
        column.addArrangedSubview(scanButton)
        column.addArrangedSubview(results)
        column.addArrangedSubview(fallback)
        column.addArrangedSubview(forgetButton)

        scroll.alwaysBounceVertical = true
        scroll.showsVerticalScrollIndicator = false
        scroll.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)
        column.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(column)
        let guide = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: guide.topAnchor),
            scroll.leadingAnchor.constraint(equalTo: guide.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: guide.trailingAnchor),
            scroll.bottomAnchor.constraint(equalTo: guide.bottomAnchor),
            column.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 28),
            column.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -28),
            column.leadingAnchor.constraint(equalTo: scroll.frameLayoutGuide.leadingAnchor, constant: 20),
            column.trailingAnchor.constraint(equalTo: scroll.frameLayoutGuide.trailingAnchor, constant: -20),
        ])

        #if DEBUG
        // The rigs cannot tap: allow filling the OAuth client at launch.
        let args = ProcessInfo.processInfo.arguments
        if let i = args.firstIndex(of: "-tailscale-client-id"), i + 1 < args.count {
            clientIdField.text = args[i + 1]
        }
        if let i = args.firstIndex(of: "-tailscale-client-secret"), i + 1 < args.count {
            clientSecretField.text = args[i + 1]
        }
        #endif
        render()
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        refreshReachability()
    }

    private func render() {
        configured = TailscaleCredentialStore.client()
        setupGroup.isHidden = configured != nil
        forgetButton.isHidden = configured == nil
        scanButton.configuration?.title = configured == nil ? "Save and Find Hosts" : "Find My Hosts"
        if configured == nil {
            results.isHidden = true
        }
        refreshReachability()
    }

    /// The Tailscale app has no deep link on iOS, so the guidance is what a
    /// person can act on: open Tailscale, connect, come back. A Get Tailscale
    /// link covers the not-installed case.
    private func refreshReachability() {
        let connected = TailscaleReachability.isConnected()
        reachability.text = connected
            ? "Tailscale is connected on this phone."
            : "Tailscale doesn't look connected. Open the Tailscale app, connect to your tailnet, then come back."
        reachability.textColor = connected ? Palette.secondary : Palette.danger
        getTailscale.isHidden = connected
    }

    private func setBusy(_ on: Bool) {
        busy = on
        scanButton.isEnabled = !on
        forgetButton.isEnabled = !on
        clientIdField.isEnabled = !on
        clientSecretField.isEnabled = !on
    }

    private func say(_ message: String, error: Bool = false) {
        status.text = message
        status.textColor = error ? Palette.danger : Palette.secondary
        status.isHidden = false
    }

    private func scanTapped() {
        guard !busy else { return }
        if configured == nil {
            let client = TailscaleClientCredentials(
                clientId: clientIdField.text?.trimmingCharacters(in: .whitespacesAndNewlines) ?? "",
                clientSecret: clientSecretField.text?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            )
            guard client.isComplete else {
                say("Add the OAuth client's ID and secret first.", error: true)
                return
            }
            TailscaleCredentialStore.save(client: client)
            configured = client
            render()
        }
        startScan()
    }

    private func startScan() {
        refreshReachability()
        guard TailscaleReachability.isConnected() else {
            setBusy(false)
            say("Tailscale isn't connected on this phone. Open the Tailscale app, connect to your tailnet, then try again.", error: true)
            return
        }
        setBusy(true)
        results.isHidden = true
        say("Getting a read-only Tailscale token…")
        Task { @MainActor in
            do {
                let devices = try await devicesWithAToken()
                let candidates = TailscaleDevices.candidates(from: devices)
                guard !candidates.isEmpty else {
                    setBusy(false)
                    say("No online computer on your tailnet can host Crosspond. Add one by address, or paste its pairing string.", error: true)
                    return
                }
                say("Checking \(candidates.count == 1 ? "1 computer" : "\(candidates.count) computers") for Crosspond…")
                let found = await probe(candidates)
                setBusy(false)
                guard !found.isEmpty else {
                    say("Nothing answered as a Crosspond host on the default port. Add it by address (for a custom port), or pair with its string.", error: true)
                    return
                }
                if found.count == 1 {
                    say("Found \(found[0].name.nilIfEmpty ?? found[0].host). Asking it to pair this phone…")
                    await pair(found[0])
                } else {
                    say("Found \(found.count) Crosspond hosts. Choose the one to ask.")
                    show(found)
                }
            } catch {
                setBusy(false)
                if case TailscaleError.unauthorized = error {
                    TailscaleCredentialStore.clearToken()
                }
                say((error as? LocalizedError)?.errorDescription ?? error.localizedDescription, error: true)
            }
        }
    }

    /// A cached token is reused until it expires; an unauthorized answer drops
    /// it and runs consent once more, since the person just asked to scan.
    private func devicesWithAToken() async throws -> [TailscaleDevice] {
        do {
            let token = try await accessToken()
            return try await TailscaleAPI.listDevices(token: token.token)
        } catch TailscaleError.unauthorized {
            TailscaleCredentialStore.clearToken()
            let token = try await accessToken()
            return try await TailscaleAPI.listDevices(token: token.token)
        }
    }

    private func accessToken() async throws -> TailscaleAccessToken {
        if let cached = TailscaleCredentialStore.token() { return cached }
        guard let configured else {
            throw TailscaleError.configuration("Add the Tailscale OAuth client first.")
        }
        let token = try await TailscaleAPI.clientCredentialsToken(
            clientId: configured.clientId,
            clientSecret: configured.clientSecret
        )
        TailscaleCredentialStore.save(token: token)
        return token
    }

    private func probe(_ candidates: [TailscaleDeviceCandidate]) async -> [DiscoveredHost] {
        await withTaskGroup(of: DiscoveredHost?.self) { group in
            for candidate in candidates {
                group.addTask {
                    guard let found = try? await identifyDirectHost(
                        host: candidate.host,
                        port: TailscaleOAuthConfig.directPort
                    ), let pin = found.fingerprint,
                        pin.count == 64
                    else { return nil }
                    var host = found
                    if host.name.nilIfEmpty == nil { host.name = candidate.name }
                    if host.platform == nil { host.platform = candidate.platform }
                    return host
                }
            }
            var found = [DiscoveredHost]()
            var seen = Set<String>()
            for await host in group {
                guard let host else { continue }
                if seen.insert("\(host.host):\(host.port)".lowercased()).inserted {
                    found.append(host)
                }
            }
            return found.sorted {
                ($0.name.nilIfEmpty ?? $0.host).localizedCaseInsensitiveCompare($1.name.nilIfEmpty ?? $1.host) == .orderedAscending
            }
        }
    }

    private func show(_ hosts: [DiscoveredHost]) {
        let paired = Set(app.directHosts.map(\.id))
        let rows = hosts.map { host -> UIView in
            let symbol = host.platform?.lowercased() == "linux" ? "server.rack" : "desktopcomputer"
            let row = CloudRow(
                tile: CloudUI.tile(image: CloudUI.symbol(symbol, 17)),
                title: host.name.nilIfEmpty ?? host.host,
                detail: [host.host + ":\(host.port)", host.platform, "Not paired"]
                    .compactMap { $0 }
                    .joined(separator: " · ")
            )
            let id = "\(host.host):\(host.port)"
            if paired.contains(id) {
                row.setAccessory(CloudRow.check())
            } else {
                row.setAccessory(CloudRow.rowButton("Pair") { [weak self] in
                    Task { @MainActor in await self?.pair(host) }
                })
            }
            return row
        }
        results.setRows(rows)
        results.isHidden = false
    }

    private func pair(_ host: DiscoveredHost) async {
        guard !busy else { return }
        guard let pin = host.fingerprint, pin.count == 64 else {
            say("That host is older than pairing by approval. Pair with its string instead.", error: true)
            return
        }
        let name = host.name.nilIfEmpty ?? host.host
        setBusy(true)
        say("Ask \(name) to pair this phone. Approve it there in Settings → Devices.")
        do {
            try await app.pairWithDiscoveredHost(
                host: host.host,
                port: host.port,
                name: host.name.nilIfEmpty,
                platform: host.platform,
                fingerprint: pin
            )
            UINotificationFeedbackGenerator().notificationOccurred(.success)
            setBusy(false)
            dismiss(animated: true)
        } catch {
            setBusy(false)
            say((error as? LocalizedError)?.errorDescription ?? error.localizedDescription, error: true)
        }
    }

    private func forgetTapped() {
        TailscaleCredentialStore.clear()
        clientIdField.text = nil
        clientSecretField.text = nil
        results.isHidden = true
        configured = nil
        render()
        say("Tailscale access forgotten. The hosts this phone paired with are untouched.")
    }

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
            field.accessibilityIdentifier = "tailscale-address-field"
        }
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Ask to Pair", style: .default) { [weak self, weak alert] _ in
            guard let self else { return }
            let text = alert?.textFields?.first?.text ?? ""
            guard let (host, port) = HostBookController.parseAddress(text) else {
                self.say("That address doesn't read. Type it as host or host:port, e.g. 192.168.1.20:47821.", error: true)
                return
            }
            self.setBusy(true)
            self.say("Asking \(host):\(port) to pair this phone…")
            Task { @MainActor in
                do {
                    try await self.app.pairWithAddress(host: host, port: port)
                    UINotificationFeedbackGenerator().notificationOccurred(.success)
                    self.setBusy(false)
                    self.dismiss(animated: true)
                } catch {
                    self.setBusy(false)
                    self.say((error as? LocalizedError)?.errorDescription ?? error.localizedDescription, error: true)
                }
            }
        })
        present(alert, animated: true)
    }

    private func pairWithString() {
        DirectHostPairingController.present(from: self, app: app)
    }
}
