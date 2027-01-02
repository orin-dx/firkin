#!/usr/bin/env node
// Runs the release `firkin` binary on public TypeScript libraries pinned at commit SHAs and type-checks the result.
// Report-only: prints a table and exits 0 unless the script itself cannot run. `just corpus` builds the binary first.
//
// For each library, in a cached shallow checkout under the OS temp dir (reset with git before every run):
//   1. `tsc --noEmit` on the pristine checkout: the baseline.
//   2. `firkin generate --force` twice from a clean tree, the second on one thread. The barrels must match byte for
//      byte.
//   3. `firkin verify` must pass on the generated tree.
//   4. `tsc --noEmit` again. Diagnostics not in the baseline are reported as new, unless an entry's `expected` list
//      explains them: those are printed with their reason, and an expectation that no longer matches is a problem.
//
// Configuration: zero-config (`src/index.ts`, settings from the library's tsconfig) unless an entry sets `firkinToml`,
// which is written into the package before generating. `--force` because most real index files carry a few
// hand-written lines (`import * as`, a const); a new tsc error naming one of those is expected loss, not a firkin bug.
//
// Dependencies are not installed. tsc runs on a `tsconfig.corpus.json` that extends the library's own with
// `types: []` (no @types packages) plus any `tsc` overrides below, e.g. `moduleResolution: "bundler"` where the library
// uses node10, which TypeScript 7 removed. Unresolved third-party imports show up in the baseline and cancel out.
//
// Usage: node scripts/corpus.mjs [--bin target/release/firkin] [name...]
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const CACHE = path.join(os.tmpdir(), "firkin-corpus");

// tsconfig shapes: node10 (radash), bundler with `module: preserve` and a `paths` self-alias (remeda), node16 with
// `.js` specifiers (kysely), NodeNext with a `files`-only tsconfig (jose), `.ts` specifiers with `verbatimModuleSyntax`
// (es-toolkit) or `isolatedDeclarations` (valibot). es-toolkit and valibot are packages inside monorepos.
const CORPUS = [
  {
    name: "radash",
    repo: "sodiray/radash",
    commit: "4cab1900d08e0997abc4f17aec3cbfe18958d766",
    dir: ".",
    tsc: { moduleResolution: "bundler" },
    expected: [
      {
        pattern: /^src\/tests\/async\.test\.ts\(\d+,\d+\): error TS2339: Property 'try' does not exist on type 'typeof import\(".*\/src\/index"\)'\.$/,
        reason:
          "upstream's src/index.ts hand-writes `tryit as try`. No member file exports `try`; firkin exports `tryit` by name and never authors an alias, so `--force` drops it.",
      },
    ],
  },
  {
    name: "remeda",
    repo: "remeda/remeda",
    commit: "800d4e823054b7ee999bc8b7c061f65b6be5805a",
    dir: "packages/remeda",
    expected: [
      {
        pattern: /^src\/times\.test-d\.ts\(6,18\): error TS5114: Instantiations of type 'TimesArray' appear infinitely circular\.$/,
        reason:
          "tsc's instantiation-depth check depends on check order, and the baseline already reports TS5114 for `TimesArray` and `SubSampled` in nine places. The barrel's `times` line is not the cause: restoring upstream's `export * from \"./times\"` still reports it.",
      },
    ],
  },
  { name: "kysely", repo: "kysely-org/kysely", commit: "1706527d02b12f5e4e70ec3c6736422801f9019b", dir: "." },
  { name: "jose", repo: "panva/jose", commit: "58bb92ae61193d83eb6cb7dc4a538b435d9eb822", dir: "." },
  {
    name: "es-toolkit",
    repo: "toss/es-toolkit",
    commit: "7b5a2957f99c556e0bba3181a0813b37af8f3544",
    dir: "packages/es-toolkit",
    // One entry per package.json subpath; `util/hash` maps to a file with its own exports, which firkin publishes as written.
    firkinToml: 'entries = "package-json"\n',
    expected: [
      {
        pattern:
          /^src\/compat\/(function\/partial|function\/partialRight|toolkit)\.spec\.ts\(\d+,\d+\): error TS1192: Module '".*\/src\/compat\/index"' has no default export\.$/,
        reason:
          "upstream's src/compat/index.ts hand-writes `export { toolkit as default } from './toolkit.ts'`. No member file has a default export; firkin exports `toolkit` by name and never authors a `default` alias, so `--force` drops the line.",
      },
      {
        pattern: /^tests\/__proto__\.spec\.ts\(\d+,\d+\): error TS2305: Module '"es-toolkit"' has no exported member 'toMerged'\.$/,
        reason:
          "upstream's root src/index.ts re-exports the `./object` and other subpath barrels. Each subpath is its own entry, so its directory stays out of the root barrel, counted under `peer entry boundary`. `merge` still resolves, to the compat version via src/browser.ts.",
      },
    ],
  },
  {
    name: "valibot",
    repo: "fabian-hiller/valibot",
    commit: "80bf019bae6d60ddf3325678ea5278cfc3fe002c",
    dir: "library",
    tsc: { moduleResolution: "bundler" },
    firkinToml: '[entry.index]\ndepth = "directory-modules"\n',
  },
];

