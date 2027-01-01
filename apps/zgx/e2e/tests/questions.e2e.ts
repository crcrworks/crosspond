// Checklist section 2: input cards. ZERON_MOCK_QUESTION=1 swaps the mock
// script for two user-input questions: a single-select page and a
// multi-select page.
import { expect } from 'e2e';
import { test, beforeEach } from '@e2e-dev/desktop';
import { ensureSampleProject, resetProfileState, setLaunchEnv } from '../support/profile.mjs';
import { addSampleProject, sendMessage } from '../support/chat.mjs';

beforeEach(async () => {
  resetProfileState();
  ensureSampleProject();
});

test(
  'answers a single-select question page and a multi-select page',
  { tags: ['pre-release'], timeout: 90_000 },
  async ({ app, screen }) => {
    setLaunchEnv({ ZERON_MOCK_QUESTION: '1' });
    await app.open();
    await addSampleProject(screen);
    await sendMessage(screen, 'Plan the rewrite.');

    await expect(screen.getByText('Which sync strategy should the rewrite use?')).toBeVisible({
      timeout: 20_000,
    });
    const first = screen.getByRole('radio', 'Poll the doc host every 120ms');
    await first.tap();
    await expect(first).toBeChecked({ checked: true });
    await screen.getByRole('button', 'Next').tap();

    await expect(screen.getByText('Which suites should gate the merge?')).toBeVisible();
    await expect(screen.getByText('Select one or more options.')).toBeVisible();
    const unit = screen.getByRole('checkbox', 'Unit tests');
    const e2e = screen.getByRole('checkbox', 'End-to-end (two-device)');
    await unit.tap();
    await e2e.tap();
    await expect(unit).toBeChecked({ checked: true });
    await expect(e2e).toBeChecked({ checked: true });
    await screen.getByRole('button', 'Submit').tap();

    await expect(
      screen.getByText('Proceeding with the plan.', { exact: false }),
    ).toBeVisible({ timeout: 20_000 });
    await expect(screen.getByRole('button', 'Send message')).toBeVisible({ timeout: 20_000 });
  },
);

test(
  'closes a question card without answering',
  { tags: ['pre-release'], timeout: 90_000 },
  async ({ app, screen }) => {
    setLaunchEnv({ ZERON_MOCK_QUESTION: '1' });
    await app.open();
    await addSampleProject(screen);
    await sendMessage(screen, 'Plan the rewrite.');

    await expect(screen.getByText('Which sync strategy should the rewrite use?')).toBeVisible({
      timeout: 20_000,
    });
    await screen.getByRole('button', 'Close without answering').tap();
    // The mock resolves unanswered questions as defaults.
    await expect(
      screen.getByText('Proceeding with the plan.', { exact: false }),
    ).toBeVisible({ timeout: 20_000 });
  },
);
