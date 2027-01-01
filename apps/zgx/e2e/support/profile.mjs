// Where npm run setup put the isolated E2E profile, and the small host
// probes the specs and checks share. Nothing here reads ~/.zeron.
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const support = path.dirname(fileURLToPath(import.meta.url));
export const e2eDir = path.resolve(support, '..');
export const workDir = path.join(e2eDir, '.work');
export const profilePath = path.join(workDir, 'profile.json');

export function profile() {
  if (!existsSync(profilePath)) {
    throw new Error('No E2E profile. Run npm run setup first.');
  }
  return JSON.parse(readFileSync(profilePath, 'utf8'));
}

/** The per-test override file the launcher reads after Contents/MacOS/e2e-env. */
export function envPath() {
  return path.join(profile().home, 'e2e.env');
}

/** Write env overrides for the next launch; an empty object removes the file. */
export function setLaunchEnv(values = {}) {
  const file = envPath();
  const entries = Object.entries(values);
  if (entries.length === 0) {
    rmSync(file, { force: true });
    return;
  }
  writeFileSync(file, entries.map(([key, value]) => `${key}=${value}`).join('\n') + '\n');
}

/**
 * A project folder that exists in the fake HOME, so New project can add it
 * through the real folders RPC. Its name includes a space and Japanese text on
 * purpose (checklist section 3). It is a small git repository with one commit
 * so the worktree checkout is available without touching any real checkout.
 */
export function ensureSampleProject() {
  const dir = path.join(profile().home, 'e2e プロジェクト');
  mkdirSync(dir, { recursive: true });
  writeFileSync(path.join(dir, 'notes.md'), '# Crosspond E2E dummy file\n');
  if (!existsSync(path.join(dir, '.git'))) {
    const git = ['-c', 'init.defaultBranch=main'];
    const env = {
      ...process.env,
      GIT_AUTHOR_NAME: 'Crosspond E2E',
      GIT_AUTHOR_EMAIL: 'e2e@example.invalid',
      GIT_COMMITTER_NAME: 'Crosspond E2E',
      GIT_COMMITTER_EMAIL: 'e2e@example.invalid',
    };
    try {
      execFileSync('git', [...git, 'init', dir], { env, stdio: 'ignore' });
      execFileSync('git', ['-C', dir, 'add', 'notes.md'], { env, stdio: 'ignore' });
      execFileSync('git', ['-C', dir, 'commit', '-m', 'E2E fixture commit'], { env, stdio: 'ignore' });
    } catch {
      // Not fatal: the folder is still addable; worktree checks are documented
      // as manual when git is unavailable.
    }
  }
  return dir;
}

/**
 * Restore the isolated profile to a first-launch state before a spec that
 * assumes a fresh app. Call while the app is not running.
 */
export function resetProfileState() {
  const p = profile();
  setLaunchEnv();
  rmSync(p.dataDir, { recursive: true, force: true });
  mkdirSync(p.dataDir, { recursive: true });
  writeFileSync(
    path.join(p.dataDir, 'background.json'),
    JSON.stringify({ keepRunningAfterQuit: false }) + '\n',
  );
  const appSupport = path.join(p.home, 'Library/Application Support/crosspond');
  rmSync(appSupport, { recursive: true, force: true });
  mkdirSync(appSupport, { recursive: true });
  writeFileSync(path.join(appSupport, 'onboarded'), '');
  writeFileSync(path.join(appSupport, 'welcomed'), '');
  rmSync(path.join(p.home, 'Library/Application Support/crosspond-zgx'), {
    recursive: true,
    force: true,
  });
  return p;
}

/** All processes whose command line names the E2E app bundle. */
export function appProcesses() {
  const { appDir } = profile();
  let out = '';
  try {
    out = execFileSync('ps', ['-eo', 'pid=,ppid=,command='], { encoding: 'utf8' });
  } catch {
    return [];
  }
  return out
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => {
      const m = line.match(/^(\d+)\s+(\d+)\s+(.*)$/);
      return m ? { pid: Number(m[1]), ppid: Number(m[2]), command: m[3] } : null;
    })
    .filter((p) => p && p.command.includes(appDir));
}

/** Whether any process still names `needle` in its command line. */
export function processesMatching(needle) {
  let out = '';
  try {
    out = execFileSync('ps', ['-eo', 'pid=,ppid=,command='], { encoding: 'utf8' });
  } catch {
    return [];
  }
  return out
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => {
      const m = line.match(/^(\d+)\s+(\d+)\s+(.*)$/);
      return m ? { pid: Number(m[1]), ppid: Number(m[2]), command: m[3] } : null;
    })
    .filter((p) => p && p.command.includes(needle));
}

/** The E2E app's engine process (zoner-engine / Crosspond Engine) or the GUI. */
export function profileProcesses() {
  const { appDir, dataDir } = profile();
  const all = [
    ...appProcesses(),
    ...processesMatching(`ZERON_DATA_DIR=${dataDir}`),
    ...processesMatching(dataDir),
  ];
  const seen = new Set();
  return all.filter((p) => {
    if (seen.has(p.pid)) return false;
    seen.add(p.pid);
    return true;
  }).filter((p) => p.command.includes(appDir));
}

export function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/** Wait until `check()` is truthy; throws with `what` after `timeoutMs`. */
export async function waitFor(check, what, timeoutMs = 15000, intervalMs = 100) {
  const deadline = Date.now() + timeoutMs;
  let last;
  while (Date.now() < deadline) {
    last = await check();
    if (last) return last;
    await sleep(intervalMs);
  }
  throw new Error(`timed out waiting for ${what} (last: ${String(last)})`);
}
