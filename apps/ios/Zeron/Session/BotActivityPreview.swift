#if DEBUG
import UIKit

/// Screenshot rig for a bot conversation's activity (`-bot-preview`): the
/// composer's Tasks / Threads chips above a composer over filler transcript
/// text, from fixture rows (issue #674). A real bot conversation needs a host
/// that has bots and ledger rows; the demo seeds bots but no tasks or threads,
/// so this is how the layout is checked. `-bot-preview-tasks` /
/// `-bot-preview-threads` open the tray on that tab, `-bot-preview-sheet`
/// opens the first task's sheet, and `-bot-preview-offline` draws the host-away
/// state.
final class BotActivityPreviewController: UIViewController {
    private let strip = CompanionStrip()
    private let composer = ComposerBar()
    private var scroll: UIScrollView!
    private var offline: Bool { ProcessInfo.processInfo.arguments.contains("-bot-preview-offline") }

    private var model: BotActivityTrayModel {
        BotActivityTrayModel(
            tasks: Self.tasks,
            threads: Self.threads,
            openThreads: Self.threads,
            online: !offline,
            loaded: true
        )
    }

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

        strip.translatesAutoresizingMaskIntoConstraints = false
        strip.onTasks = { [weak self] in self?.showTray(.tasks) }
        strip.onThreads = { [weak self] in self?.showTray(.threads) }
        strip.onTap = { [weak self] section in
            if section == .sideChats { Toast.show("Existing side chats stay here", in: self?.view.window) }
        }
        var state = CompanionStrip.State()
        state.tasks = Self.tasks.count
        state.waitingTasks = Self.tasks.filter { $0.status == "waitingUser" }.count
        state.threads = Self.threads.count
        state.runningThreads = Self.threads.filter { $0.status == "running" }.count
        state.askingThreads = Self.threads.filter { $0.status == "awaitingInput" }.count
        state.agents = 1
        state.runningAgents = 1
        state.hostOffline = offline
        strip.apply(state)

        composer.placeholder = "Message"
        composer.translatesAutoresizingMaskIntoConstraints = false
        let pillRow = UIStackView(arrangedSubviews: [UIView(), strip])
        pillRow.axis = .horizontal
        pillRow.alignment = .center
        pillRow.translatesAutoresizingMaskIntoConstraints = false
        let bottom = UIStackView(arrangedSubviews: [pillRow, composer])
        bottom.axis = .vertical
        bottom.spacing = 8
        bottom.alignment = .fill
        bottom.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(bottom)
        NSLayoutConstraint.activate([
            bottom.leadingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.leadingAnchor, constant: 12),
            bottom.trailingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.trailingAnchor, constant: -12),
            bottom.bottomAnchor.constraint(equalTo: view.safeAreaLayoutGuide.bottomAnchor, constant: -8),
            scroll.topAnchor.constraint(equalTo: view.topAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            stack.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 20),
            stack.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -160),
            stack.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor, constant: 20),
            stack.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor, constant: -20),
            stack.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor, constant: -40),
        ])
        scroll.contentInset.bottom = 140

        if args.contains("-bot-preview-sheet") {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.8) { [weak self] in self?.show(Self.tasks[0]) }
        } else if args.contains("-bot-preview-tasks") {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.8) { [weak self] in self?.showTray(.tasks) }
        } else if args.contains("-bot-preview-threads") {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.8) { [weak self] in self?.showTray(.threads) }
        }
    }

    private func showTray(_ tab: BotActivityTrayViewController.Tab) {
        let tray = BotActivityTrayViewController(model: model, initialTab: tab)
        tray.onOpenTask = { [weak self, weak tray] task in
            tray?.dismiss(animated: true) { self?.show(task) }
        }
        tray.onOpenThread = { [weak self, weak tray] _ in
            tray?.dismiss(animated: true) { Toast.show("A bot thread opens its chat", in: self?.view.window) }
        }
        let nav = UINavigationController(rootViewController: tray)
        nav.navigationBar.titleTextAttributes = [.font: Fonts.ui(.sansSemibold, 17), .foregroundColor: Palette.text]
        nav.navigationBar.tintColor = Palette.text
        if let sheet = nav.sheetPresentationController {
            sheet.detents = [.medium(), .large()]
            sheet.prefersGrabberVisible = true
            sheet.prefersScrollingExpandsWhenScrolledToEdge = false
        }
        present(nav, animated: true)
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
        "Tasks and running threads ride the composer's chips and tray (issue #674), as Desktop's composer dock does — no two-row bar under the navigation bar.",
        "Tasks 4 opens the Tasks tab: each task with its threads indented beneath it; a row opens its task sheet, a thread opens its chat.",
        "Threads 3 opens the Threads tab: only the open child threads of this conversation.",
        "The new Side chats menu no longer offers New Side Chat; existing side chats and Fork stay where they were.",
        "…",
        "Filler, so the bottom stack can be seen over transcript rows.",
    ]
}
#endif
