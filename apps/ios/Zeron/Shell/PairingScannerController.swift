import AVFoundation
import UIKit

/// Pair with a host by scanning the QR code Settings → Devices shows on it
/// (issue #531): the code carries exactly the pairing string, so a scan is the
/// paste path with the camera for a pasteboard. The sheet it opens is the same
/// `DirectHostPairingController`, probe, host approval and pin check included;
/// scanning never keeps anything on its own.
///
/// Camera access follows the platform's norms: ask while the person is looking
/// at the scanner, start only once it is granted, and when it is off say what
/// to change and offer Settings — with the manual string always one tap away.
final class PairingScannerController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    private let app: AppModel
    /// Who presented this scanner, to hand the pairing sheet back to once the
    /// camera is gone.
    private weak var origin: UIViewController?

    private let session = AVCaptureSession()
    private let sessionQueue = DispatchQueue(label: "com.crcrworks.crosspond.pairing-scanner")
    private var previewLayer: AVCaptureVideoPreviewLayer?
    private var configured = false
    private var running = false
    private var visible = false
    private var scanned = false

    private let cameraBox = UIView()
    private let hint = UILabel()
    private let status = UILabel()
    private let panel = UIStackView()

    init(app: AppModel) {
        self.app = app
        super.init(nibName: nil, bundle: nil)
        modalPresentationStyle = .fullScreen
    }

    required init?(coder: NSCoder) { fatalError() }

    static func present(from host: UIViewController, app: AppModel) {
        let scanner = PairingScannerController(app: app)
        scanner.origin = host
        host.present(scanner, animated: true)
    }

    /// The string a scanned code stands for, or nil when it is not one: the
    /// same parse the paste sheet runs, so a code and a paste cannot disagree.
    static func pairingCode(from raw: String) -> String? {
        let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard text.lowercased().hasPrefix("crosspond-sync://"),
              (try? parsePairing(pairing: text)) != nil
        else { return nil }
        return text
    }

    deinit {
        // The capture stack stops on its own queue, as it starts.
        let session = self.session
        let queue = self.sessionQueue
        queue.async {
            if session.isRunning {
                session.stopRunning()
            }
        }
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black

        cameraBox.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(cameraBox)

        let title = UILabel()
        title.text = "Scan Pairing Code"
        title.font = Fonts.ui(.sansSemibold, 24)
        title.textColor = .white
        title.textAlignment = .center
        title.accessibilityIdentifier = "scan-title"

        hint.text = "Point the camera at the QR code on your Mac, in Settings → Devices → Direct sync."
        hint.font = Fonts.ui(.sans, 15)
        hint.textColor = UIColor.white.withAlphaComponent(0.72)
        hint.textAlignment = .center
        hint.numberOfLines = 0

        status.font = Fonts.ui(.sansMedium, 15)
        status.textColor = UIColor(red: 1, green: 0.45, blue: 0.42, alpha: 1)
        status.textAlignment = .center
        status.numberOfLines = 0
        status.isHidden = true
        status.accessibilityIdentifier = "scan-status"

        let close = UIButton(type: .system)
        close.setImage(UIImage(systemName: "xmark", withConfiguration: UIImage.SymbolConfiguration(pointSize: 15, weight: .semibold)), for: .normal)
        close.tintColor = .white
        close.backgroundColor = UIColor.white.withAlphaComponent(0.16)
        close.layer.cornerRadius = 16
        close.accessibilityLabel = "Close"
        close.accessibilityIdentifier = "scan-close"
        close.translatesAutoresizingMaskIntoConstraints = false
        close.addAction(UIAction { [weak self] _ in self?.dismiss(animated: true) }, for: .touchUpInside)

        let manual = CloudUI.secondaryButton("Enter the Code Instead") { [weak self] in self?.enterManually() }
        manual.accessibilityIdentifier = "scan-manual"

        let column = UIStackView(arrangedSubviews: [title, hint])
        column.axis = .vertical
        column.spacing = 8
        column.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(column)
        view.addSubview(close)

        let bottom = UIStackView(arrangedSubviews: [status, manual])
        bottom.axis = .vertical
        bottom.spacing = 12
        bottom.alignment = .fill
        bottom.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(bottom)

        panel.axis = .vertical
        panel.spacing = 12
        panel.alignment = .center
        panel.translatesAutoresizingMaskIntoConstraints = false
        panel.isHidden = true
        view.addSubview(panel)

        let guide = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            close.topAnchor.constraint(equalTo: guide.topAnchor, constant: 8),
            close.trailingAnchor.constraint(equalTo: guide.trailingAnchor, constant: -16),
            close.widthAnchor.constraint(equalToConstant: 32),
            close.heightAnchor.constraint(equalToConstant: 32),

            column.topAnchor.constraint(equalTo: guide.topAnchor, constant: 52),
            column.leadingAnchor.constraint(equalTo: guide.leadingAnchor, constant: 28),
            column.trailingAnchor.constraint(equalTo: guide.trailingAnchor, constant: -28),

            cameraBox.centerXAnchor.constraint(equalTo: guide.centerXAnchor),
            cameraBox.centerYAnchor.constraint(equalTo: guide.centerYAnchor, constant: -16),
            cameraBox.widthAnchor.constraint(equalTo: cameraBox.heightAnchor),
            cameraBox.widthAnchor.constraint(lessThanOrEqualTo: guide.widthAnchor, multiplier: 0.72),
            cameraBox.widthAnchor.constraint(lessThanOrEqualToConstant: 300),

            panel.centerXAnchor.constraint(equalTo: guide.centerXAnchor),
            panel.centerYAnchor.constraint(equalTo: guide.centerYAnchor),
            panel.leadingAnchor.constraint(greaterThanOrEqualTo: guide.leadingAnchor, constant: 32),
            panel.trailingAnchor.constraint(lessThanOrEqualTo: guide.trailingAnchor, constant: -32),
            panel.widthAnchor.constraint(lessThanOrEqualToConstant: 340),

            bottom.leadingAnchor.constraint(equalTo: guide.leadingAnchor, constant: 24),
            bottom.trailingAnchor.constraint(equalTo: guide.trailingAnchor, constant: -24),
            bottom.bottomAnchor.constraint(equalTo: guide.bottomAnchor, constant: -16),
        ])

        addViewfinder()
        // A call or the app switcher puts the camera away with the app; it
        // comes back when the scanner does, not to a dead session.
        NotificationCenter.default.addObserver(
            self, selector: #selector(appResigned),
            name: UIApplication.willResignActiveNotification, object: nil
        )
        NotificationCenter.default.addObserver(
            self, selector: #selector(appBecameActive),
            name: UIApplication.didBecomeActiveNotification, object: nil
        )

        #if DEBUG
        // The rigs cannot scan: `-scan-code` behaves as a code just read.
        let args = ProcessInfo.processInfo.arguments
        if let i = args.firstIndex(of: "-scan-code"), i + 1 < args.count {
            DispatchQueue.main.async { [weak self] in self?.accept(args[i + 1]) }
            return
        }
        #endif
        prepareCamera()
    }

    @objc private func appResigned() {
        stop()
    }

    @objc private func appBecameActive() {
        start()
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        previewLayer?.frame = cameraBox.bounds
        // Portrait always; a rotation mid-scan turns the picture with the
        // phone rather than leaving it sideways.
        if let connection = previewLayer?.connection,
           connection.isVideoRotationAngleSupported(90) {
            connection.videoRotationAngle = 90
        }
        shapeViewfinder()
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        visible = true
        // Back from Settings with the camera now allowed: the panel gives way
        // to the scanner instead of asking for a relaunch.
        if !panel.isHidden, !configured,
           AVCaptureDevice.authorizationStatus(for: .video) == .authorized {
            panel.isHidden = true
            cameraBox.isHidden = false
            hint.isHidden = false
            configure()
        }
        start()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        visible = false
        stop()
    }

    // MARK: - Camera

    /// A dimmed block around the code's square and four corner marks, so the
    /// camera reads as a scanner and not as a viewfinder for a photo.
    private func addViewfinder() {
        let dim = UIView()
        dim.backgroundColor = UIColor.black.withAlphaComponent(0.42)
        dim.isUserInteractionEnabled = false
        dim.translatesAutoresizingMaskIntoConstraints = false
        dim.layer.mask = self.dim
        view.insertSubview(dim, aboveSubview: cameraBox)
        dimView = dim
        NSLayoutConstraint.activate([
            dim.topAnchor.constraint(equalTo: view.topAnchor),
            dim.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            dim.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            dim.trailingAnchor.constraint(equalTo: view.trailingAnchor),
        ])

        // The corner marks sit over the dimmed block, at the square's edge.
        let corners = CAShapeLayer()
        corners.strokeColor = UIColor.white.withAlphaComponent(0.9).cgColor
        corners.fillColor = UIColor.clear.cgColor
        corners.lineWidth = 3
        corners.lineCap = .round
        let frame = UIView()
        frame.isUserInteractionEnabled = false
        frame.translatesAutoresizingMaskIntoConstraints = false
        frame.layer.addSublayer(corners)
        view.insertSubview(frame, aboveSubview: dim)
        NSLayoutConstraint.activate([
            frame.topAnchor.constraint(equalTo: cameraBox.topAnchor),
            frame.bottomAnchor.constraint(equalTo: cameraBox.bottomAnchor),
            frame.leadingAnchor.constraint(equalTo: cameraBox.leadingAnchor),
            frame.trailingAnchor.constraint(equalTo: cameraBox.trailingAnchor),
        ])
        self.corners = corners
    }

    private var corners: CAShapeLayer?
    private weak var dimView: UIView?
    private let dim = CAShapeLayer()

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        shapeViewfinder()
    }

    private func shapeViewfinder() {
        let box = cameraBox.bounds
        guard box.width > 0 else { return }

        // Everything dimmed but the square the code should sit in.
        dim.frame = view.bounds
        let outer = UIBezierPath(rect: view.bounds)
        let hole = UIBezierPath(roundedRect: cameraBox.convert(cameraBox.bounds, to: view), cornerRadius: 22)
        outer.append(hole)
        dim.fillRule = .evenOdd
        dim.fillColor = UIColor.white.cgColor
        dim.path = outer.cgPath

        let side = min(box.width, box.height)
        let length = side * 0.14
        let path = UIBezierPath()
        for (x, y, dx, dy) in [
            (0, 0, 1, 1), (side, 0, -1, 1), (0, side, 1, -1), (side, side, -1, -1),
        ] as [(CGFloat, CGFloat, CGFloat, CGFloat)] {
            path.move(to: CGPoint(x: x + dx * length, y: y))
            path.addLine(to: CGPoint(x: x, y: y))
            path.addLine(to: CGPoint(x: x, y: y + dy * length))
        }
        corners?.path = path.cgPath
        corners?.frame = box
    }

    /// Ask while the scanner is up (a prompt on a screen that explains itself),
    /// then configure on a background queue, as the capture stack requires.
    private func prepareCamera() {
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized:
            configure()
        case .notDetermined:
            AVCaptureDevice.requestAccess(for: .video) { [weak self] granted in
                DispatchQueue.main.async {
                    guard let self else { return }
                    if granted {
                        self.configure()
                    } else {
                        self.showCameraOff()
                    }
                }
            }
        case .denied, .restricted:
            showCameraOff()
        @unknown default:
            showCameraOff()
        }
    }

    private func configure() {
        sessionQueue.async { [weak self] in
            guard let self, !self.configured else { return }
            guard let device = AVCaptureDevice.default(for: .video),
                  let input = try? AVCaptureDeviceInput(device: device),
                  self.session.canAddInput(input)
            else {
                DispatchQueue.main.async { self.showNoCamera() }
                return
            }
            self.session.beginConfiguration()
            self.session.addInput(input)
            let output = AVCaptureMetadataOutput()
            guard self.session.canAddOutput(output) else {
                self.session.commitConfiguration()
                DispatchQueue.main.async { self.showNoCamera() }
                return
            }
            self.session.addOutput(output)
            output.setMetadataObjectsDelegate(self, queue: .main)
            output.metadataObjectTypes = [.qr]
            self.session.commitConfiguration()
            self.configured = true

            DispatchQueue.main.async {
                let preview = AVCaptureVideoPreviewLayer(session: self.session)
                preview.videoGravity = .resizeAspectFill
                preview.frame = self.cameraBox.bounds
                preview.cornerRadius = 22
                preview.masksToBounds = true
                self.cameraBox.layer.insertSublayer(preview, at: 0)
                self.previewLayer = preview
                self.start()
            }
        }
    }

    private func start() {
        guard configured, visible, !running, !scanned else { return }
        running = true
        sessionQueue.async { [weak self] in
            guard let self, !self.session.isRunning else { return }
            self.session.startRunning()
        }
    }

    private func stop() {
        guard running else { return }
        running = false
        sessionQueue.async { [weak self] in
            guard let self, self.session.isRunning else { return }
            self.session.stopRunning()
        }
    }

    // MARK: - Reading codes

    func metadataOutput(_ output: AVCaptureMetadataOutput,
                        didOutput metadataObjects: [AVMetadataObject],
                        from connection: AVCaptureConnection) {
        guard !scanned,
              let object = metadataObjects.first as? AVMetadataMachineReadableCodeObject,
              object.type == .qr,
              let code = object.stringValue
        else { return }
        accept(code)
    }

    /// A code read: validated as a pairing string, then the camera goes away
    /// and the paste sheet comes up with it filled in — the same path a
    /// pasted string takes, never a pairing made behind the person's back.
    private func accept(_ raw: String) {
        guard !scanned else { return }
        guard let pairing = Self.pairingCode(from: raw) else {
            status.text = "That code isn't a Crosspond pairing code."
            status.isHidden = false
            UINotificationFeedbackGenerator().notificationOccurred(.error)
            return
        }
        scanned = true
        UINotificationFeedbackGenerator().notificationOccurred(.success)
        stop()
        let from = origin
        dismiss(animated: true) { [weak self] in
            guard let self, let from else { return }
            DirectHostPairingController.present(from: from, app: self.app, prefill: pairing)
        }
    }

    // MARK: - No camera

    private func showCameraOff() {
        let denied = AVCaptureDevice.authorizationStatus(for: .video) == .denied
        var actions: [UIView] = []
        if denied {
            actions.append(CloudUI.secondaryButton("Open Settings") {
                guard let url = URL(string: UIApplication.openSettingsURLString) else { return }
                UIApplication.shared.open(url)
            })
        }
        // (The sheet below is "Enter the Code Instead" already: no second one
        // here for a query to find twice.)
        showPanel(
            title: denied ? "Camera Access Is Off" : "Camera Access Needed",
            body: "Scanning a pairing code uses the camera. Allow camera access for Crosspond in Settings, or enter the pairing string instead.",
            actions: actions
        )
    }

    private func showNoCamera() {
        showPanel(
            title: "Can't Scan Here",
            body: "This device has no camera to scan with. Enter the pairing string from your Mac instead.",
            actions: []
        )
    }

    private func showPanel(title: String, body: String, actions: [UIView]) {
        guard panel.arrangedSubviews.isEmpty else { return }
        cameraBox.isHidden = true
        dimView?.isHidden = true
        corners?.isHidden = true
        hint.isHidden = true
        status.isHidden = true
        let icon = UIImageView(image: UIImage(systemName: "camera.badge.ellipsis", withConfiguration: UIImage.SymbolConfiguration(pointSize: 34, weight: .regular)))
        icon.tintColor = UIColor.white.withAlphaComponent(0.8)
        icon.contentMode = .scaleAspectFit
        let heading = UILabel()
        heading.text = title
        heading.font = Fonts.ui(.sansSemibold, 20)
        heading.textColor = .white
        heading.textAlignment = .center
        heading.numberOfLines = 0
        let text = UILabel()
        text.text = body
        text.font = Fonts.ui(.sans, 15)
        text.textColor = UIColor.white.withAlphaComponent(0.72)
        text.textAlignment = .center
        text.numberOfLines = 0
        panel.addArrangedSubview(icon)
        panel.addArrangedSubview(heading)
        panel.addArrangedSubview(text)
        for action in actions {
            panel.addArrangedSubview(action)
            action.widthAnchor.constraint(greaterThanOrEqualToConstant: 220).isActive = true
        }
        panel.isHidden = false
    }

    /// The string is always one tap away, camera or not.
    private func enterManually() {
        scanned = true
        stop()
        let from = origin
        dismiss(animated: true) { [weak self] in
            guard let self, let from else { return }
            DirectHostPairingController.present(from: from, app: self.app)
        }
    }
}
