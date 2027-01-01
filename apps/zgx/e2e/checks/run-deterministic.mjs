// Deterministic companions to the AccessKit specs (issue #1197, section 4):
// the engine's data-dir lock, clean stop, idle CPU, log health and the
// log-rotation unit gate. The desktop specs cover the app+browser+terminal
// residual-process check; the probes in support/profile.mjs cover the app.
//
// Usage: node checks/run-deterministic.mjs [--skip-cargo]
// Never touches ~/.zeron or port 27654: everything runs in .work/checks.
import { spawn, spawnSync } from 'node:child_process';
import {
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { profile, sleep, waitFor } from '../support/profile.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../../../..');
const checksDir = path.join(here, '..', '.work', 'checks');
const engineBin = path.join(root, 'target', 'release', 'zeron-engine');
const skipCargo = process.argv.includes('--skip-cargo');
const failures = [];

function report(name, ok, detail) {
  const line = `${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? ` — ${detail}` : ''}`;
  console.log(line);
  if (!ok) failures.push(line);
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const port = server.address().port;
      server.close(() => resolve(port));
    });
  });
}

function engineEnv(home, dataDir, port) {
  return {
    HOME: home,
    PATH: process.env.PATH,
    TMPDIR: process.env.TMPDIR || '/tmp',
    LANG: process.env.LANG || 'en_US.UTF-8',
    ZERON_DATA_DIR: dataDir,
    ZERON_IPC_PORT: String(port),
    // An offline dummy runtime: no account, no edge, no update feed.
    ZERON_WORKOS_CLIENT_ID: '',
    ZERON_EDGE_URL: 'http://127.0.0.1:1',
    ZERON_AUTO_UPDATE: '0',
    ZERON_DISABLE_NOTIFICATIONS: '1',
    ZERON_NO_LOGIN_SHELL: '1',
  };
}

// CPU time the process has consumed so far, in seconds, from `ps -o time=`.
// Measuring a delta over wall time is independent of machine load; `%cpu`
// is a lifetime average and misleads during a busy pre-release run.
function cpuTimeSeconds(pid) {
  const out = spawnSync('ps', ['-p', String(pid), '-o', 'time='], { encoding: 'utf8' });
  if (out.status !== 0) return null;
  const text = out.stdout.trim();
  if (!text) return null;
  const parts = text.split(':').map((piece) => Number.parseFloat(piece));
  if (parts.some((n) => !Number.isFinite(n))) return null;
  return parts.reduce((total, value) => total * 60 + value, 0);
}

function processAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

function portOpen(port) {
  return new Promise((resolve) => {
    const socket = net.connect({ host: '127.0.0.1', port });
    const done = (open) => {
      socket.destroy();
      resolve(open);
    };
    socket.setTimeout(500, () => done(false));
    socket.once('connect', () => done(true));
    socket.once('error', () => done(false));
  });
}

function stopEngine(child) {
  if (child.exitCode !== null || child.signalCode !== null) return Promise.resolve(child.exitCode);
  const grace = Number.parseInt(process.env.CROSSPOND_E2E_STOP_TIMEOUT_MS ?? '', 10) || 90_000;
  return new Promise((resolve) => {
    let settled = false;
    const finish = (code) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve(code);
    };
    // Attach before signalling: a process that exits right away must not
    // leave the promise waiting for a timeout.
    child.once('exit', (code) => finish(code));
    child.kill('SIGTERM');
    const timer = setTimeout(() => {
      try {
        child.kill('SIGKILL');
      } catch {
        // already gone
      }
      finish('TIMEOUT');
    }, grace);
  });
}

