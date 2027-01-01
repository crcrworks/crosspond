// Checklist section 2: tool approval. The mock asks before its command only
// when the run is not in Full access, so first switch Access to Supervised.
import { expect } from 'e2e';
import { test, beforeEach } from '@e2e-dev/desktop';
import { ensureSampleProject, resetProfileState } from '../support/profile.mjs';
import { addSampleProject, sendMessage } from '../support/chat.mjs';

beforeEach(async () => {
  resetProfileState();
  ensureSampleProject();
});

async function setSupervised(screen) {
  // The Access button's accessible name carries the current mode word, so
  // match the start rather than an exact string.
  const access = screen.getByRole('button', { name: /^Access/ });
  await access.tap();
  const supervised = screen.getByRole('option', { name: /^Supervised/ });
  await expect(supervised).toBeVisible();
  await supervised.tap();
  await expect(screen.getByRole('button', { name: /Supervised/ })).toBeVisible();
}

test(
  'allows and then denies a supervised command approval',
  { tags: ['pre-release'], timeout: 90_000 },
  async ({ app, screen }) => {
    await app.open();
    await addSampleProject(screen);
    await setSupervised(screen);

    await sendMessage(screen, 'Run the test suite.');
    await expect(screen.getByText("I'll run the test suite first.")).toBeVisible({
      timeout: 20_000,
    });
    await expect(screen.getByText('Run this command?')).toBeVisible({ timeout: 20_000 });
    await expect(screen.getByText('cargo test --workspace')).toBeVisible();
    // A structured command approval can be allowed for good.
    await expect(screen.getByRole('button', 'Deny')).toBeVisible();
    await expect(screen.getByRole('button', 'Always allow')).toBeVisible();
    await screen.screenshot('approval-card');

    await screen.getByRole('button', 'Allow').tap();
    await expect(screen.getByText('All 128 tests pass.')).toBeVisible({ timeout: 20_000 });
    await expect(screen.getByRole('button', 'Send message')).toBeVisible({ timeout: 20_000 });

    await sendMessage(screen, 'Run the test suite again.');
    await expect(screen.getByText('Run this command?')).toBeVisible({ timeout: 20_000 });
    await screen.getByRole('button', 'Deny').tap();
    await expect(screen.getByText("Understood, I won't run it.")).toBeVisible({ timeout: 20_000 });
  },
);
