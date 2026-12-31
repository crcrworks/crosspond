# Issue #849 — seeded workflow update notice and review

Offscreen `audit_shots` captures of the ZGX surfaces added for issue #849:

- **Settings → Workflow** before an update (no update section) and after a
  locally edited seeded workflow has a newer bundled copy: a Callout with
  **Review**, **Update** (overwrite with the bundled pair) and **Keep mine**,
  plus the diff/review opened by **Review** (`development.yaml` and
  `development.md`).
- **Bottom-right toast** before and after: a persistent `info` notice with a
  single `Review` action that navigates to Settings → Workflow.

The update data comes from `apps/zgx/ui/workflow_updates_fixture.luau` and
`settings_stub.workflow_updates`; no real bot home is touched.

Captured with (from `apps/zgx`):

```sh
AUDIT_OUT=/tmp/zgx-shots AUDIT_SCALE=1 \
AUDIT_SHOTS='workflow_updates_fixture.luau|~settings-workflow-before|!fixture.bots|!workflow_updates.open,workflow_updates_fixture.luau|~settings-workflow-update|!fixture.bots|!settings_stub.workflow_updates|!workflow_updates.open,workflow_updates_fixture.luau|~settings-workflow-update-diff|!fixture.bots|!settings_stub.workflow_updates|!workflow_updates.open|^#settings-workflow-update-sora-development >> role:button "Review",waiting_toasts_fixture.luau|~waiting-workflow-update|!waiting.workflow_update' \
  cargo test --locked --bin zeron-zgx audit_shots -- --ignored --nocapture
```

The light-theme variants used `AUDIT_LIGHT=1` with the same fixtures.
