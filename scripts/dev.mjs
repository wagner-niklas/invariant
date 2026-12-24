// Starts everything for local development: `bun dev` from the repository root. The UI updates as
// you save; the server is rebuilt and restarted when its code changes. While the code does not
// compile, the last working server keeps running. `bun dev --no-watch` leaves the server alone.
//
// Optional environment: INVARIANT_ADDR (server, default 127.0.0.1:8080), INVARIANT_WEB_PORT
// (UI, default 3000) and INVARIANT_DATA (data folder, default ./data).
import { existsSync, readFileSync, statSync, watch } from 'node:fs';
import { connect } from 'node:net';
import { join, resolve } from 'node:path';
import { Problem, bun, cargo, report, requireMachine, root, target, tidy, web, windows } from './lib.mjs';

const watching = !process.argv.includes('--no-watch');
const addr = process.env.INVARIANT_ADDR || '127.0.0.1:8080';
const apiPort = Number(addr.split(':').pop());
const webPort = Number(process.env.INVARIANT_WEB_PORT || 3000);
const api = `http://127.0.0.1:${apiPort}`;
const ui = `http://localhost:${webPort}`;
// The search index reports every step it takes, which hides everything else.
const env = { RUST_LOG: 'info,tantivy=warn', INVARIANT_PUBLIC_URL: ui, ...process.env, INVARIANT_ADDR: addr };

const children = new Set();
let stopping = false;

function signalTo(child, signal) {
  if (child.exitCode !== null || child.signalCode !== null) return;
  try {
    if (windows) child.kill(signal);
    else process.kill(-child.pid, signal);
  } catch (error) {
    if (error.code !== 'ESRCH') console.error(error);
  }
}
const signalAll = (signal) => children.forEach((child) => signalTo(child, signal));

function stop(signal = 'SIGTERM') {
  if (stopping) return;
  stopping = true;
  signalAll(signal);
  // An open browser tab holds an event stream, which can keep the server from shutting down.
  setTimeout(() => signalAll('SIGKILL'), 3000).unref();
}
// SIGHUP: closing the terminal must not leave servers behind on the ports.
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) process.on(signal, () => stop(signal));

function start(cmd, options = {}) {
  const child = Bun.spawn(cmd, { cwd: root, env, stdin: 'inherit', stdout: 'inherit', stderr: 'inherit', detached: !windows, ...options });
  children.add(child);
  child.exited.then(() => children.delete(child));
  return child;
}

/** Runs a setup step to completion. */
async function run(cmd) {
  const code = await start(cmd).exited;
  if (code !== 0 && !stopping) throw new Problem(`\`${cmd.slice(1).join(' ')}\` failed with code ${code}.`);
}

/** Ends everything when a part that has to run ends. */
function fail(name, code) {
  if (stopping) return;
  console.error(`\nThe ${name} exited with code ${code}; stopping.`);
  process.exitCode = code || 1;
  stop();
}

let server = null;
let program = null;
let builtAt = 0;

async function buildServer() {
  builtAt = Date.now();
  const { code, programs } = await cargo('dev', ['build', '-p', 'server'], start);
  if (code === 0) program = programs.find((p) => p.name === 'invariant').path;
  return code === 0;
}

/** The setup link of a new install, to repeat where it is seen. */
let setupLink = null;

