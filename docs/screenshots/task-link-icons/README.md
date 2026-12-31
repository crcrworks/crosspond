# Task link chip icons

Offscreen `audit_shots` captures of a Task row's linked GitHub issue (#861) and
thread pull request (#1264), dark scheme, 1240x900 at 2x, cropped to the row.

- `before.png`: both chips lead with `#` — the issue chip `#861` and the PR chip
  `#1264` — with the existing state colour and state/CI indicators at the right.
- `after.png`: the leading `#` is replaced by an issue glyph (circle with dot)
  for the issue chip and a pull-request glyph for the PR chip; the numbers,
  state colours and right-hand state/CI indicators stay the same.

Captured from this branch (`after`) and a detached `origin/main` worktree
(`before`) with the same fixture and steps:

```sh
AUDIT_OUT=/tmp/task-icons-after AUDIT_SCALE=2 \
AUDIT_SHOTS='task_links_capture_fixture.luau@1240x900|!fixture.thread_pr|!fixture.task_pr|^#shell-sidebar >> role:button "Write the docs"|^role:button "Open Tasks"|#composer-task-tk-pr|~task-row' \
ZERON_ZGX_DEV_PLUGINS=plugins-builtin/github \
ZERON_ZGX_DEV_GITHUB=../../docs/screenshots/task-link-icons/dev-github.json \
  cargo test --manifest-path apps/zgx/Cargo.toml --locked --bin zeron-zgx audit_shots -- --ignored --nocapture
```
