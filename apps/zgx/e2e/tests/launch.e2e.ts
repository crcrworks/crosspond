// Checklist section 1: first launch, the main window, quitting and a direct
// relaunch, with no process left behind.
import { expect } from 'e2e';
import { test, beforeEach } from '@e2e-dev/desktop';
import { appProcesses, resetProfileState, waitFor } from '../support/profile.mjs';

beforeEach(async () => {
  resetProfileState();
});

test(
  'first launch opens the main window and a direct relaunch works',
  { tags: ['pre-release'], timeout: 90_000 },
  async ({ app, screen }) => {
    await app.open();

    // Seeded markers (welcomed + onboarded) land on the main shell with no
    // project yet, so the empty state offers "Add a project".
    await expect(screen.getByRole('button', 'New chat')).toBeVisible();
    await expect(screen.getByRole('button', 'Add a project')).toBeVisible();
    await screen.screenshot('first-launch-main');

    // Quit the graceful way: closing the main window runs the app's quit
    // hooks and tells the engine to stop (background.json keeps it off after
    // quit in the isolated profile).
    await screen.close();
    await waitFor(() => appProcesses().length === 0, 'app and engine to exit after close', 30_000);

    // Direct relaunch of the same copy (the .app executable, not an
    // installer) opens the main window again.
    await app.open();
    await expect(screen.getByRole('button', 'New chat')).toBeVisible();
    await expect(screen.getByRole('button', 'Add a project')).toBeVisible();
    await waitFor(() => appProcesses().length > 0, 'the relaunched app process', 10_000);
    await screen.close();
    await waitFor(() => appProcesses().length === 0, 'app and engine to exit after relaunch', 30_000);
  },
);
