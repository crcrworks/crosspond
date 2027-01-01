import { defineConfig } from 'e2e';
import { desktop } from '@e2e-dev/desktop';

// Pre-release desktop behavior harness for issue #1197. Manual and
// release-time only; never PR CI.
//
// The app under test is apps/zgx/e2e/.work/Crosspond E2E.app, a local copy of
// target/package-zgx/Crosspond.app with a launcher that strips the desktop
// engine's `-ApplePersistenceIgnoreState YES` (Crosspond's clap command line
// rejects it) and injects the isolated dummy profile (npm run setup). The
// copy's environment is never the developer's ~/.zeron.
export default defineConfig({
  targets: [
    {
      name: 'macos',
      engine: desktop({
        app: { appPath: '.work/Crosspond E2E.app' },
        settle: 200,
      }),
    },
  ],
  // Keep each test file's tests ordered; the harness isolates one app at a
  // time. No services, no real accounts or providers.
  workers: 1,
  fullyParallel: false,
  timeout: 120_000,
});
