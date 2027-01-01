// Checklist section 2: a setting changed in the UI survives a quit and
// relaunch; the isolated profile's keep-running default is shown too.
import { expect } from 'e2e';
import { test, beforeEach } from '@e2e-dev/desktop';
import { appProcesses, resetProfileState, sleep, waitFor } from '../support/profile.mjs';

beforeEach(async () => {
  resetProfileState();
});

async function openGeneral(screen) {
  await expect(screen.getByRole('checkbox', 'Settings')).toBeVisible({ timeout: 20_000 });
  await screen.getByRole('checkbox', 'Settings').tap();
  await expect(screen.getByRole('tablist', 'Settings pages')).toBeVisible();
  const general = screen.getByRole('tab', 'General');
  await general.tap();
  await expect(screen.getByRole('switch', 'Compact mode')).toBeVisible();
}

test(
  'compact mode persists across a restart',
  { tags: ['pre-release'], timeout: 90_000 },
  async ({ app, screen }) => {
    await app.open();
    await openGeneral(screen);

    const compact = screen.getByRole('switch', 'Compact mode');
    await expect(compact).toBeChecked({ checked: false });
    await compact.tap();
    await expect(compact).toBeChecked({ checked: true });
    // The keep-running switch and its status line are on the same page; the
    // isolated profile starts with it off so quit leaves no engine behind.
    await expect(screen.getByRole('switch', 'Keep Crosspond running after you quit')).toBeVisible();
    await expect(screen.getByText('Stops once its chats finish.')).toBeVisible();
    await screen.screenshot('settings-general');

    // ui.persist debounces writes by 250ms.
    await sleep(600);
    await screen.close();
    await waitFor(() => appProcesses().length === 0, 'app and engine to exit', 30_000);

    await app.open();
    await openGeneral(screen);
    await expect(screen.getByRole('switch', 'Compact mode')).toBeChecked({ checked: true });
    await expect(screen.getByText('Stops once its chats finish.')).toBeVisible();
  },
);
