// Checklist section 4 / issues #1045, #1046, #1211, #1213: update UI states
// are fixture-tested in the Luau suite and Rust update tests, not driven
// through the release feed in this harness.
import { test } from '@e2e-dev/desktop';

test(
  'shows the update popover and sidebar card for a fake release',
  {
    tags: ['pre-release'],
    timeout: 60_000,
    skip:
      'No release-state injection in a release build: ZERON_RELEASES_URL requires HTTPS (validated by zeron-update), so a local mock feed needs a trusted certificate. Covered by zgx test ui updates_card / updates_button and crates/update tests.',
  },
  async () => {},
);

test(
  'restarts the engine when an engine update is ready',
  {
    tags: ['pre-release'],
    timeout: 60_000,
    skip:
      'Engine update state is minted by the engine update RPC; covered by zgx test ui engine_update / engine_update.test.luau and apps/zgx/src/engine_update.rs tests.',
  },
  async () => {},
);
