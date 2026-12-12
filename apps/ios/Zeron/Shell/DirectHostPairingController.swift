import UIKit

/// Pair with a host by the string it prints (`crosspond-sync://host:port?…`):
/// paste it here and this phone proves the certificate pin and the token
/// before it keeps anything (ADR 0038). Reached from the welcome page, so a
/// host works on a first launch with no account — and from Settings, to pair
/// again after a host moved.
final class DirectHostPairingController: UIViewController, UITextViewDelegate {
    private let app: AppModel
    /// The string a scan already read, if this sheet came from the scanner:
    /// shown in the field, so the person can see what they scanned before
    /// it is kept. Still paired by the Pair button, with the probe, the
    /// host's approval and the pin check as a paste.
    private let prefill: String?
    private let textView = UITextView()
    private let placeholder = UILabel()
    private let status = UILabel()
    private var pairButton: UIButton!
    private var spinner: UIActivityIndicatorView!
    private var busy = false

    init(app: AppModel, prefill: String? = nil) {
        self.app = app
        self.prefill = prefill
        super.init(nibName: nil, bundle: nil)
        modalPresentationStyle = .pageSheet
        if let sheet = sheetPresentationController {
            sheet.detents = [.medium(), .large()]
            sheet.prefersGrabberVisible = true
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    static func present(from host: UIViewController, app: AppModel, prefill: String? = nil) {
        host.present(DirectHostPairingController(app: app, prefill: prefill), animated: true)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        let title = UILabel()
        title.text = "Connect to a Host"
        title.font = Fonts.ui(.sansSemibold, 24)
        title.textColor = Palette.text
        title.numberOfLines = 0
        let blurb = UILabel()
        blurb.text = "Paste the pairing string from your host (Settings → Devices on the Mac), or scan its QR code. It looks like crosspond-sync://host:port?token=…&pin=…"
        blurb.font = Fonts.ui(.sans, 15)
        blurb.textColor = Palette.secondary
        blurb.numberOfLines = 0

        let box = UIView()
        box.backgroundColor = Palette.controlFill
        box.layer.cornerRadius = 12
        box.layer.cornerCurve = .continuous
        textView.backgroundColor = .clear
        textView.font = Fonts.ui(.mono, 13)
        textView.textColor = Palette.text
        textView.tintColor = Palette.accent
        textView.autocapitalizationType = .none
        textView.autocorrectionType = .no
        textView.spellCheckingType = .no
        textView.keyboardType = .URL
        textView.textContainerInset = UIEdgeInsets(top: 10, left: 8, bottom: 10, right: 8)
        textView.delegate = self
        textView.accessibilityIdentifier = "pairing-string"
        textView.text = prefill ?? ""
        placeholder.text = "crosspond-sync://host:port?token=…&pin=…"
        placeholder.font = Fonts.ui(.mono, 13)
        placeholder.textColor = Palette.tertiary
        placeholder.numberOfLines = 0

        status.font = Fonts.ui(.sans, 14)
        status.textColor = Palette.danger
        status.numberOfLines = 0
        status.isHidden = true
        status.accessibilityIdentifier = "pairing-status"

        pairButton = CloudUI.primaryButton("Pair") { [weak self] in self?.pairTapped() }
        pairButton.accessibilityIdentifier = "pairing-pair"
        spinner = UIActivityIndicatorView(style: .medium)
        spinner.color = Palette.secondary
        spinner.hidesWhenStopped = true
        let actions = UIStackView(arrangedSubviews: [pairButton, spinner])
        actions.axis = .horizontal
        actions.spacing = 12
        actions.alignment = .center

        let column = UIStackView(arrangedSubviews: [title, blurb, box, status, actions])
        column.axis = .vertical
        column.spacing = 14
        column.setCustomSpacing(8, after: title)
        column.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(column)
        for v in [textView, placeholder] {
            v.translatesAutoresizingMaskIntoConstraints = false
            box.addSubview(v)
        }
        let guide = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            column.topAnchor.constraint(equalTo: guide.topAnchor, constant: 28),
            column.leadingAnchor.constraint(equalTo: guide.leadingAnchor, constant: 20),
            column.trailingAnchor.constraint(equalTo: guide.trailingAnchor, constant: -20),
            box.heightAnchor.constraint(equalToConstant: 108),
            textView.topAnchor.constraint(equalTo: box.topAnchor),
            textView.leadingAnchor.constraint(equalTo: box.leadingAnchor),
            textView.trailingAnchor.constraint(equalTo: box.trailingAnchor),
            textView.bottomAnchor.constraint(equalTo: box.bottomAnchor),
            placeholder.topAnchor.constraint(equalTo: textView.topAnchor, constant: 10),
            placeholder.leadingAnchor.constraint(equalTo: textView.leadingAnchor, constant: 12),
            placeholder.trailingAnchor.constraint(equalTo: textView.trailingAnchor, constant: -12),
        ])
        #if DEBUG
        // The rigs cannot tap: start the field filled from `-pairing-text`.
        let args = ProcessInfo.processInfo.arguments
        if let i = args.firstIndex(of: "-pairing-text"), i + 1 < args.count {
            textView.text = args[i + 1]
        }
        #endif
        refreshPlaceholder()
    }

    func textViewDidChange(_ textView: UITextView) {
        refreshPlaceholder()
        guard !status.isHidden else { return }
        status.isHidden = true
    }

    private func refreshPlaceholder() {
        placeholder.isHidden = !textView.text.isEmpty
    }

    private func pairTapped() {
        guard !busy else { return }
        let text = textView.text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return show("Paste the pairing string first.") }
        setBusy(true)
        Task { @MainActor in
            do {
                try await app.pair(with: text)
                UINotificationFeedbackGenerator().notificationOccurred(.success)
                dismiss(animated: true)
            } catch {
                setBusy(false)
                show((error as? CoreError)?.errorDescription ?? error.localizedDescription)
            }
        }
    }

    private func setBusy(_ on: Bool) {
        busy = on
        pairButton.isEnabled = !on
        textView.isEditable = !on
        if on { spinner.startAnimating() } else { spinner.stopAnimating() }
    }

    private func show(_ message: String) {
        status.text = message
        status.isHidden = false
        UINotificationFeedbackGenerator().notificationOccurred(.error)
    }
}
