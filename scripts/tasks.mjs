// The commands besides `bun dev`: `bun run build | test | clean | doctor`.
import { existsSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { LIMIT_GB, Problem, bun, cargo, checks, freeSpace, gb, report, requireMachine, root, run, sizeOf, target, tidy, web } from './lib.mjs';

const [task, ...args] = process.argv.slice(2);
const install = () => run([bun, 'install', '--frozen-lockfile']);
const buildWeb = () => run([bun, 'run', '--filter', '@invariant/web', 'build']);

const tasks = {
  /** The whole app as one program, with the web UI inside. */
  async build() {
    await requireMachine();
    await install();
    await buildWeb();
    const { code, programs } = await cargo('build', ['build', '--release', '--locked', '-p', 'server']);
    if (code) throw new Problem('The build failed.');
    await tidy();
    console.log(`\nBuilt ${programs.find((p) => p.name === 'invariant').path}\nStart it with: ./target/release/invariant serve`);
  },

  /** Types and tests of the web app and all Rust tests; with words, only the Rust tests whose name has one of them. */
  async test() {
    await requireMachine();
    await install();
    if (!existsSync(join(web, 'dist/index.html'))) await buildWeb();
    // Built for the whole workspace also when a few run: other selections compile everything again.
    const [types, built] = await Promise.all([
      args.length ? null : run([bun, 'run', 'typecheck']).then(() => run([bun, 'test'], { cwd: web })).then(() => null, (error) => error),
      cargo('test', ['test', '--no-run', '--workspace']),
    ]);
    if (built.code) throw new Problem('The tests do not compile.');
    const failed = [];
    let ran = 0;
    for (const p of built.programs.filter((p) => p.test)) {
      const child = Bun.spawn([p.path, ...args], { cwd: p.folder, stdin: 'inherit', stdout: 'pipe', stderr: 'inherit' });
      const text = await new Response(child.stdout).text();
      const passed = Number(text.match(/(\d+) passed/)?.[1] ?? 0);
      ran += passed;
      if (await child.exited) { console.log(text); failed.push(p.name); } else if (passed) console.log(`${p.name}: ${passed} passed`);
    }
    await tidy();
    if (failed.length) throw new Problem(`Tests failed in ${failed.join(', ')}.`);
    if (types) throw types;
    if (!ran) throw new Problem(`No test has ${args.join(' or ')} in its name.`);
    console.log(`\nAll ${ran} Rust tests passed.`);
    // Without its database such a test returns early, and Rust counts that as passed.
    const unset = ['INVARIANT_TEST_PG', 'INVARIANT_TEST_PG_OWNER', 'INVARIANT_TEST_PG_TLS', 'INVARIANT_TEST_PG_CA', 'INVARIANT_TEST_MYSQL', 'INVARIANT_TEST_MSSQL', 'INVARIANT_TEST_DEMO', 'INVARIANT_TEST_AIRPORTS'].filter((name) => !process.env[name]);
    if (unset.length && !args.length) console.log(`Not everything was checked: some tests need a real database and did nothing. Not set: ${unset.join(', ')} (docs/development.md).`);
  },

  async clean() {
    if (args.includes('--all')) {
      const before = sizeOf(target);
      await run(['cargo', 'clean', '--quiet']);
      console.log(`Emptied the build folder (${gb(before)}). The next build takes several minutes.`);
    } else {
      const { before, after, busy } = await tidy({ force: true });
      if (busy) console.log('A build is running, so some of it was left alone. Try again when it has finished.');
      else if (before - after <= 0.1 * 1024 ** 3) console.log(`Nothing to tidy: the build folder has ${gb(after)}, all of it in use.`);
      if (!busy) console.log('Your data folder is never touched. `bun run clean --all` empties the build folder.');
    }
    console.log(`Free disk space: ${gb(freeSpace())}`);
  },

  async doctor() {
    const all = checks();
    for (const c of all) console.log(`${c.ok ? '✓' : '✗'} ${c.name.padEnd(16)} ${c.found}${c.ok ? '' : `\n  ${c.fix}`}`);
    console.log('\nDisk use of this project');
    for (const [name, path, note] of [['Build folder', target, `limit ${LIMIT_GB} GB`], ['Web packages', join(root, 'node_modules'), ''], ['Your data', resolve(root, process.env.INVARIANT_DATA || 'data'), '']]) console.log(`  ${name.padEnd(16)} ${gb(sizeOf(path))}${note && `  (${note})`}`);
    if (all.some((c) => !c.ok)) process.exitCode = 1;
  },
};


try {
  if (!tasks[task]) throw new Problem(`Unknown command. There are: ${Object.keys(tasks).join(', ')}`);
  await tasks[task]();
} catch (error) {
  report(error);
}
