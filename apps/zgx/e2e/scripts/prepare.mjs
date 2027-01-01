#!/usr/bin/env node
// Build the isolated E2E copy of Crosspond.app under apps/zgx/e2e/.work.
//
// Source: target/package-zgx/Crosspond.app (scripts/package-zgx-macos.sh), or
// CROSSPOND_E2E_APP_SOURCE when given explicitly. The copy is never the
// installed /Applications/Crosspond.app unless someone asks for it by name.
// It gets a launcher executable (launcher/launcher.c), the real binary beside
// it as zeron.bin, a fresh fake HOME and data dir, a free IPC port (never
// 27654 or 27871), and only dummy/mock settings.
import { execFileSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../../../..');
const e2eDir = path.resolve(here, '..');
const workDir = path.join(e2eDir, '.work');
const appDir = path.join(workDir, 'Crosspond E2E.app');
const source =
  process.env.CROSSPOND_E2E_APP_SOURCE ?? path.join(root, 'target/package-zgx/Crosspond.app');

if (!existsSync(path.join(source, 'Contents/Info.plist'))) {
  console.error(`No packaged app at ${source}.\nBuild one first:\n  LUAU_CXXFLAGS=-DNDEBUG cargo build --release -p zeron --bin zeron-engine\n  ZGX_VERSION=<version> ZGX_ENGINE=target/release/zeron-engine scripts/package-zgx-macos.sh\nThen run: npm run setup`);
  process.exit(1);
}

const port = await new Promise((resolve, reject) => {
  const server = net.createServer();
  server.once('error', reject);
  server.listen(0, '127.0.0.1', () => {
    const { port } = server.address();
    server.close(() => resolve(port));
  });
});
if (port === 27654 || port === 27871) throw new Error(`refusing production/staging port ${port}`);

if (!existsSync(workDir)) mkdirSync(workDir, { recursive: true });
if (process.env.CROSSPOND_E2E_KEEP_PROFILE !== '1') {
  rmSync(path.join(workDir, 'home'), { recursive: true, force: true });
  rmSync(appDir, { recursive: true, force: true });
}
const homeDir = path.join(workDir, 'home');
const dataDir = path.join(homeDir, '.zeron');
mkdirSync(dataDir, { recursive: true });
// A clean-shutdown baseline: the app's real default keeps the background
// engine alive after quit (crates/engine/src/keep_running.rs), which would
// look like a residual process in the quit checks. Settings can still turn it
// back on inside a test; prepare resets this file on every fresh profile.
writeFileSync(path.join(dataDir, 'background.json'), JSON.stringify({ keepRunningAfterQuit: false }) + '\n');

cpSync(source, appDir, { recursive: true, verbatimSymlinks: true });
const macos = path.join(appDir, 'Contents/MacOS');
const realBinary = path.join(macos, 'zeron');
const keptBinary = path.join(macos, 'zeron.bin');
if (existsSync(keptBinary)) rmSync(keptBinary, { recursive: true, force: true });
cpSync(realBinary, keptBinary);
rmSync(realBinary);

const launcherSource = path.join(e2eDir, 'launcher/launcher.c');
const launcherTarget = path.join(macos, 'zeron');
execFileSync('cc', ['-O2', '-Wall', '-Wextra', '-o', launcherTarget, launcherSource], { stdio: 'inherit' });

// Baseline environment for every launch of the test copy. Dummy only:
// mock agent, no real accounts, no update applies, no login-shell snapshot.
const env = {
  HOME: homeDir,
  ZERON_DATA_DIR: dataDir,
  ZERON_IPC_PORT: String(port),
  ZERON_AUTO_UPDATE: '0',
  ZERON_NO_LOGIN_SHELL: '1',
  ZERON_RELEASES_URL: 'https://127.0.0.1:9',
  ZERON_ZGX_MOCK: '1',
  ZERON_MOCK_QUESTION: '0',
  ZERON_MOCK_DELAY_MS: '0',
  ZGX_CHECK: '0',
};
writeFileSync(
  path.join(macos, 'e2e-env'),
  Object.entries(env)
    .map(([key, value]) => `${key}=${value}`)
    .join('\n') + '\n',
);

// Ad-hoc sign the modified copy (the rename/signature of the original no
// longer matches its Main.executable).
const entitlements = path.join(root, 'dist/macos/Crosspond.entitlements');
const signArgs = ['--force', '--deep', '--sign', '-'];
if (existsSync(entitlements)) signArgs.push('--entitlements', entitlements);
signArgs.push(appDir);
try {
  execFileSync('codesign', signArgs, { stdio: ['ignore', 'ignore', 'pipe'] });
} catch (error) {
  console.error('codesign failed:', String(error.stderr ?? error));
  process.exit(1);
}

// Seed the beta app's markers so a launch lands on the main window instead of
// onboarding. Crosspond.app is the beta build: APP_ID "crosspond"
// (apps/zgx/src/main.rs), data dir ~/Library/Application Support/crosspond.
const appSupport = path.join(homeDir, 'Library/Application Support/crosspond');
mkdirSync(appSupport, { recursive: true });
writeFileSync(path.join(appSupport, 'onboarded'), '');
writeFileSync(path.join(appSupport, 'welcomed'), '');

writeFileSync(path.join(workDir, 'profile.json'), JSON.stringify({ home: homeDir, dataDir, port, appDir }, null, 2) + '\n');
console.log(`prepared ${appDir}\n  HOME=${homeDir}\n  ZERON_DATA_DIR=${dataDir}\n  ZERON_IPC_PORT=${port}`);
