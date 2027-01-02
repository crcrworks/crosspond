# Workflow role models

The Workflow roles rows in a bot's settings (`bot_pane_fixture.luau`): before
each row showed a resolution-source label and arrow (`Threads model → …`,
`Subbot's own model → …`, `Bot override → …`) below the picker; after, the row
shows only the plain resolved model when the picker doesn't already name it
(the subbot picker already shows `Ada's reviewer · claude-code/sonnet-5`; the
unbound "The bot itself" picker leaves `claude-code/fusion` below).

Captured with `zeron-zgx fixture=bot_pane_fixture.luau --inspect` from the
pre-change UI and this change, opening the Model group and snapshotting its
Workflow roles section. The glass surface is transparent in zgx snapshots, so
the images are composited over a dark background for legibility.
