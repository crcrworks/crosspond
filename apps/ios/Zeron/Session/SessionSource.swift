import UIKit

/// Composer-facing state of a session (the transcript itself flows Rust→Rust
/// into the layout engine and never crosses FFI as rows).
struct SessionChrome: Equatable {
    enum Banner: Equatable {
        case none
        case working(since: Date?, word: String)
        case sending
        case offline
        /// The chat's host stopped answering (its presence went stale):
        /// nothing on it can act now, and sends wait in the doc.
        case hostOffline
        case reconnecting(in: Int)
        case notDelivered
        case failed(String)
        case editing
    }

    struct Question: Equatable {
        let id: String
        let header: String
        let text: String
        let options: [String]
        let multiSelect: Bool
        var prefill: String? = nil
        var multiline: Bool = false
    }

    /// Attachment upload progress (0…1) while images are escorted to the
    /// host — drawn as a ring on the pending thumbnails, not a banner.
    var uploadProgress: Double?

    struct QueuedItem: Equatable {
        let id: String
        let text: String
        let thumbnail: UIImage?
        let gate: String?
    }

    var title = ""
    var subtitle = ""
    /// The host this chat runs on is not answering: said in the header and on
    /// the pill, and the model chip is withheld (a menu the host would have
    /// to answer) — ADR 0035.
    var hostOffline = false
    var running = false
    var canSteer = false
    /// What a send while a turn runs does here, resolved by the core from the
    /// chat's bot row, the host's setting, then the built-in default (Steer):
    /// see ADR 0075 and issue #494.
    var preferredDelivery: DeliveryMode = .steer
    var placeholder = "Message"
    var chips: [ComposerChip] = []
    var banner: Banner = .none
    var questions: (requestId: String, items: [Question])?
    var queue: [QueuedItem] = []
    var error: String?
    /// What to say in place of an empty transcript, if anything.
    var emptyNotice: EmptyNotice?

    /// A chat this device has nothing of. Anything it has stored always shows.
    enum EmptyNotice: Equatable {
        case syncing
        case reconnecting
        case offline
        case hostAway
        /// The chat has messages, on its host, and the host hasn't published it
        /// to this device yet (it does so when it opens the chat).
        case unpublished

        var text: String {
            switch self {
            case .syncing: "Syncing…"
            case .reconnecting: "Reconnecting…"
            case .offline: "Offline — this chat loads when you're back online"
            case .hostAway: "This chat lives on another device — it loads when that device is back online"
            case .unpublished: "Waiting for the host to share this chat"
            }
        }

        /// Waiting on something this app is doing. Otherwise a spinner would promise
        /// progress that isn't happening, and it gets the dot the composer uses.
        var isWorking: Bool { self == .syncing || self == .reconnecting }
    }

    /// The header's second line: where the chat runs, and whether that host
    /// is answering. A host that cannot be reached is said here, so the
    /// harness/model chips below it are not read as live (ADR 0035).
    static func hostSubtitle(project: String, host: String?, offline: Bool) -> String {
        let where_ = host.map { "\(project) @ \($0)" } ?? project
        return offline ? "\(where_) · offline" : where_
    }

    static func == (a: SessionChrome, b: SessionChrome) -> Bool {
        a.title == b.title && a.subtitle == b.subtitle && a.hostOffline == b.hostOffline && a.running == b.running && a.canSteer == b.canSteer
            && a.preferredDelivery == b.preferredDelivery
            && a.placeholder == b.placeholder && a.chips == b.chips && a.banner == b.banner
            && a.questions?.requestId == b.questions?.requestId && a.questions?.items == b.questions?.items
            && a.queue == b.queue && a.error == b.error && a.emptyNotice == b.emptyNotice
    }
}

/// The composer's send-mode read and write for one session: which host's
/// choice `preferred` came from, whether a read is in flight, and which
/// generation a late answer belongs to. A host change forgets the previous
/// host's mode and invalidates every in-flight answer, so the old host's task
/// cannot leave the new host's read latched or hidden (issue #614).
struct SendModeReadState {
    private(set) var preferred: DeliveryMode = .steer
    private(set) var host = ""
    private var requestedHost = ""
    private var loading = false
    private var generation = 0

    /// The chat moved to `next`: fall back to the built-in default at once and
    /// discard any read or write still in flight for the previous host.
    mutating func hostChanged(_ next: String) {
        guard next != host else { return }
        host = next
        requestedHost = ""
        loading = false
        generation += 1
        preferred = .steer
    }

    /// A read to start for the current host, or nil when this host has already
    /// been asked or its answer is still in flight. The token guards the answer
    /// against a later host change or choice.
    mutating func beginRead() -> Int? {
        guard !host.isEmpty, requestedHost != host, !loading else { return nil }
        requestedHost = host
        loading = true
        return generation
    }