function run(command, args, cwd, env = process.env) {
  const start = performance.now();
  const result = spawnSync(command, args, { cwd, env, encoding: "utf8", maxBuffer: 256 * 1024 * 1024 });
  if (result.error) throw result.error;
  return { status: result.status, stdout: result.stdout, stderr: result.stderr, ms: performance.now() - start };
}

function git(args, cwd) {
  const result = run("git", args, cwd);
  if (result.status !== 0) throw new Error(`git ${args.join(" ")} failed in ${cwd}:\n${result.stderr}`);
  return result.stdout;
}

function checkout(lib) {
  const dir = path.join(CACHE, `${lib.name}-${lib.commit.slice(0, 12)}`);
  if (!existsSync(path.join(dir, ".git"))) {
    mkdirSync(dir, { recursive: true });
    git(["init", "-q"], dir);
    git(["remote", "add", "origin", `https://github.com/${lib.repo}.git`], dir);
  }
  // Checked by commit, not by .git, so a fetch that failed or was interrupted is retried on the next run.
  if (run("git", ["cat-file", "-e", `${lib.commit}^{commit}`], dir).status !== 0) {
    git(["fetch", "-q", "--depth", "1", "origin", lib.commit], dir);
  }
  git(["checkout", "-q", "--force", lib.commit], dir);
  return dir;
}

function reset(repo, lib) {
  git(["checkout", "-q", "--", "."], repo);
  git(["clean", "-fdxq"], repo);
  const pkg = path.join(repo, lib.dir);
  if (lib.firkinToml) writeFileSync(path.join(pkg, "firkin.toml"), lib.firkinToml);
  const overrides = { types: [], ...lib.tsc };
  writeFileSync(
    path.join(pkg, "tsconfig.corpus.json"),
    JSON.stringify({ extends: "./tsconfig.json", compilerOptions: overrides }),
  );
  return pkg;
}

