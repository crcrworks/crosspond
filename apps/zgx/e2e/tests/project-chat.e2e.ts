// Checklist section 2: a local (mock-agent) chat - add a project, send, see
// the reply complete, and see a scripted error rendered in the transcript.
import { expect } from 'e2e';
import { test, beforeEach } from '@e2e-dev/desktop';
import { ensureSampleProject, resetProfileState } from '../support/profile.mjs';
import { addSampleProject, sendMessage } from '../support/chat.mjs';

beforeEach(async () => {
  resetProfileState();
  ensureSampleProject();
});

test(
  'adds the sample project and completes a mock chat turn',
  { tags: ['pre-release'], timeout: 90_000 },
  async ({ app, screen }) => {
    await app.open();
    await addSampleProject(screen);

    await sendMessage(screen, 'Explain the streaming pipeline.');
    // The default mock script ends with this line; while it runs the send
    // button is Stop, and it returns to Send message when Done arrives.
    await expect(screen.getByText('Streaming pipeline', { exact: false })).toBeVisible({
      timeout: 20_000,
    });
    await expect(screen.getByText('Mock harness reporting in.', { exact: false })).toBeVisible({
      timeout: 20_000,
    });
    await expect(screen.getByRole('button', 'Send message')).toBeVisible({ timeout: 20_000 });
    await screen.screenshot('chat-turn-done');

    // A scripted error is rendered as a quoted block with the message text,
    // not a chip; the turn still completes.
    await sendMessage(screen, '/error Dummy failure for the pre-release check.');
    await expect(
      screen.getByText('Dummy failure for the pre-release check.', { exact: false }),
    ).toBeVisible({ timeout: 20_000 });
    await expect(screen.getByRole('button', 'Send message')).toBeVisible({ timeout: 20_000 });
    await screen.screenshot('chat-error');
  },
);
