#if DEBUG
import UIKit

/// Screenshot rig for a bot conversation's ledger (`-bot-preview`): the bar
/// and the task sheet over filler transcript text, from fixture rows. A real
/// bot conversation needs a host that has bots and tasks; the demo seeds
/// neither yet (#137/#140), so this is how the layout is checked against the
/// mock. `-bot-preview-sheet` opens the first task's sheet, `-bot-preview-offline`
/// draws the host-away strip.
final class BotActivityPreviewController: UIViewController {
    private let bar = BotActivityBar()
    private var height: NSLayoutConstraint!
    private var scroll: UIScrollView!

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        let args = ProcessInfo.processInfo.arguments

        scroll = UIScrollView()
        scroll.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)
        let stack = UIStackView()
        stack.axis = .vertical
        stack.spacing = 14
        stack.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)
        for line in Self.lines {
            let label = UILabel()
            label.text = line
            label.font = Fonts.ui(.sans, 15)
            label.textColor = Palette.secondary
            label.numberOfLines = 0
            stack.addArrangedSubview(label)
        }

        bar.translatesAutoresizingMaskIntoConstraints = false
        bar.onTask = { [weak self] task in self?.show(task) }
        bar.onThread = { [weak self] _ in Toast.show("A bot thread opens its chat", in: self?.view.window) }
        view.addSubview(bar)
        height = bar.heightAnchor.constraint(equalToConstant: bar.wantedHeight)
        NSLayoutConstraint.activate([
            bar.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            bar.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            bar.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            height,
            scroll.topAnchor.constraint(equalTo: view.topAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            stack.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 20),
            stack.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -20),
            stack.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor, constant: 20),
            stack.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor, constant: -20),
            stack.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor, constant: -40),
        ])
        bar.apply(tasks: Self.tasks, threads: Self.threads, online: !args.contains("-bot-preview-offline"), loaded: true)
        // The height follows the contents, as the conversation does it: the chips
        // row folds away, so `wantedHeight` only answers after `apply`.
        height.constant = bar.wantedHeight
        scroll.contentInset.top = bar.wantedHeight
        if args.contains("-bot-preview-sheet") {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.8) { [weak self] in self?.show(Self.tasks[0]) }
        }
    }

    private func show(_ task: TaskSummary) {
        let detail = BotTaskSheetViewController(task: task, run: Self.run, threads: Self.threads)
        detail.onOpenThread = { [weak detail] _ in detail?.dismiss(animated: true) }
        let nav = UINavigationController(rootViewController: detail)
        nav.navigationBar.titleTextAttributes = [.font: Fonts.ui(.sansSemibold, 17), .foregroundColor: Palette.text]
        nav.navigationBar.tintColor = Palette.text
        if let sheet = nav.sheetPresentationController {
            sheet.detents = [.medium(), .large()]
            sheet.prefersGrabberVisible = true
            sheet.prefersScrollingExpandsWhenScrolledToEdge = false
        }
        present(nav, animated: true)
    }

    private static let now = Int64(Date().timeIntervalSince1970 * 1000)

    static let threads: [BotThreadSummary] = [
        BotThreadSummary(threadId: "t1", botId: "b1", parentChatId: "c0", parentTurnId: "u1", childChatId: "c1", deviceId: "d1", title: "zgx ui tests", brief: "Run the shell's UI tests", harness: "codex", model: nil, workspace: nil, status: "running", createdAtMs: now - 12 * 60_000, settledAtMs: nil, resultTurnId: nil, chipChatId: nil, chipTurnId: nil, subbotId: nil, reasoning: nil, messageId: "", updatedAtMs: nil),
        BotThreadSummary(threadId: "t2", botId: "b1", parentChatId: "c0", parentTurnId: "u1", childChatId: "c2", deviceId: "d1", title: "cargo check", brief: "Check the workspace", harness: "codex", model: nil, workspace: nil, status: "awaitingInput", createdAtMs: now - 4 * 60_000, settledAtMs: nil, resultTurnId: nil, chipChatId: nil, chipTurnId: nil, subbotId: nil, reasoning: nil, messageId: "", updatedAtMs: nil),
        BotThreadSummary(threadId: "t3", botId: "b1", parentChatId: "c0", parentTurnId: "u2", childChatId: "c3", deviceId: "d1", title: "desktop task pane", brief: "Port the chip row", harness: "claude", model: nil, workspace: nil, status: "queued", createdAtMs: now - 60_000, settledAtMs: nil, resultTurnId: nil, chipChatId: nil, chipTurnId: nil, subbotId: nil, reasoning: nil, messageId: "", updatedAtMs: nil),
    ]

    static let tasks: [TaskSummary] = [
        TaskSummary(taskId: "k1", botId: "b1", parentChatId: "c0", parentTurnId: "u1", title: "Ship #139 chips", status: "inProgress", open: true, workflow: "development", stage: "implement", threads: [TaskThread(threadId: "t1", chatId: "c1", addedAtMs: now), TaskThread(threadId: "t2", chatId: "c2", addedAtMs: now)], createdAtMs: now - 12 * 60_000, updatedAtMs: now - 60_000, closedAtMs: nil),
        TaskSummary(taskId: "k2", botId: "b1", parentChatId: "c0", parentTurnId: nil, title: "SQLite migration", status: "waitingUser", open: true, workflow: nil, stage: nil, threads: [], createdAtMs: now - 40 * 60_000, updatedAtMs: now - 3 * 60_000, closedAtMs: nil),
        TaskSummary(taskId: "k3", botId: "b1", parentChatId: "c0", parentTurnId: nil, title: "Archive sweep", status: "open", open: true, workflow: nil, stage: nil, threads: [], createdAtMs: now - 90 * 60_000, updatedAtMs: now - 90 * 60_000, closedAtMs: nil),
        TaskSummary(taskId: "k4", botId: "b1", parentChatId: "c0", parentTurnId: nil, title: "Cargo lock refresh", status: "open", open: true, workflow: nil, stage: nil, threads: [], createdAtMs: now - 2 * 60 * 60_000, updatedAtMs: now - 2 * 60 * 60_000, closedAtMs: nil),
    ]

    static let run = WorkflowRunSummary(runId: "r1", taskId: "k1", chatId: "c0", workflow: "development", stage: "implement", criteria: ["Chips read open tasks, newest first", "A running thread opens its transcript", "An away host says so, not silence"], loops: ["review": 2], finished: false, summary: "Implement the chip row and the task sheet", createdAtMs: now - 12 * 60_000, updatedAtMs: now - 60_000)

    private static let lines = [
        "The ledger's own rows, read from the host: tasks it owes and the child threads it is running.",
        "A chip opens the task's sheet; a thread chip opens that thread's transcript.",
        "Nothing here writes: the phone is a viewer, as the mock draws it.",
        "The transcript starts below the bar — no row is ever hidden under the chips.",
        "Scrolling puts the chips away with the rows, so the reading column stays one column.",
        "…",
        "Filler, so the inset can be seen: the first row sits under the strip when the bar is shown.",
    ]
}
#endif