// tsc runs from the repo root so proto picks this repo's Node, not a version pinned in the library's .nvmrc.
function tsc(pkg) {
  const bin = process.env.FIRKIN_TSC_BIN ?? path.join(ROOT, "packages/firkin/node_modules/.bin/tsc");
  const result = run(bin, ["--noEmit", "--pretty", "false", "-p", path.join(pkg, "tsconfig.corpus.json")], ROOT);
  // tsc prints paths relative to its cwd; make them relative to the package so the report reads.
  const errors = result.stdout
    .split("\n")
    .filter((line) => /error TS\d+/.test(line))
    .map((line) => line.replace(/^[^(:]+/, (file) => path.relative(pkg, path.resolve(ROOT, file))));
  // tsc exits 1 or 2 when it reports errors; anything else, or a failure without a TS error, means it did not check.
  const crashed = (result.status !== 0 && errors.length === 0) || ![0, 1, 2].includes(result.status);
  const failure = crashed ? `tsc exited ${result.status}:\n${result.stderr}${result.stdout}`.trim() : undefined;
  return { errors, failure, ms: result.ms };
}

function generate(bin, repo, pkg, env) {
  const result = run(bin, ["generate", "--force", "--format", "json"], pkg, env);
  const barrels = {};
  for (const line of git(["status", "--porcelain", "--untracked-files=all"], repo).split("\n")) {
    const file = line.slice(3);
    if (!file || /(^|\/)(firkin\.toml|tsconfig\.corpus\.json)$/.test(file)) continue;
    barrels[file] = createHash("sha256").update(readFileSync(path.join(repo, file))).digest("hex");
  }
  let report;
  try {
    report = JSON.parse(result.stdout);
  } catch {
    report = { error: { message: (result.stderr || result.stdout).trim() } };
  }
  return { status: result.status, report, barrels, ms: result.ms };
}

function corpusRun(lib, bin) {
  const repo = checkout(lib);
  const pkg = reset(repo, lib);
  const baseline = tsc(pkg);
  const first = generate(bin, repo, pkg);
  reset(repo, lib);
  const second = generate(bin, repo, pkg, { ...process.env, RAYON_NUM_THREADS: "1" });
  const verify = run(bin, ["verify"], pkg);
  const after = tsc(pkg);

  const remaining = new Map();
  for (const line of baseline.errors) remaining.set(line, (remaining.get(line) ?? 0) + 1);
  const fresh = after.errors.filter((line) => {
    const left = remaining.get(line) ?? 0;
    if (left > 0) remaining.set(line, left - 1);
    return left === 0;
  });
  const expected = (lib.expected ?? []).map((rule) => ({ ...rule, lines: [] }));
  const added = fresh.filter((line) => {
    const rule = expected.find((candidate) => candidate.pattern.test(line));
    rule?.lines.push(line);
    return !rule;
  });

  const problems = [];
  for (const rule of expected.filter((candidate) => candidate.lines.length === 0)) {
    problems.push(`expected tsc error no longer occurs; remove its corpus entry: ${rule.pattern}`);
  }
  for (const gen of [first, second]) {
    if (gen.status !== 0) problems.push(`firkin generate exited ${gen.status}: ${gen.report.error?.message}`);
  }
  if (JSON.stringify(first.barrels) !== JSON.stringify(second.barrels)) {
    problems.push(`barrels differ between runs: ${JSON.stringify(first.barrels)} vs ${JSON.stringify(second.barrels)}`);
  }
  for (const check of [baseline, after]) if (check.failure) problems.push(check.failure);
  if (verify.status !== 0) {
    problems.push(`firkin verify exited ${verify.status} after generate:\n${verify.stdout}${verify.stderr}`);
  }
  const diagnostics = {};
  for (const d of second.report.diagnostics ?? []) diagnostics[d.code] = (diagnostics[d.code] ?? 0) + 1;

  return {
    name: lib.name,
    files: second.report.stats?.filesScanned ?? "-",
    exports: (second.report.entries ?? []).reduce((sum, entry) => sum + entry.exportCount, 0),
    firkinMs: first.ms,
    tscMs: after.ms,
    diagnostics,
    baseline: baseline.errors.length,
    added,
    explained: expected.filter((rule) => rule.lines.length > 0),
    problems,
    pkg,
  };
}

function main() {
  const args = process.argv.slice(2);
  let bin = path.join(ROOT, "target/release/firkin");
  const names = [];
  for (let i = 0; i < args.length; i += 1) {
    if (args[i] === "--bin") bin = path.resolve(args[(i += 1)]);
    else names.push(args[i]);
  }
  const unknown = names.filter((name) => !CORPUS.some((lib) => lib.name === name));
  if (unknown.length > 0) throw new Error(`unknown corpus library: ${unknown.join(", ")}`);
  if (!existsSync(bin)) throw new Error(`no firkin binary at ${bin}; run cargo build --release -p orin-firkin --bin firkin`);

  const results = CORPUS.filter((lib) => names.length === 0 || names.includes(lib.name)).map((lib) => {
    process.stderr.write(`corpus: ${lib.name}\n`);
    return corpusRun(lib, bin);
  });

  const row = (cells) => console.log(`| ${cells.join(" | ")} |`);
  const header = ["Library", "Files", "Exports", "firkin ms", "tsc ms", "firkin diagnostics", "tsc baseline"];
  row([...header, "tsc new", "tsc expected", "Problems"]);
  row(["---", "---:", "---:", "---:", "---:", "---", "---:", "---:", "---:", "---:"]);
  for (const r of results) {
    const diagnostics = Object.entries(r.diagnostics).map(([code, n]) => `${code} ${n}`).join(", ") || "none";
    const ms = [r.firkinMs, r.tscMs].map((value) => value.toFixed(0));
    const explained = r.explained.reduce((sum, rule) => sum + rule.lines.length, 0);
    row([r.name, r.files, r.exports, ...ms, diagnostics, r.baseline, r.added.length, explained, r.problems.length]);
  }
  for (const r of results.filter((r) => r.added.length > 0 || r.explained.length > 0 || r.problems.length > 0)) {
    console.log(`\n## ${r.name} (${r.pkg})`);
    for (const problem of r.problems) console.log(`- ${problem}`);
    for (const line of r.added) console.log(`- ${line}`);
    for (const rule of r.explained) {
      console.log(`- Expected: ${rule.reason}`);
      for (const line of rule.lines) console.log(`  - ${line}`);
    }
  }
}

main();