    /// Apply a read's answer only when it still belongs to the current host.
    /// Returns true when the preferred mode changed.
    mutating func finishRead(_ mode: DeliveryMode, token: Int, host readHost: String) -> Bool {
        guard readHost == host, token == generation, loading else { return false }
        loading = false
        let next: DeliveryMode = mode == .queue ? .queue : .steer
        guard next != preferred else { return false }
        preferred = next
        return true
    }

    /// The person chose a mode: change at once and invalidate an older read.
    /// The returned token guards the persistence write's answer.
    mutating func choose(_ mode: DeliveryMode) -> Int {
        generation += 1
        loading = false
        requestedHost = host
        preferred = mode == .queue ? .queue : .steer
        return generation
    }

    /// Apply the host's resolved mode after a persisted choice when no later
    /// host change or choice superseded it. Returns true when it changed.
    mutating func finishPersist(_ mode: DeliveryMode, token: Int, host writeHost: String) -> Bool {
        guard writeHost == host, token == generation else { return false }
        let next: DeliveryMode = mode == .queue ? .queue : .steer
        guard next != preferred else { return false }
        preferred = next
        return true
    }
}

/// A session's data + commands, independent of where it comes from.
protocol SessionSource: AnyObject {
    var chrome: SessionChrome { get }
    /// Nothing was ever sent or queued here.
    var isUnused: Bool { get }
    var onChange: (() -> Void)? { get set }
    /// Bind the Rust layout engine to this session's transcript.
    func attach(_ engine: TranscriptView)
    func detach()
    /// The session's screen is showing again (another copy may have detached).
    func reattach()
    /// False when the message wasn't taken (it stays in the composer).
    @discardableResult
    func send(text: String, images: [StagedImage], mode: DeliveryMode, replyTo: ReplyTarget?) -> Bool
    /// Persist the person's chosen send mode on the chat's host (`SetSendMode`)
    /// and apply the resolved mode it answers; Stop-and-send is one-shot and
    /// never comes here.
    func setPreferredDelivery(_ mode: DeliveryMode)
    /// The target for replying to a transcript entry (its Reply menu item).
    func replyTarget(_ entryId: String) -> ReplyTarget?
    /// Hand a sent message's `@handles` to the bots it names (`MentionBots`);
    /// no-op when it names none.
    func deliverMentions(_ text: String)
    func stop()
    func answer(requestId: String, answers: [(questionId: String, labels: [String])])
    func queueAction(_ id: String, _ action: QueueAction)
    func retryDelivery()
    /// Lease a queued message for editing; returns its text when acquired.
    func beginEdit(_ id: String) async -> String?
    /// Commit (text) or cancel (nil) the active edit.
    func finishEdit(text: String?) async
    /// Menu for a composer chip (model, effort, branch…), or nil.
    func chipMenu(_ id: String) -> UIMenu?
    /// The model picker sheet, when this source has one (else the model
    /// chip's menu).
    func modelPicker() -> UIViewController?
    /// Where this chat's provider signs in (an error card's "Log in").
    func signInTarget() -> AgentAccountsViewController.Target?
    func loadImage(_ reference: String, into view: UIImageView)
    /// An attachment's picture, for opening it full size (an image chip).
    func image(_ reference: String) async -> UIImage?
    /// Workspace files for `@` mentions.
    func searchFiles(_ query: String) async -> [FileMatch]
}

enum QueueAction {
    case sendNow
    case edit
    case moveUp
    case moveDown
    case remove
}

/// Scripted source over fixture markdown (lab + UI tests until the core's
/// demo session lands).
final class FixtureSessionSource: SessionSource {
    private(set) var chrome = SessionChrome()
    var onChange: (() -> Void)?
    private weak var engine: TranscriptView?
    private var entries: [DebugEntry] = []
    private var timer: Timer?
    private let fixture = layoutFixtureMarkdown()

    init(title: String, subtitle: String) {
        chrome.title = title
        chrome.subtitle = subtitle
        chrome.placeholder = "Message Claude"
        chrome.chips = [
            ComposerChip(id: "model", title: "Opus 4.5", symbol: nil, icon: BrandMarks.image(for: "claude-code", side: 13)),
            ComposerChip(id: "effort", title: "High", symbol: "gauge.with.dots.needle.67percent"),
            ComposerChip(id: "branch", title: "ios-rewrite", symbol: nil, icon: BranchIcon.sized()),
        ]
        for i in 0..<3 {
            entries.append(DebugEntry(id: "u\(i)", user: true, text: TranscriptLabViewController.prompts[i], streaming: false))
            entries.append(DebugEntry(id: "a\(i)", user: false, text: fixture, streaming: false))
        }
    }

    func attach(_ engine: TranscriptView) {
        self.engine = engine
        engine.setDebugEntries(entries: entries, working: chrome.running)
    }

    func detach() {
        timer?.invalidate()
    }

    func reattach() {}

