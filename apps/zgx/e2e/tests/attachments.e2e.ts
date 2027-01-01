// Checklist section 2: attachments. The composer's Attach menu is reachable;
// the native file chooser itself is not drivable by the desktop engine
// (no setInputFiles, no clipboard write), so the file-pick and paste-image
// cases are recorded as gaps rather than guessed at.
import { expect } from 'e2e';
import { test, beforeEach } from '@e2e-dev/desktop';
import { ensureSampleProject, resetProfileState } from '../support/profile.mjs';
import { addSampleProject } from '../support/chat.mjs';

beforeEach(async () => {
  resetProfileState();
  ensureSampleProject();
});

test(
  'opens the Attach menu from the composer',
  { tags: ['pre-release'], timeout: 60_000 },
  async ({ app, screen }) => {
    await app.open();
    await addSampleProject(screen);

    await expect(screen.getByRole('button', 'Attach')).toBeVisible();
    await screen.getByRole('button', 'Attach').tap();
    await expect(screen.getByRole('menuitem', 'Attach files')).toBeVisible();
    await screen.screenshot('attach-menu');
    await screen.keyboard.press('Escape');
    await expect(screen.getByRole('menuitem', 'Attach files')).toBeHidden();
  },
);

test(
  'attaches a file through the native file chooser',
  {
    tags: ['pre-release'],
    timeout: 60_000,
    skip:
      'AccessKit gap: @e2e-dev/desktop has no setInputFiles and its desktop action set cannot drive NSOpenPanel; chips/drop/paste are covered by apps/zgx/src/composer_atoms_tests.rs and apps/zgx/ui/tests/chat_drop.test.luau.',
  },
  async () => {},
);

test(
  'pastes an image from the system clipboard',
  {
    tags: ['pre-release'],
    timeout: 60_000,
    skip:
      'AccessKit gap: e2e exposes no clipboard write API; its desktop clipboard holder only holds text copied inside the app/session. Covered by chat_paste.rs and composer_atoms_tests.rs.',
  },
  async () => {},
);
