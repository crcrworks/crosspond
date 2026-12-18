# Issue #811 — mobile bot rows keep unread counts

Captured from the iOS simulator (`iPhone 17 Pro`, iOS 27.0) with a DEBUG
fixture rendering the home Bots tree (`BotRows`, `BotCell`, `BotChildCell`).

- **Atlas** (online): the observed ledger status is `completed` while its
  synced chat has `unreadCount = 2`; the row stays unseen and shows the
  badge `2`.
- **Kepler** (offline Mac Studio): its synced rows keep `unreadCount` across
  the offline host and quiet `completed` ledger statuses, so both the main
  chat (`1`) and additional chat (`2`) keep their unread pills beside the
  dimmed offline state.

![Bot rows with unread count badges](bot-row-unread-badge.png)
