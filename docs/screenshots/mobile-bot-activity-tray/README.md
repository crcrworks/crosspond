# iOS composer bot activity tray (issue #674)

Simulator captures (iPhone 17 Pro, iOS 26.5) of the debug ledger rig
(`-bot-preview`, with `-bot-preview-tasks` / `-bot-preview-threads`) on a
build of the branch. The demo host seeds bots but no task/thread ledger rows,
so the existing debug rig supplies fixture tasks and threads.

- `composer-chips.png` — no top `BotActivityBar`; `Tasks 4`, `Threads 3` and
  `1 working` sit in the composer strip above the input field.
- `tasks-tray.png` — tapping `Tasks 4` opens the tray's Tasks tab, each task
  with its attached threads indented beneath it.
- `threads-tray.png` — tapping `Threads 3` opens the tray's Threads tab with
  this conversation's open child threads.

`ZeronUITests/DelegationFlowTests` also checks the companions list no longer
offers `New Side Chat`.
