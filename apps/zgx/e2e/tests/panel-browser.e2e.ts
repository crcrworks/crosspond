// Checklist section 2/3: the built-in browser and terminal in the panel, then
// closing their tabs and quitting with no residual process.
import http from 'node:http';
import { expect } from 'e2e';
import { test, beforeEach } from '@e2e-dev/desktop';
import {
  appProcesses,
  ensureSampleProject,
  resetProfileState,
  waitFor,
} from '../support/profile.mjs';
import { addSampleProject } from '../support/chat.mjs';

beforeEach(async () => {
  resetProfileState();
  ensureSampleProject();
});

function startLocalPage() {
  const server = http.createServer((_request, response) => {
    response.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    response.end(
      '<!doctype html><html><head><title>Crosspond E2E Local Page</title></head>' +
        '<body><h1>Crosspond E2E Local Page</h1><p>Dummy local content.</p></body></html>',
    );
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      resolve({ server, port: address.port });
    });
  });
}

async function closeActiveTab(screen, titleMatcher) {
  const tab = screen.getByRole('tab', titleMatcher);
  await expect(tab).toBeVisible();
  await tab.secondaryTap();
  const close = screen.getByRole('menuitem', { name: /^Close Tab/ });
  await expect(close).toBeVisible();
  await close.tap();
  await expect(tab).toBeHidden();
}

test(
  'opens the built-in browser, loads a local page, opens a terminal, closes both tabs and quits',
  { tags: ['pre-release'], timeout: 120_000 },
  async ({ app, screen, context }) => {
    const { server, port } = await startLocalPage();
    try {
      await app.open();
      await addSampleProject(screen);

      await screen.getByRole('button', 'Panel').tap();
      // The panel's empty page offers the choices by their labels.
      await expect(screen.getByRole('button', 'Browser')).toBeVisible();
      await expect(screen.getByRole('button', 'File viewer')).toBeVisible();
      await expect(screen.getByRole('button', 'Terminal')).toBeVisible();
      await screen.screenshot('panel-home');

      await screen.getByRole('button', 'Browser').tap();
      const address = screen.getByRole('combobox', 'Address');
      await expect(address).toBeVisible();

      // The browser page lives in the separate hidden host window.
      const hosts = await context.screens({ title: 'Crosspond Browser Host' });
      if (hosts.length === 0) throw new Error('the Crosspond Browser Host window was not listed');

      // A non-http address is refused with the browser API's message.
      await address.fill('ftp://example.com');
      await address.press('Enter');
      await expect(screen.getByText('Only http and https addresses are supported.')).toBeVisible();

      // A local page loads and its title reaches the panel tab.
      const url = `http://127.0.0.1:${port}/`;
      await address.fill(url);
      await address.press('Enter');
      await expect(screen.getByRole('tab', /Crosspond E2E Local Page/)).toBeVisible({
        timeout: 20_000,
      });
      await screen.screenshot('browser-local-page');

      // A terminal tab opens beside it.
      await screen.getByRole('button', 'New Tab').tap();
      await expect(screen.getByRole('button', 'Terminal')).toBeVisible();
      await screen.getByRole('button', 'Terminal').tap();
      await expect(screen.getByRole('tab', /^Terminal/)).toBeVisible({ timeout: 20_000 });
      await screen.screenshot('terminal-tab');

      // Close the terminal and browser tabs through the tab's context menu.
      await closeActiveTab(screen, /^Terminal/);
      await closeActiveTab(screen, /Crosspond E2E Local Page/);

      await screen.close();
      await waitFor(
        () => appProcesses().length === 0,
        'app and engine to exit after browser/terminal work',
        30_000,
      );
    } finally {
      await new Promise((resolve) => server.close(resolve));
    }
  },
);
