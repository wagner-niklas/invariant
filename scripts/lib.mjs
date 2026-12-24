// Shared by the commands in package.json: checks of the machine, builds with Cargo, and a build
// folder that stays small.
import { existsSync, mkdirSync, openSync, closeSync, readdirSync, readFileSync, renameSync, rmSync, statfsSync, statSync, writeFileSync } from 'node:fs';
import { basename, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const root = fileURLToPath(new URL('../', import.meta.url));
export const web = resolve(root, 'apps/web');
export const target = resolve(root, process.env.CARGO_TARGET_DIR || 'target');
export const windows = process.platform === 'win32';
export const bun = process.execPath;
const GB = 1024 ** 3;
const HOUR = 3600_000;
/** The build folder is tidied when it grows beyond this. */
export const LIMIT_GB = Number(process.env.INVARIANT_TARGET_LIMIT_GB || 15);
const MIN_FREE_GB = Number(process.env.INVARIANT_MIN_FREE_GB || 5);
const FIRST_BUILD_GB = 10;

export class Problem extends Error {}
export const gb = (bytes) => `${(bytes / GB).toFixed(1)} GB`;
export const freeSpace = () => { const s = statfsSync(root); return s.bavail * s.bsize; };
const mtime = (path) => { try { return statSync(path).mtimeMs; } catch { return 0; } };
const list = (path) => { try { return readdirSync(path); } catch { return []; } };
const output = (cmd) => { try { const r = Bun.spawnSync(cmd, { stdout: 'pipe', stderr: 'ignore' }); return r.success ? r.stdout.toString().trim() : null; } catch { return null; } };

/** Size on disk. `du` counts a file with two names once, as Cargo makes them. */
export function sizeOf(path) {
  if (!existsSync(path)) return 0;
  return Number(output(['du', '-sk', path])?.split(/\s/)[0] ?? 0) * 1024;
}

const older = (have, want) => { const [a, b] = [have, want].map((v) => v.split('.').map(Number)); for (let i = 0; i < 3; i++) if ((a[i] ?? 0) !== (b[i] ?? 0)) return (a[i] ?? 0) < (b[i] ?? 0); return false; };

/** What this machine needs, with a fix for whatever is missing. */
export function checks() {
  const wantBun = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8')).packageManager.split('@')[1];
  const wantRust = readFileSync(join(root, 'Cargo.toml'), 'utf8').match(/^rust-version = "(.+)"/m)[1];
  const rust = output(['rustc', '--version'])?.match(/\d+\.\d+\.\d+/)?.[0];
  const compiler = process.platform === 'darwin' ? output(['xcode-select', '-p']) : windows ? 'not checked' : output(['clang', '--version'])?.split('\n')[0];
  const free = freeSpace();
  return [
    { name: 'Bun', found: Bun.version, ok: !older(Bun.version, wantBun), fix: `Version ${wantBun} or later is needed. Run: bun upgrade` },
    rust && Bun.which('cargo')
      ? { name: 'Rust', found: rust, ok: !older(rust, wantRust), fix: `Version ${wantRust} or later is needed. Run: rustup update stable` }
      : { name: 'Rust', found: 'missing', ok: false, fix: 'Install it from https://rustup.rs, then open a new terminal.' },
    { name: 'C++ compiler', found: compiler ?? 'missing', ok: !!compiler, fix: process.platform === 'darwin' ? 'Run: xcode-select --install' : 'Install clang and libclang, for example: sudo apt install clang libclang-dev cmake' },
    { name: 'Free disk space', found: gb(free), ok: free >= MIN_FREE_GB * GB, fix: `At least ${MIN_FREE_GB} GB are needed. \`bun run clean --all\` empties the build folder.` },
  ];
}

/** Stops before anything starts that this machine cannot finish. */
export async function requireMachine() {
  let failed = checks().filter((c) => !c.ok);
  if (failed.some((c) => c.name === 'Free disk space') && existsSync(target)) {
    console.log('The disk is almost full. Tidying the build folder first.');
    await tidy({ force: true });
    failed = checks().filter((c) => !c.ok);
  }
  if (failed.length) throw new Problem(failed.map((c) => `${c.name}: ${c.found}. ${c.fix}`).join('\n'));
  if (!existsSync(join(target, 'debug')) && freeSpace() < FIRST_BUILD_GB * GB) throw new Problem(`The first build needs about ${FIRST_BUILD_GB} GB of free disk space; ${gb(freeSpace())} are left.`);
}

/**
 * Runs Cargo and remembers what it used, so that everything else in the build folder can go.
 * Compiler messages and progress go to the terminal. Returns the exit code and the programs.
 */
export async function cargo(name, args, spawn = Bun.spawn) {
  const child = spawn(['cargo', ...args, '--message-format=json-render-diagnostics'], { cwd: root, stdin: 'inherit', stdout: 'pipe', stderr: 'inherit' });
  const units = new Set(), programs = [];
  let rest = '';
  const read = (line) => {
    if (!line.startsWith('{')) return;
    const m = JSON.parse(line);
    if (m.executable) programs.push({ path: m.executable, name: m.target.name, kind: m.target.kind[0], test: m.profile.test, folder: m.manifest_path.replace(/[\\/]Cargo\.toml$/, '') });
    for (const path of [...(m.filenames ?? []), m.out_dir ?? '']) { const unit = unitOf(path); if (unit) units.add(unit); }
  };
  const decoder = new TextDecoder();
  for await (const chunk of child.stdout) {
    const lines = (rest + decoder.decode(chunk, { stream: true })).split('\n');
    rest = lines.pop();
    lines.forEach(read);
  }
  read(rest);
  const code = await child.exited;
  if (code === 0) {
    // A program is a second name for a file in its unit; keep the newest build of it.
    for (const p of programs) for (const unit of unitsOfProgram(p)) units.add(unit);
    mkdirSync(join(target, 'used'), { recursive: true });
    writeFileSync(join(target, 'used', `${name}.json`), JSON.stringify([...units]));
  }
  return { code, programs };
}

/** `debug/build/<package>/<hash>`, where Cargo keeps one compiled piece. */
function unitOf(path) {
  const [profile, build, pkg, hash] = relative(target, path).split(/[\\/]/);
  return build === 'build' && /^[0-9a-f]{16}$/.test(hash ?? '') ? `${profile}/build/${pkg}/${hash}` : null;
}

function unitsOfProgram({ path }) {
  const own = unitOf(path);
  if (own) return [own];
  const profile = relative(target, path).split(/[\\/]/)[0];
  const inode = statSync(path).ino, file = basename(path);
  const builds = join(target, profile, 'build');
  const found = [];
  for (const pkg of list(builds).filter((p) => p.startsWith('invariant'))) for (const hash of list(join(builds, pkg))) {
    const out = join(builds, pkg, hash, 'out');
    if (list(out).some((f) => f.startsWith(file) && statSync(join(out, f)).ino === inode)) found.push(`${profile}/build/${pkg}/${hash}`);
  }
  return found;
}

/** Holds Cargo's own lock, so that nothing is removed under a running build. Null when one runs. */
async function lock(profile) {
  if (windows) return null;
  const { dlopen } = await import('bun:ffi');
  const libc = dlopen(process.platform === 'darwin' ? 'libSystem.B.dylib' : 'libc.so.6', { flock: { args: ['i32', 'i32'], returns: 'i32' } });
  const held = [];
  const release = () => { held.forEach((fd) => closeSync(fd)); libc.close(); };
  for (const file of list(join(target, profile)).filter((f) => /^\.cargo.*lock$/.test(f))) {
    const fd = openSync(join(target, profile, file), 'r+');
    held.push(fd);
    if (libc.symbols.flock(fd, 2 | 4) !== 0) { release(); return null; } // exclusive, without waiting
  }
  return release;
}

const compiledAt = (unit) => Math.max(mtime(join(target, unit)), mtime(join(target, unit, 'fingerprint', 'invoked.timestamp')));

/** Removes compiled pieces that no command of the last week used and that are older than `age`. */
async function removeUnused(age) {
  const used = new Set();
  for (const file of list(join(target, 'used'))) {
    const path = join(target, 'used', file);
    if (Date.now() - mtime(path) < 7 * 24 * HOUR) for (const unit of JSON.parse(readFileSync(path, 'utf8'))) used.add(unit);
  }
  let busy = false;
  const bin = join(target, 'removed');
  for (const profile of ['debug', 'release']) {
    const builds = join(target, profile, 'build');
    if (!existsSync(builds)) continue;
    const release = await lock(profile);
    if (!release) { busy = true; continue; }
    try {
      const old = (time) => Date.now() - time >= age;
      const gone = list(builds).flatMap((pkg) => list(join(builds, pkg)).map((hash) => `${profile}/build/${pkg}/${hash}`)).filter((unit) => !used.has(unit) && old(compiledAt(unit)));
      // Incremental state is most of the folder on a busy day. Without it only the next build of our own
      // crates takes longer, so it goes at the same age as everything else.
      for (const dir of list(join(target, profile, 'incremental'))) if (old(mtime(join(target, profile, 'incremental', dir)))) gone.push(`${profile}/incremental/${dir}`);
      mkdirSync(bin, { recursive: true });
      // Moved away at once and deleted afterwards: Cargo sees a piece whole or not at all.
      for (const path of gone) renameSync(join(target, path), join(bin, `${Date.now()}-${path.replaceAll('/', '-')}`));
    } finally {
      release();
    }
  }
  rmSync(bin, { recursive: true, force: true });
  return busy;
}

/** Keeps the build folder below the limit, taking the oldest unused pieces first. */
export async function tidy({ force = false } = {}) {
  const before = sizeOf(target);
  let after = before, busy = false;
  if (force) {
    busy = await removeUnused(0);
    after = sizeOf(target);
  } else {
    for (const age of [24 * HOUR, HOUR]) {
      if (after <= LIMIT_GB * GB || busy) break;
      busy = await removeUnused(age);
      after = sizeOf(target);
    }
  }
  if (!busy && before - after > 0.1 * GB) console.log(`Tidied the build folder: ${gb(before)} → ${gb(after)}.`);
  if (!force && !busy && after > LIMIT_GB * GB) console.log(`The build folder has ${gb(after)}. \`bun run clean\` removes what \`bun dev\` and the tests do not need, \`bun run clean --all\` everything.`);
  return { before, after, busy };
}

/** Runs a command to its end; its output goes to the terminal. */
export async function run(cmd, options = {}) {
  const code = await Bun.spawn(cmd, { cwd: root, stdin: 'inherit', stdout: 'inherit', stderr: 'inherit', ...options }).exited;
  if (code !== 0) throw new Problem(`\`${[basename(cmd[0]), ...cmd.slice(1)].join(' ')}\` failed.`);
}

export function report(error) {
  console.error(`\n${error instanceof Problem ? error.message : error.stack}`);
  process.exitCode = 1;
}