    private func update(_ change: (inout SessionChrome) -> Void) {
        let old = chrome
        change(&chrome)
        if chrome != old { onChange?() }
    }

    func send(text: String, images: [StagedImage], mode: DeliveryMode, replyTo: ReplyTarget?) -> Bool {
        if chrome.running, mode == .queue {
            update { $0.queue.append(.init(id: UUID().uuidString, text: text, thumbnail: images.first?.thumbnail, gate: nil)) }
            return true
        }
        timer?.invalidate()
        let n = entries.count
        entries.append(DebugEntry(id: "u\(n)", user: true, text: text, streaming: false))
        entries.append(DebugEntry(id: "a\(n)", user: false, text: "", streaming: true))
        update {
            $0.running = true
            $0.banner = .working(since: Date(), word: "Thinking")
        }
        let words = fixture.split(separator: " ", omittingEmptySubsequences: false).map(String.init)
        var i = 0
        engine?.setDebugEntries(entries: entries, working: true)
        timer = Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { [weak self] t in
            guard let self else { return t.invalidate() }
            let step = Int.random(in: 2...4)
            let next = words[i..<min(words.count, i + step)].joined(separator: " ")
            i += step
            var last = self.entries[self.entries.count - 1]
            last.text += (last.text.isEmpty ? "" : " ") + next
            last.streaming = i < words.count
            self.entries[self.entries.count - 1] = last
            self.engine?.setDebugEntries(entries: self.entries, working: last.streaming)
            if !last.streaming { self.finish() }
        }
        return true
    }

    private func finish() {
        timer?.invalidate()
        update {
            $0.running = false
            $0.banner = .none
        }
        if let next = chrome.queue.first {
            update { $0.queue.removeFirst() }
            if next.text.contains("@") { deliverMentions(next.text) }
            send(text: next.text, images: [], mode: .queue, replyTo: nil)
        }
    }

    func setPreferredDelivery(_ mode: DeliveryMode) {
        guard mode == .queue || mode == .steer else { return }
        update { $0.preferredDelivery = mode }
    }
    func replyTarget(_ entryId: String) -> ReplyTarget? { nil }
    func deliverMentions(_ text: String) {}

    func stop() {
        guard var last = entries.last, last.streaming else { return }
        last.streaming = false
        entries[entries.count - 1] = last
        engine?.setDebugEntries(entries: entries, working: false)
        timer?.invalidate()
        update {
            $0.running = false
            $0.banner = .none
        }
    }

    func answer(requestId: String, answers: [(questionId: String, labels: [String])]) {
        update { $0.questions = nil }
    }

    func queueAction(_ id: String, _ action: QueueAction) {
        update { chrome in
            guard let i = chrome.queue.firstIndex(where: { $0.id == id }) else { return }
            switch action {
            case .remove: chrome.queue.remove(at: i)
            case .moveUp where i > 0: chrome.queue.swapAt(i, i - 1)
            case .moveDown where i + 1 < chrome.queue.count: chrome.queue.swapAt(i, i + 1)
            default: break
            }
        }
    }

    func retryDelivery() {}
    func beginEdit(_ id: String) async -> String? { chrome.queue.first { $0.id == id }?.text }
    func finishEdit(text: String?) async {}
    func chipMenu(_ id: String) -> UIMenu? {
        switch id {
        case "model":
            return UIMenu(title: "Model", children: ["Opus 4.5", "Sonnet 4.5", "Haiku 4.5"].map { m in
                UIAction(title: m, state: chrome.chips.first { $0.id == "model" }?.title == m ? .on : .off) { [weak self] _ in
                    self?.update { c in
                        if let i = c.chips.firstIndex(where: { $0.id == "model" }) { c.chips[i] = ComposerChip(id: "model", title: m, symbol: nil, icon: BrandMarks.image(for: "claude-code", side: 13)) }
                    }
                }
            })
        case "effort":
            return UIMenu(title: "Reasoning effort", children: ["Low", "Medium", "High", "Max"].map { e in
                UIAction(title: e, state: chrome.chips.first { $0.id == "effort" }?.title == e ? .on : .off) { [weak self] _ in
                    self?.update { c in
                        if let i = c.chips.firstIndex(where: { $0.id == "effort" }) { c.chips[i] = ComposerChip(id: "effort", title: e, symbol: "gauge.with.dots.needle.67percent") }
                    }
                }
            })
        default:
            return nil
        }
    }
    func loadImage(_ reference: String, into view: UIImageView) {}
    func image(_ reference: String) async -> UIImage? { nil }
    func searchFiles(_ query: String) async -> [FileMatch] { [] }
}

extension SessionSource {
    /// Nothing was ever sent or queued here.
    var isUnused: Bool { false }
    func modelPicker() -> UIViewController? { nil }
    func signInTarget() -> AgentAccountsViewController.Target? { nil }
}