/** Passes the server's log on and notes the setup link in it. */
async function passOn(output) {
  const text = new TextDecoder();
  for await (const chunk of output) {
    process.stdout.write(chunk);
    setupLink = text.decode(chunk, { stream: true }).match(/https?:\/\/[^\s\x1b]+#link=[\w-]+/)?.[0] ?? setupLink;
  }
}

function startServer({ first = false } = {}) {
  const child = start([program, 'serve'], { stdout: 'pipe' });
  void passOn(child.stdout);
  server = child;
  child.exited.then((code) => {
    if (server !== child) return; // replaced by a newer one
    server = null;
    if (first && !child.ready) fail('server', code);
    else if (!watching) fail('server', code);
    else if (!stopping) console.error(`\nThe server exited with code ${code}. It starts again when you change its code.`);
  });
  return child;
}

async function stopServer() {
  const child = server;
  if (!child) return;
  server = null;
  signalTo(child, 'SIGTERM');
  const timer = setTimeout(() => signalTo(child, 'SIGKILL'), 3000);
  await child.exited;
  clearTimeout(timer);
}

/** The files the server was built from, as Cargo wrote them down. */
function sources() {
  try {
    return new Set(readFileSync(join(target, 'debug', 'invariant.d'), 'utf8').replace(/^.*?: /, '').trim().split(/(?<!\\) /).map((p) => resolve(root, p.replaceAll('\\ ', ' '))));
  } catch {
    return new Set();
  }
}

/** Rebuilds and restarts the server when one of its files changes. `broken`: the first build failed. */
function watchServer({ broken = false, onRunning } = {}) {
  let files = sources(), failed = broken, building = false, again = false, timer;
  async function rebuild() {
    if (building) { again = true; return; }
    building = true;
    do {
      again = false;
      console.log('\nThe server\'s code changed. Rebuilding…');
      failed = !(await buildServer());
      if (stopping) return;
      if (failed) { console.error(server ? 'It does not compile. The last working server keeps running.' : 'It does not compile.'); continue; }
      files = sources();
      if (again) continue; // changed meanwhile: only the newest one starts
      await stopServer();
      if (stopping) return;
      startServer();
      if (await waitForServer()) { console.log('The server runs with your changes.'); onRunning?.(); }
    } while (again);
    building = false;
    void tidy();
  }
  /** Someone may have saved a file while the server was being built. */
  const newer = (path) => { try { return statSync(path).mtimeMs > builtAt; } catch { return false; } };
  const changed = (path) => {
    // A file that is new is not among the known ones, but may be what a failed build is missing.
    if (!files.has(path) && !/[\\/]Cargo\.(toml|lock)$/.test(path) && !(failed && path.endsWith('.rs'))) return;
    clearTimeout(timer);
    timer = setTimeout(rebuild, 700);
  };
  for (const dir of ['crates', 'apps/server', 'vocab', 'docs', 'plugins']) watch(join(root, dir), { recursive: true }, (_, name) => name && changed(join(root, dir, name)));
  watch(root, (_, name) => name && changed(join(root, name)));
  if ([...files].some(newer)) void rebuild();
}

const listening = (port, host) => new Promise((done) => {
  const socket = connect({ port, host });
  const finish = (result) => { socket.destroy(); done(result); };
  socket.setTimeout(1000, () => finish(false));
  socket.once('connect', () => finish(true));
  socket.once('error', () => finish(false));
});

async function requireFreePort(port, variable, example) {
  if (!(await listening(port, '127.0.0.1')) && !(await listening(port, '::1'))) return;
  const lsof = Bun.which('lsof');
  const pids = lsof ? Bun.spawnSync([lsof, '-nP', '-t', `-iTCP:${port}`, '-sTCP:LISTEN']).stdout.toString().trim().split(/\s+/).filter(Boolean) : [];
  const stopHint = pids.length ? `Process ${pids.join(', ')} is using it. If it is an old Invariant server, stop it with: kill ${pids.join(' ')}\n` : '';
  throw new Problem(`Port ${port} is already in use.\n${stopHint}Or choose another port with ${variable}=${example}`);
}

/** True once the server answers, false if it ended before. */
async function waitForServer() {
  const child = server;
  while (!stopping && child && server === child) {
    try {
      if ((await fetch(`${api}/healthz`, { signal: AbortSignal.timeout(1000) })).ok) { child.ready = true; return true; }
    } catch { /* still starting */ }
    await Bun.sleep(200);
  }
  return false;
}

async function main() {
  await requireMachine();
  await requireFreePort(apiPort, 'INVARIANT_ADDR', `127.0.0.1:${apiPort + 1} (two servers cannot share a data folder, so set INVARIANT_DATA too)`);
  await requireFreePort(webPort, 'INVARIANT_WEB_PORT', webPort + 1);

  await run([bun, 'install', '--frozen-lockfile']);
  // RustEmbed needs an asset directory even when Vite serves the UI during development.
  if (!stopping && !existsSync(resolve(web, 'dist/index.html'))) await run([bun, 'run', '--filter', '@invariant/web', 'build']);
  if (stopping) return;

  console.log(existsSync(join(target, 'debug')) ? '\nBuilding the server.' : '\nBuilding the server. The first time takes several minutes; later it is quick.');
  const compiles = await buildServer();
  if (stopping) return;
  if (compiles) {
    startServer({ first: true });
    if (!(await waitForServer())) return;
  } else {
    if (!watching) throw new Problem('The server does not compile.');
    console.error('\nThe server does not compile. Fix the errors above and save: it goes on by itself.');
    await new Promise((onRunning) => watchServer({ broken: true, onRunning }));
  }

  start([bun, '--bun', 'vite', '--port', String(webPort), '--strictPort'], { cwd: web }).exited.then((code) => fail('web UI', code));
  while (!stopping && !(await listening(webPort, 'localhost'))) await Bun.sleep(100);
  if (stopping) return;
  console.log(`\n  Invariant is running: ${ui}`);
  if (setupLink) console.log(`  Create your account:  ${setupLink}`);
  console.log(watching ? '  Changes to the UI and the server appear as you save. Press Ctrl-C to stop.\n' : '  Press Ctrl-C to stop.\n');
  if (watching && compiles) watchServer();
  void tidy();
}

try {
  await main();
} catch (error) {
  if (!stopping) report(error);
  stop();
}
// The watchers would keep this process alive after everything has stopped.
while (!stopping || children.size) await Bun.sleep(100);
process.exit();