async function startEngine(id, home, dataDir, port) {
  const child = spawn(engineBin, [], {
    env: engineEnv(home, dataDir, port),
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let output = '';
  child.stdout.on('data', (chunk) => {
    output += chunk;
  });
  child.stderr.on('data', (chunk) => {
    output += chunk;
  });
  const lock = path.join(dataDir, 'engine.lock');
  try {
    await waitFor(
      () => existsSync(lock) || child.exitCode !== null,
      `${id}: engine.lock to appear or the engine to exit`,
      20_000,
      100,
    );
    await waitFor(
      () => processAlive(child.pid) && existsSync(lock),
      `${id}: the engine holding engine.lock`,
      5_000,
      100,
    );
    const logPath = path.join(dataDir, 'logs', 'zeron-engine.log');
    await waitFor(
      () =>
        processAlive(child.pid) &&
        existsSync(logPath) &&
        readFileSync(logPath, 'utf8').includes('IPC server listening'),
      `${id}: the IPC server to listen`,
      20_000,
      100,
    );
    // Let the deferred profile finish its first boot before stopping.
    await waitFor(
      () => readFileSync(logPath, 'utf8').includes('seeded the settings bot'),
      `${id}: the engine to finish booting`,
      10_000,
      100,
    ).catch(() => {});
    await sleep(1500);
  } catch (err) {
    await stopEngine(child);
    throw new Error(`${err.message}; output:\n${output}`);
  }
  return { child, output: () => output };
}

async function engineLockAndIdleCheck() {
  if (!existsSync(engineBin)) {
    report('engine checks', false, `missing ${engineBin}; build it first (see checklist)`);
    return;
  }
  const dir = path.join(checksDir, 'engine');
  rmSync(dir, { recursive: true, force: true });
  const home = path.join(dir, 'home');
  const dataDir = path.join(dir, 'data');
  mkdirSync(home, { recursive: true });
  mkdirSync(dataDir, { recursive: true });
  writeFileSync(
    path.join(dataDir, 'background.json'),
    JSON.stringify({ keepRunningAfterQuit: false }) + '\n',
  );

  let first;
  try {
    const port = await freePort();
    first = await startEngine('first engine', home, dataDir, port);
    report('engine holds its data-dir lock', true, `pid ${first.child.pid}, port ${port}`);

    // A second engine on the same data dir must not share it. run_managed
    // waits up to 60s (HANDOFF) for a predecessor that may be draining, so
    // observe it waiting: alive, its port not served, the lock still naming
    // the first engine's pid.
    const secondPort = await freePort();
    const second = spawn(engineBin, [], {
      env: engineEnv(home, dataDir, secondPort),
      stdio: 'ignore',
    });
    await sleep(2_500);
    const lockHolder = readFileSync(path.join(dataDir, 'engine.lock'), 'utf8').trim();
    const secondServed = await portOpen(secondPort);
    const refused = processAlive(second.pid) && !secondServed && lockHolder === String(first.child.pid);
    report(
      'a second engine cannot take the locked data dir while the first runs',
      refused,
      `second pid ${second.pid} alive=${processAlive(second.pid)} served=${secondServed} lock holder pid ${lockHolder}`,
    );
    second.kill('SIGKILL');
    await waitFor(() => !processAlive(second.pid), 'the waiting second engine to end', 5_000);

    // Idle CPU: after boot settles, the background engine must not spin.
    // Measure CPU-time delta over 5 wall seconds and report the average; a
    // pinned core shows ~100%, an idle engine a few percent at most.
    await sleep(4_000);
    const beforeCpu = cpuTimeSeconds(first.child.pid);
    const beforeWall = Date.now();
    const samples = [];
    for (let i = 0; i < 5; i += 1) {
      await sleep(1_000);
      const value = cpuTimeSeconds(first.child.pid);
      if (value === null) break;
      samples.push(value);
    }
    const afterCpu = samples.length ? samples[samples.length - 1] : null;
    const seconds = (Date.now() - beforeWall) / 1000;
    const average = beforeCpu !== null && afterCpu !== null ? ((afterCpu - beforeCpu) / seconds) * 100 : Number.NaN;
    report(
      'idle engine does not pin a CPU (average over 5s)',
      Number.isFinite(average) && average < 15,
      `average ${average.toFixed(1)}% over ${seconds.toFixed(1)}s (cpu time ${beforeCpu} -> ${afterCpu}s)`,
    );

    // StopEngine path: SIGTERM is the engine's shutdown signal; it must exit
    // cleanly (quiescing auth can take ~10s) and release the port and lock.
    const code = await stopEngine(first.child);
    await waitFor(() => !processAlive(first.child.pid), 'first engine to exit', 10_000);
    report('engine stops cleanly on SIGTERM', code === 0, `exit ${String(code)}`);
    first = null;

    // Log health after shutdown: the engine wrote its log and no panic or
    // rotation failure reached it (panics on shutdown count).
    const logPath = path.join(dataDir, 'logs', 'zeron-engine.log');
    const logAfter = existsSync(logPath) ? readFileSync(logPath, 'utf8') : '';
    const panicLines = logAfter
      .split('\n')
      .filter((line) =>
        /application panic|panicked at|thread '.*' panicked|couldn't rotate|failed to (?:rotate|reopen) log/i.test(
          line,
        ),
      );
    report(
      'engine log exists and has no panic or rotation failure',
      existsSync(logPath) && panicLines.length === 0,
      existsSync(logPath)
        ? `${statSync(logPath).size} bytes${panicLines.length ? `; ${panicLines[0].slice(0, 200)}` : ''}`
        : 'logs/zeron-engine.log missing',
    );

    // Lock released: a third engine on the same data dir starts.
    const thirdPort = await freePort();
    const third = await startEngine('third engine', home, dataDir, thirdPort);
    report('data-dir lock is released after the engine stops', true, `pid ${third.child.pid}`);
    const thirdCode = await stopEngine(third.child);
    await waitFor(() => !processAlive(third.child.pid), 'third engine to exit', 10_000);
    report('third engine also stops cleanly', thirdCode === 0, `exit ${String(thirdCode)}`);
  } catch (err) {
    report('engine lock/idle check', false, err.message);
    if (first) await stopEngine(first.child);
  }
}

function profileLogCheck() {
  let p;
  try {
    p = profile();
  } catch (err) {
    report('profile log scan', false, err.message);
    return;
  }
  const logsDir = path.join(p.dataDir, 'logs');
  if (!existsSync(logsDir)) {
    report('profile log scan', true, 'no profile logs yet (run npm run specs first for the app logs)');
    return;
  }
  const files = readdirSync(logsDir).filter((name) => name.includes('.log'));
  const bad = [];
  for (const name of files) {
    const text = readFileSync(path.join(logsDir, name), 'utf8');
    for (const line of text.split('\n')) {
      if (/application panic|panicked at|thread '.*' panicked|couldn't rotate|failed to (?:rotate|reopen) log/i.test(line)) {
        bad.push(`${name}: ${line.slice(0, 160)}`);
      }
    }
  }
  report(
    'profile logs have no panic or log-rotation failure',
    bad.length === 0,
    files.length === 0 ? 'no log files' : `${files.length} log files${bad.length ? `; ${bad[0]}` : ''}`,
  );
}

function logRotationUnitCheck() {
  if (skipCargo) {
    report('log rotation unit tests', true, 'skipped (--skip-cargo); run: cargo test --locked -p zeron-cli --lib rotating_log');
    return;
  }
  const result = spawnSync(
    'cargo',
    ['test', '--locked', '-p', 'zeron-cli', '--lib', 'rotating_log'],
    { cwd: root, stdio: 'inherit' },
  );
  report(
    'log rotation unit tests (failed shift, keep-previous, live-owner)',
    result.status === 0,
    `exit ${result.status}`,
  );
}

console.log('Crosspond pre-release deterministic checks (issue #1197)');
console.log(`engine: ${engineBin}`);
await engineLockAndIdleCheck();
profileLogCheck();
logRotationUnitCheck();

if (failures.length) {
  console.error(`\n${failures.length} check(s) failed:`);
  for (const line of failures) console.error(line);
  process.exit(1);
}
console.log('\nAll deterministic checks passed.');
