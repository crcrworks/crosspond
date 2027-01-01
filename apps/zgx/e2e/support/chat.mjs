// Shared UI walks for the pre-release specs. Locators follow what
// apps/zgx/ui puts in the AccessKit tree: role + accessible name only (no
// AXIdentifier and no placeholder lookup on the desktop engine).
import { expect } from 'e2e';
import { ensureSampleProject, profile, setLaunchEnv } from './profile.mjs';

/**
 * Add the isolated sample folder as a project through New project: the
 * first-launch empty state's "Add a project", the local device row (its name
 * comes from the host; never hard-coded), then the typed path, then "Add this
 * folder". Lands in a new chat with the composer.
 */
export async function addSampleProject(screen) {
  const dir = ensureSampleProject();
  await screen.getByRole('button', 'Add a project').tap();
  // Device rows come from sessions.devices; this computer is first.
  const device = screen.getByRole('option').first();
  await expect(device).toBeVisible();
  await device.tap();
  const search = screen.getByRole('textbox', 'Search');
  await expect(search).toBeVisible();
  await search.fill(dir);
  // A typed path is offered as a "Go to" row whose label is the path.
  const row = screen.getByRole('option', dir);
  await expect(row).toBeVisible();
  await row.tap();
  const add = screen.getByRole('option', 'Add this folder');
  await expect(add).toBeVisible();
  await add.tap();
  await expect(screen.getByRole('textbox', 'Message')).toBeVisible();
}

/** Send a message in the open local chat and return the send button locator. */
export async function sendMessage(screen, text) {
  const box = screen.getByRole('textbox', 'Message');
  await expect(box).toBeVisible();
  await box.fill(text);
  await screen.getByRole('button', 'Send message').tap();
  await expect(box).toHaveValue('');
}

/** The first-launch app opens with a clean per-test override file. */
export function cleanLaunchEnv() {
  setLaunchEnv();
  return profile();
}
