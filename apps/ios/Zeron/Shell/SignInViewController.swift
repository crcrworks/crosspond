import UIKit

enum Endpoints {
    static let edgeURL = URL(string: "https://edge.zeron.sh")!

    #if DEBUG
    /// A launch argument that sticks: `-edge <url>` points the app at another
    /// stack (staging) and is remembered, so reopening it from the home
    /// screen stays there. `-edge prod` goes back.
    static func debugOverride(_ flag: String, key: String) -> String? {
        let args = ProcessInfo.processInfo.arguments
        if let i = args.firstIndex(of: flag), i + 1 < args.count {
            let value = args[i + 1]
            if value == "prod" {
                UserDefaults.standard.removeObject(forKey: key)
                return nil
            }
            UserDefaults.standard.set(value, forKey: key)
            return value
        }
        return UserDefaults.standard.string(forKey: key)
    }
    #endif

}

/// Signed out: the welcome page, as on the desktop — the mark, a line, and
/// "Get started" into the first steps (a look, then logging in).
final class SignInViewController: UIViewController {
    private let app: AppModel

    init(app: AppModel) {
        self.app = app
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        let wallpaper = WallpaperView()
        wallpaper.frame = view.bounds
        wallpaper.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(wallpaper)
        let mark = UIImageView(image: CloudUI.zeronMark)
        mark.tintColor = Palette.text
        mark.contentMode = .scaleAspectFit
        mark.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            mark.widthAnchor.constraint(equalToConstant: 53),
            mark.heightAnchor.constraint(equalToConstant: 53),
        ])
        let title = UILabel()
        title.text = "Welcome to Zeron"
        title.font = Fonts.ui(.sansSemibold, 30)
        title.textColor = Palette.text
        title.textAlignment = .center
        title.numberOfLines = 0
        let tagline = UILabel()
        tagline.text = "Your coding agents, from anywhere."
        tagline.font = Fonts.ui(.sans, 17)
        tagline.textColor = Palette.secondary
        tagline.textAlignment = .center
        tagline.numberOfLines = 0
        let start = CloudUI.primaryButton("Connect to a Host") { [weak self] in
            guard let self else { return }
            DirectHostPairingController.present(from: self, app: app)
        }
        start.accessibilityIdentifier = "sign-in"
        // A host this person runs themselves (ADR 0038): no account, no edge —
        // paste or approve what the host prints and the phone dials it
        // directly. It is the manual way in now (ADR 0083).
        // Tailscale discovery needs an OAuth client a tailnet admin creates, so
        // it is an opt-in beside the paste/approval path — never instead of it
        // (issue #525).
        let tailscale = CloudUI.plainButton("Connect with Tailscale") { [weak self] in
            guard let self else { return }
            TailscaleConnectController.present(from: self, app: app)
        }
        tailscale.accessibilityIdentifier = "tailscale-connect"
        let demo = CloudUI.plainButton("Explore the demo") { [weak self] in self?.startDemo() }
        demo.accessibilityIdentifier = "pair-host"
        let bottom = UIStackView(arrangedSubviews: [demo, tailscale, start])
        bottom.axis = .vertical
        bottom.spacing = 8
        bottom.alignment = .fill

        let top = UIStackView(arrangedSubviews: [mark, title, tagline])
        top.axis = .vertical
        top.alignment = .center
        top.spacing = 12
        top.setCustomSpacing(26, after: mark)
        for v in [top, bottom] {
            v.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(v)
        }
        let guide = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            top.centerXAnchor.constraint(equalTo: guide.centerXAnchor),
            top.centerYAnchor.constraint(equalTo: guide.centerYAnchor, constant: -40),
            top.leadingAnchor.constraint(greaterThanOrEqualTo: guide.leadingAnchor, constant: 32),
            start.leadingAnchor.constraint(equalTo: guide.leadingAnchor, constant: 24),
            start.trailingAnchor.constraint(equalTo: guide.trailingAnchor, constant: -24),
            bottom.leadingAnchor.constraint(equalTo: guide.leadingAnchor, constant: 24),
            bottom.trailingAnchor.constraint(equalTo: guide.trailingAnchor, constant: -24),
            bottom.bottomAnchor.constraint(equalTo: guide.bottomAnchor, constant: -16),
        ])
    }

    private func startDemo() {
        app.startDemo()
    }
}
