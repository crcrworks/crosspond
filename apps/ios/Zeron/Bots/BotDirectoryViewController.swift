import UIKit

/// The Bots directory (issue #917, Unit 8): live bots with their avatar, name,
/// description, where they run and how many rooms they take part in. A row
/// opens that bot's profile/home. Reached from the Bots entry in the sessions
/// options, from search matches, and from a room's invite sheet.
final class BotDirectoryViewController: UIViewController, UICollectionViewDelegate {
    private let app: AppModel
    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Int, String>!
    private var rows: [BotDirectoryRowVM] = []
    private var token: AnyObject?
    /// Dismiss after a pick (the invite sheet pushes it), or open in the shell.
    var onOpenBot: ((String) -> Void)?

    init(app: AppModel) {
        self.app = app
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        view.accessibilityIdentifier = "bot-directory"
        title = "Bots"
        navigationItem.largeTitleDisplayMode = .never
        if navigationController?.viewControllers.first === self {
            navigationItem.leftBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in
                self?.dismiss(animated: true)
            })
        }
        var config = UICollectionLayoutListConfiguration(appearance: .plain)
        config.backgroundColor = .clear
        config.showsSeparators = false
        collectionView = UICollectionView(frame: .zero, collectionViewLayout: UICollectionViewCompositionalLayout.list(using: config))
        collectionView.translatesAutoresizingMaskIntoConstraints = false
        collectionView.backgroundColor = .clear
        collectionView.delegate = self
        collectionView.accessibilityIdentifier = "bot-directory-list"
        view.addSubview(collectionView)
        NSLayoutConstraint.activate([
            collectionView.topAnchor.constraint(equalTo: view.topAnchor),
            collectionView.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            collectionView.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            collectionView.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
        let cell = UICollectionView.CellRegistration<BotDirectoryCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.rows.first(where: { $0.id == id }) else { return }
            cell.configure(row)
        }
        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { cv, path, item in
            cv.dequeueConfiguredReusableCell(using: cell, for: path, item: item)
        }
        token = app.observe { [weak self] in self?.reload() }
        reload()
    }

    private func reload() {
        rows = app.botDirectoryRows()
        var snapshot = NSDiffableDataSourceSnapshot<Int, String>()
        snapshot.appendSections([0])
        snapshot.appendItems(rows.map(\.id), toSection: 0)
        dataSource.apply(snapshot, animatingDifferences: view.window != nil)
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: true)
        guard let id = dataSource.itemIdentifier(for: indexPath) else { return }
        openBot(id)
    }

    private func openBot(_ id: String) {
        if let onOpenBot {
            onOpenBot(id)
            return
        }
        let profile = BotDashboardViewController(app: app, botId: id)
        profile.openChat = { [weak self] chatId in self?.openChat(chatId) }
        navigationController?.pushViewController(profile, animated: true)
    }

    private func openChat(_ chatId: String) {
        if let nav = navigationController, nav.viewControllers.first === self {
            // Presented as a sheet: close it and let the router open the room.
            let router = self.router
            dismiss(animated: true) { router?.openSession(chatId) }
        } else {
            router?.openSession(chatId)
        }
    }
}
