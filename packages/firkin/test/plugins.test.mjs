import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";

const USE_DIST = process.env.FIRKIN_TEST_DIST === "1";
const ENTRY_SPECIFIER = USE_DIST ? "../dist/index.js" : "../src/index.ts";
const {
  defineConfig,
  firkinPlugin,
  firkinRolldownPlugin,
  loadNativeBinding,
  resolveNativeBinaryPath,
  resolvePlatformPackage,
} = await import(ENTRY_SPECIFIER);

const PACKAGE_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const BIN_SCRIPT = path.join(PACKAGE_ROOT, "bin", "firkin.mjs");

function makeGenerateResult(overrides = {}) {
  return {
    root: "/project",
    inputs: [],
    unplannedRoots: [],
    memberParentDirs: [],
    workspaceMarkers: [],
    entries: [],
    written: 0,
    unchanged: 0,
    skippedFiles: {},
    omittedExports: {},
    diagnostics: [],
    stats: {
      filesScanned: 0,
      filesParsed: 0,
      cacheHits: 0,
      resolversCreated: 0,
    },
    ...overrides,
  };
}

function entry(file, changed = true, exportCount = 1) {
  return { name: path.basename(file, ".ts"), file, changed, exportCount, diagnostics: [] };
}

/**
 * A binding whose `generateAsync` calls `generateImpl` (sync result or throw) and resolves on the next macrotask,
 * or, with `{ manual: true }`, only when the test calls `release()`.
 */
function createMockBinding(generateImpl, { manual = false } = {}) {
  const calls = [];
  const waiting = [];
  const binding = {
    generate() {
      throw new Error("plugins must call generateAsync");
    },
    generateAsync(options) {
      calls.push(options);
      return new Promise((resolve, reject) => {
        const settle = () => {
          try {
            resolve(generateImpl ? generateImpl(options) : makeGenerateResult());
          } catch (error) {
            reject(error);
          }
        };
        if (manual) {
          waiting.push(settle);
        } else {
          setTimeout(settle, 0);
        }
      });
    },
    verify() {
      throw new Error("plugins never verify");
    },
    explain() {
      throw new Error("plugins never explain");
    },
    clearCache() {},
  };
  async function release() {
    const settle = waiting.shift();
    assert.ok(settle, "no generateAsync call is waiting");
    settle();
    await settled();
  }
  return { binding, calls, release, waiting };
}

/** Lets every pending promise callback and timer of zero delay run. */
async function settled() {
  for (let i = 0; i < 5; i += 1) {
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
}

function createMockServer(moduleMap = new Map(), { withWatcher = false } = {}) {
  const invalidated = [];
  const listeners = new Map();
  const server = {
    moduleGraph: {
      getModulesByFile(file) {
        return moduleMap.get(file);
      },
      invalidateModule(mod) {
        invalidated.push(mod);
      },
    },
  };
  if (withWatcher) {
    server.watcher = {
      on(event, listener) {
        const list = listeners.get(event) ?? [];
        list.push(listener);
        listeners.set(event, list);
        return server.watcher;
      },
    };
  }
  function emitWatch(event, file) {
    for (const listener of listeners.get(event) ?? []) {
      listener(file);
    }
  }
  return { server, invalidated, listeners, emitWatch };
}

const ROOT = "/workspace/pkg";
const at = (rel) => path.join(ROOT, rel);

/** The last result of a project with entry `src/index.ts` over `src/a.ts`, reaching `shared/b.ts` by `export *`. */
function resultWithInputs(overrides = {}) {
  return makeGenerateResult({
    root: ROOT,
    inputs: [
      at("firkin.toml"),
      at("package.json"),
      at("shared/b.ts"),
      at("src"),
      at("src/a.ts"),
      at("src/index.ts"),
      at("tsconfig.json"),
    ],
    entries: [entry("src/index.ts")],
    written: 1,
    ...overrides,
  });
}

/**
 * A manual mock binding over `resultWithInputs` whose barrel reports the export count `source.exports` had when the
 * call started, as a real run reports the sources it read, not any edit made while it runs.
 */
function createEditableBinding() {
  const source = { exports: 1 };
  const readAtStart = new Map();
  const mock = createMockBinding(
    (options) => resultWithInputs({ entries: [entry("src/index.ts", true, readAtStart.get(options))] }),
    { manual: true },
  );
  const generateAsync = mock.binding.generateAsync;
  mock.binding.generateAsync = (options) => {
    readAtStart.set(options, source.exports);
    return generateAsync(options);
  };
  return { ...mock, source };
}

describe("resolvePlatformPackage and loader", () => {
  it("resolves all four supported platform targets", () => {
    assert.equal(resolvePlatformPackage("darwin", "arm64"), "@orin-dx/firkin-darwin-arm64");
    assert.equal(resolvePlatformPackage("darwin", "x64"), "@orin-dx/firkin-darwin-x64");
    assert.equal(resolvePlatformPackage("linux", "arm64"), "@orin-dx/firkin-linux-arm64-gnu");
    assert.equal(resolvePlatformPackage("linux", "x64"), "@orin-dx/firkin-linux-x64-gnu");
  });

  it("throws a clear error naming unsupported platforms", () => {
    assert.throws(
      () => resolvePlatformPackage("win32", "x64"),
      (err) => {
        assert.match(err.message, /win32-x64/);
        assert.match(err.message, /darwin-arm64/);
        return true;
      },
    );
    assert.throws(
      () => resolvePlatformPackage("freebsd", "arm64"),
      /freebsd-arm64/,
    );
  });

  it("throws an actionable error naming the missing platform package when addon or binary is absent", () => {
    assert.throws(
      () => loadNativeBinding("linux", "x64"),
      (err) => {
        assert.match(err.message, /@orin-dx\/firkin-linux-x64-gnu/);
        assert.match(err.message, /npm install @orin-dx\/firkin-linux-x64-gnu/);
        return true;
      },
    );
    assert.throws(
      () => resolveNativeBinaryPath("darwin", "arm64"),
      (err) => {
        assert.match(err.message, /@orin-dx\/firkin-darwin-arm64/);
        assert.match(err.message, /npm install @orin-dx\/firkin-darwin-arm64/);
        return true;
      },
    );
  });

  it("defineConfig returns options unchanged", () => {
    const cfg = {
      typeFormat: "modifier",
      stripInternal: true,
      cycles: "error",
      entries: { index: "src/index.ts" },
    };
    assert.equal(defineConfig(cfg), cfg);
  });

  it("exposes subpath entry points matching the main entrypoint", async () => {
    const viteMod = await import(USE_DIST ? "../dist/vite-plugin.js" : "../src/vite-plugin.ts");
    const rolldownMod = await import(
      USE_DIST ? "../dist/rolldown-plugin.js" : "../src/rolldown-plugin.ts"
    );
    assert.equal(typeof viteMod.firkinPlugin, "function");
    assert.equal(typeof rolldownMod.firkinRolldownPlugin, "function");
  });
});

describe("bin/firkin.mjs launcher", () => {
  it("spawns FIRKIN_BIN, forwards arguments, and preserves exact exit codes", () => {
    const tmpDir = mkdtempSync(path.join(os.tmpdir(), "firkin-bin-test-"));
    try {
      const fakeBin = path.join(tmpDir, "fake-firkin.sh");
      writeFileSync(
        fakeBin,
        [
          "#!/bin/sh",
          'printf "args:%s\\n" "$*"',
          'if [ "$1" = "--exit" ]; then exit "$2"; fi',
          "exit 0",
        ].join("\n"),
        "utf8",
      );
      chmodSync(fakeBin, 0o755);

      const ok = spawnSync(process.execPath, [BIN_SCRIPT, "verify", "--format", "json"], {
        env: { ...process.env, FIRKIN_BIN: fakeBin },
        encoding: "utf8",
      });
      assert.equal(ok.status, 0);
      assert.equal(ok.stdout, "args:verify --format json\n");

      const fail = spawnSync(process.execPath, [BIN_SCRIPT, "--exit", "2"], {
        env: { ...process.env, FIRKIN_BIN: fakeBin },
        encoding: "utf8",
      });
      assert.equal(fail.status, 2);
      assert.equal(fail.stdout, "args:--exit 2\n");
    } finally {
      rmSync(tmpDir, { recursive: true, force: true });
    }
  });
});


describe("firkinPlugin (Vite)", () => {
  it("returns the expected plugin shape including configResolved", () => {
    const { binding } = createMockBinding();
    const plugin = firkinPlugin({}, { binding });
    assert.equal(plugin.name, "firkin");
    assert.equal(plugin.enforce, "pre");
    for (const hook of ["config", "configResolved", "configureServer", "buildStart", "handleHotUpdate"]) {
      assert.equal(typeof plugin[hook], "function", hook);
    }
  });

  it("normalizes string, array, record, and absent build.lib.entry as fallback defaultEntries", async () => {
    const cases = [
      ["src/index.ts", { index: "src/index.ts" }],
      [
        ["src/index.ts", "src/server.ts", "src/client.ts"],
        { index: "src/index.ts", entry1: "src/server.ts", entry2: "src/client.ts" },
      ],
      [
        { index: "src/index.ts", icons: "src/icons/index.ts" },
        { index: "src/index.ts", icons: "src/icons/index.ts" },
      ],
      [undefined, undefined],
    ];
    for (const [libEntry, expected] of cases) {
      const { binding, calls } = createMockBinding();
      const plugin = firkinPlugin({}, { binding, stdout: () => {} });
      plugin.config(libEntry === undefined ? {} : { build: { lib: { entry: libEntry } } });
      await plugin.buildStart();
      assert.equal(calls.length, 1);
      assert.equal(calls[0].entries, undefined);
      assert.deepEqual(calls[0].defaultEntries, expected);
    }
  });

  it("honors root and build.lib.entry supplied later via configResolved", async () => {
    const { binding, calls } = createMockBinding();
    const plugin = firkinPlugin({}, { binding });
    plugin.config({});
    plugin.configResolved({
      root: "/workspace/preset-lib",
      command: "build",
      build: { lib: { entry: "/workspace/preset-lib/src/public.ts" } },
    });
    await plugin.buildStart();

    assert.equal(calls.length, 1);
    assert.equal(calls[0].cwd, "/workspace/preset-lib");
    assert.deepEqual(calls[0].defaultEntries, { index: "src/public.ts" });
  });

  it("forwards plugin options verbatim and prefers explicit options.entries over build.lib.entry", async () => {
    const { binding, calls } = createMockBinding();
    const options = {
      cwd: "/repo/pkg",
      tsconfig: "tsconfig.build.json",
      typeFormat: "modifier",
      stripInternal: true,
      specifierExtension: "js",
      header: false,
      cycles: "error",
      exclude: ["**/*.stories.*"],
      skip: ["icons"],
      entries: { main: "src/main.ts" },
      entry: { main: { depth: "directory-modules", excludeDirs: ["internal"] } },
    };
    const plugin = firkinPlugin(options, { binding });
    plugin.config({ root: "/other/root", build: { lib: { entry: "src/ignored.ts" } } });
    await plugin.buildStart();

    assert.equal(calls.length, 1);
    assert.deepEqual(calls[0], options);
  });

  it("logs changed barrels and diagnostics by severity, rejects on error diagnostics in build mode, and stays alive in serve mode", async () => {
    const resultWithError = makeGenerateResult({
      entries: [entry("src/index.ts", true, 42), entry("src/server.ts", false, 5)],
      written: 1,
      unchanged: 1,
      diagnostics: [
        { level: "warn", code: "cycle.self-barrel", file: "src/components/Button.tsx", message: "imports its own barrel src/index.ts" },
        { level: "error", code: "parse.syntax-error", file: "src/broken.ts", message: "unexpected token" },
        { level: "info", code: "derived.extension", message: "using .js specifiers" },
      ],
    });

    {
      const stdout = [];
      const stderr = [];
      const { binding } = createMockBinding(() => resultWithError);
      const plugin = firkinPlugin(
        {},
        { binding, stdout: (line) => stdout.push(line), stderr: (line) => stderr.push(line) },
      );
      plugin.configResolved({ root: "/workspace/err-build", command: "build" });
      await assert.rejects(plugin.buildStart(), {
        message: "firkin failed with 1 error diagnostic: [parse.syntax-error] src/broken.ts: unexpected token",
      });
      assert.deepEqual(stdout, ["firkin: updated src/index.ts (42 exports)", "firkin: info using .js specifiers"]);
      assert.deepEqual(stderr, [
        "firkin: warn src/components/Button.tsx: imports its own barrel src/index.ts",
        "firkin: error src/broken.ts: unexpected token",
      ]);
    }

    {
      const stderr = [];
      const { binding, calls } = createMockBinding(() => resultWithError);
      const { server } = createMockServer(new Map(), { withWatcher: true });
      const plugin = firkinPlugin({}, { binding, stdout: () => {}, stderr: (line) => stderr.push(line) });
      plugin.configResolved({ root: "/workspace/err-serve", command: "serve" });
      plugin.configureServer(server);
      await plugin.buildStart();
      // Before any result has inputs, every change is relevant.
      await plugin.handleHotUpdate({ file: "/workspace/err-serve/src/broken.ts", server });
      assert.equal(calls.length, 1);
      assert.equal(stderr.filter((line) => line.startsWith("firkin: error")).length, 1);
    }

    {
      const stderr = [];
      const { binding } = createMockBinding(() => {
        throw new Error("[firkin::config::invalid_value] bad");
      });
      const plugin = firkinPlugin({}, { binding, stdout: () => {}, stderr: (line) => stderr.push(line) });
      plugin.configResolved({ command: "serve" });
      await plugin.buildStart();
      assert.deepEqual(stderr, ["firkin: error [firkin::config::invalid_value] bad"]);
    }

    {
      const { binding } = createMockBinding(() =>
        makeGenerateResult({
          diagnostics: [
            { level: "warn", code: "cycle.self-barrel", file: "src/a.ts", message: "self cycle" },
            { level: "info", code: "derived.extension", message: "auto" },
          ],
        }),
      );
      const plugin = firkinPlugin({}, { binding, stdout: () => {}, stderr: () => {} });
      plugin.configResolved({ command: "build" });
      await plugin.buildStart();
    }
  });

  it("regenerates only for inputs of the last result, and for creates and removes that may become inputs", async () => {
    const { binding, calls } = createMockBinding(() => resultWithInputs({ entries: [entry("src/index.ts", false)] }));
    const { server, emitWatch } = createMockServer(new Map(), { withWatcher: true });
    const plugin = firkinPlugin({ cwd: ROOT }, { binding, stdout: () => {}, stderr: () => {} });
    plugin.configureServer(server);
    await plugin.buildStart();
    assert.equal(calls.length, 1);

    const quiet = [
      // A content edit to a file the plan never read, even a TypeScript file beside the sources.
      ["change", "src/a.test.ts"],
      ["change", "src/untracked.ts"],
      ["change", "README.md"],
      ["change", "vite.config.ts"],
      // The barrel the run wrote, even though a peer plan lists it as an input.
      ["change", "src/index.ts"],
      ["add", "src/index.ts"],
      // Creates that cannot become inputs: non-TypeScript, declarations, dotfiles, and outside every input dir.
      ["add", "src/styles.css"],
      ["add", "src/types.d.ts"],
      ["add", "src/.tmp12345.ts"],
      ["add", "src/node_modules/pkg/index.ts"],
      ["add", "src/dist/out.ts"],
      ["add", "docs/guide.ts"],
      ["unlink", "other/gone.ts"],
      // A config file in a directory with no input at or below it.
      ["add", "../elsewhere/tsconfig.json"],
    ];
    for (const [kind, rel] of quiet) {
      if (kind === "change") {
        await plugin.handleHotUpdate({ file: at(rel), server });
      } else {
        emitWatch(kind, at(rel));
      }
      await settled();
      assert.equal(calls.length, 1, `${kind} ${rel} must not regenerate`);
    }

    const relevant = [
      ["change", "src/a.ts"],
      ["change", "shared/b.ts"],
      ["change", "tsconfig.json"],
      ["change", "firkin.toml"],
      ["change", "package.json"],
      ["add", "src/new.ts"],
      ["add", "src/deeper/new.tsx"],
      ["unlink", "src/a.ts"],
      ["unlink", "src/index.ts"],
      ["add", "src/tsconfig.json"],
      ["add", "firkin.toml"],
    ];
    for (const [kind, rel] of relevant) {
      const before = calls.length;
      if (kind === "change") {
        await plugin.handleHotUpdate({ file: at(rel), server });
      } else {
        emitWatch(kind, at(rel));
      }
      await settled();
      assert.equal(calls.length, before + 1, `${kind} ${rel} must regenerate`);
    }
  });

  it("at a workspace root, retries members that failed to plan and picks up new packages and marker edits", async () => {
    const ws = "/workspace/mono";
    const inWs = (rel) => path.join(ws, rel);
    const { binding, calls } = createMockBinding(() =>
      makeGenerateResult({
        root: ws,
        inputs: [inWs("packages/a/src"), inWs("packages/a/src/a.ts")],
        entries: [entry("packages/a/src/index.ts", false)],
        unplannedRoots: [inWs("packages/b")],
        memberParentDirs: [inWs("packages")],
        workspaceMarkers: [inWs("firkin.toml"), inWs("pnpm-workspace.yaml"), inWs("package.json")],
      }),
    );
    const { server, emitWatch } = createMockServer(new Map(), { withWatcher: true });
    const plugin = firkinPlugin({ cwd: ws }, { binding, stdout: () => {}, stderr: () => {} });
    plugin.configureServer(server);
    await plugin.buildStart();

    const fire = async (kind, rel) => {
      if (kind === "change") {
        await plugin.handleHotUpdate({ file: inWs(rel), server });
      } else {
        emitWatch(kind, inWs(rel));
      }
      await settled();
    };

    for (const [kind, rel] of [
      ["change", "packages/b/README.md"],
      ["change", "packages/c/src/c.ts"],
      ["add", "packages/c/src/c.ts"],
      ["add", "packages/c/notes.txt"],
      ["change", "tsconfig.base.json"],
    ]) {
      await fire(kind, rel);
      assert.equal(calls.length, 1, `${kind} ${rel} must not regenerate`);
    }
    for (const [kind, rel] of [
      ["change", "packages/b/firkin.toml"],
      ["change", "packages/b/src/b.ts"],
      ["add", "packages/c/package.json"],
      ["unlink", "packages/a/package.json"],
      ["change", "pnpm-workspace.yaml"],
      ["change", "firkin.toml"],
    ]) {
      const before = calls.length;
      await fire(kind, rel);
      assert.equal(calls.length, before + 1, `${kind} ${rel} must regenerate`);
    }
  });

  it("judges events that arrive during a run against that run's result, so the run's own writes are quiet", async () => {
    const { binding, calls, release } = createMockBinding(() => resultWithInputs(), { manual: true });
    const { server, emitWatch } = createMockServer(new Map(), { withWatcher: true });
    const plugin = firkinPlugin({ cwd: ROOT }, { binding, stdout: () => {}, stderr: () => {} });
    plugin.configureServer(server);

    // The first run's atomic write of its barrel: a dot temp file, then the barrel itself.
    const first = plugin.buildStart();
    emitWatch("add", at("src/.tmpAbC123"));
    emitWatch("unlink", at("src/.tmpAbC123"));
    emitWatch("add", at("src/index.ts"));
    const hot = plugin.handleHotUpdate({ file: at("src/index.ts"), server });
    await release();
    await first;
    await hot;
    assert.equal(calls.length, 1);

    // An edit to an input while a run reads it still earns the follow-up, and the HMR hook waits for it.
    emitWatch("add", at("src/new.ts"));
    assert.equal(calls.length, 2);
    let hotDone = false;
    const edit = plugin.handleHotUpdate({ file: at("src/a.ts"), server }).then(() => {
      hotDone = true;
    });
    await release();
    assert.equal(calls.length, 3);
    assert.equal(hotDone, false);
    await release();
    await edit;
    assert.equal(hotDone, true);
    assert.equal(calls.length, 3);
  });

  it("an edit during the first run, before any result exists, earns exactly one follow-up that reads the edit", async () => {
    const startFirstRun = () => {
      const mock = createEditableBinding();
      const stdout = [];
      const { server, emitWatch } = createMockServer(new Map(), { withWatcher: true });
      const plugin = firkinPlugin({ cwd: ROOT }, { binding: mock.binding, stdout: (line) => stdout.push(line) });
      plugin.configureServer(server);
      const first = plugin.buildStart();
      // The first run's atomic write of the barrel it plans: a dot temp file, then the barrel itself.
      emitWatch("add", at("src/.tmpAbC123"));
      emitWatch("add", at("src/index.ts"));
      const selfWrite = plugin.handleHotUpdate({ file: at("src/index.ts"), server });
      return { ...mock, stdout, server, plugin, first, selfWrite };
    };

    const quiet = startFirstRun();
    await quiet.release();
    await quiet.first;
    await quiet.selfWrite;
    assert.equal(quiet.calls.length, 1);
    assert.equal(quiet.waiting.length, 0);
    assert.deepEqual(quiet.stdout, ["firkin: updated src/index.ts (1 exports)"]);

    const edited = startFirstRun();
    edited.source.exports = 2;
    let hotDone = false;
    const edit = edited.plugin.handleHotUpdate({ file: at("src/a.ts"), server: edited.server }).then(() => {
      hotDone = true;
    });
    assert.equal(edited.calls.length, 1);
    await edited.release();
    assert.equal(edited.calls.length, 2);
    assert.equal(hotDone, false);
    await edited.release();
    await edited.first;
    await edited.selfWrite;
    await edit;
    assert.equal(hotDone, true);
    assert.equal(edited.calls.length, 2);
    assert.equal(edited.waiting.length, 0);
    assert.deepEqual(edited.stdout, [
      "firkin: updated src/index.ts (1 exports)",
      "firkin: updated src/index.ts (2 exports)",
    ]);
  });

  it("coalesces a burst of 500 events into at most two generates: the one in flight and one follow-up", async () => {
    const { binding, calls, release, waiting } = createMockBinding(() => resultWithInputs(), { manual: true });
    const { server, emitWatch } = createMockServer(new Map(), { withWatcher: true });
    const plugin = firkinPlugin({ cwd: ROOT }, { binding, stdout: () => {}, stderr: () => {} });
    plugin.configureServer(server);

    const first = plugin.buildStart();
    assert.equal(calls.length, 1);
    for (let i = 0; i < 500; i += 1) {
      emitWatch(i % 2 === 0 ? "add" : "unlink", at(`src/burst-${i}.ts`));
    }
    assert.equal(calls.length, 1);

    await release();
    assert.equal(calls.length, 2);
    assert.equal(waiting.length, 1);
    await release();
    await first;
    assert.equal(calls.length, 2);

    // Idle again: the next relevant event starts a new run straight away.
    emitWatch("add", at("src/after.ts"));
    assert.equal(calls.length, 3);
    await release();
  });

  it("invalidates only changed barrels, under the root the result names and the root Vite spells", async () => {
    const realRoot = realpathSync(mkdtempSync(path.join(os.tmpdir(), "firkin-vite-root-")));
    const linkRoot = `${realRoot}-link`;
    try {
      mkdirSync(path.join(realRoot, "src"));
      symlinkSync(realRoot, linkRoot);
      const changed = path.join(realRoot, "src/index.ts");
      const changedViaLink = path.join(linkRoot, "src/index.ts");
      const unchanged = path.join(realRoot, "src/server.ts");
      const mods = { real: { id: changed }, link: { id: changedViaLink }, unchanged: { id: unchanged } };
      const { binding } = createMockBinding(() =>
        makeGenerateResult({ root: realRoot, entries: [entry("src/index.ts"), entry("src/server.ts", false)] }),
      );
      const { server, invalidated } = createMockServer(
        new Map([
          [changed, new Set([mods.real])],
          [changedViaLink, new Set([mods.link])],
          [unchanged, new Set([mods.unchanged])],
        ]),
      );

      const plugin = firkinPlugin({}, { binding, stdout: () => {} });
      plugin.config({ root: linkRoot });
      plugin.configureServer(server);
      await plugin.buildStart();
      assert.deepEqual(invalidated, [mods.real, mods.link]);

      // HMR refreshes the server reference even when configureServer was skipped.
      const hmrMod = { id: `${changed}?v=2` };
      const { server: hmrServer, invalidated: hmrInvalidated } = createMockServer(new Map([[changed, new Set([hmrMod])]]));
      const hmrOnly = firkinPlugin({}, { binding, stdout: () => {} });
      hmrOnly.config({ root: realRoot });
      await hmrOnly.handleHotUpdate({ file: path.join(realRoot, "src/a.ts"), server: hmrServer });
      assert.deepEqual(hmrInvalidated, [hmrMod]);

      // Build mode with no server invalidates nothing and does not throw.
      const build = firkinPlugin({}, { binding, stdout: () => {} });
      build.configResolved({ root: realRoot, command: "build" });
      await build.buildStart();
    } finally {
      rmSync(linkRoot, { force: true });
      rmSync(realRoot, { recursive: true, force: true });
    }
  });

  it("matches an event spelled through a symlink against the canonical inputs", async () => {
    const realRoot = realpathSync(mkdtempSync(path.join(os.tmpdir(), "firkin-vite-canon-")));
    const linkRoot = `${realRoot}-link`;
    try {
      mkdirSync(path.join(realRoot, "src"));
      writeFileSync(path.join(realRoot, "src/a.ts"), "export const A = 1;\n");
      symlinkSync(realRoot, linkRoot);
      const { binding, calls } = createMockBinding(() =>
        makeGenerateResult({ root: realRoot, inputs: [path.join(realRoot, "src"), path.join(realRoot, "src/a.ts")] }),
      );
      const server = createMockServer().server;
      const plugin = firkinPlugin({ cwd: linkRoot }, { binding, stdout: () => {} });
      plugin.configureServer(server);
      await plugin.buildStart();
      await plugin.handleHotUpdate({ file: path.join(linkRoot, "src/a.ts"), server });
      assert.equal(calls.length, 2);
    } finally {
      rmSync(linkRoot, { force: true });
      rmSync(realRoot, { recursive: true, force: true });
    }
  });
});

describe("firkinRolldownPlugin (Rolldown)", () => {
  it("returns the expected plugin shape", () => {
    const { binding } = createMockBinding();
    const plugin = firkinRolldownPlugin({}, { binding });
    assert.equal(plugin.name, "firkin");
    assert.equal(plugin.buildStart.order, "pre");
    assert.equal(typeof plugin.buildStart.handler, "function");
    assert.equal(typeof plugin.watchChange, "function");
  });

  it("normalizes string, array, record, and absent input as fallback defaultEntries", async () => {
    const cases = [
      ["src/index.ts", { index: "src/index.ts" }],
      [["src/index.ts", "src/extra.ts"], { index: "src/index.ts", entry1: "src/extra.ts" }],
      [{ main: "src/main.ts", cli: "src/cli.ts" }, { main: "src/main.ts", cli: "src/cli.ts" }],
      [undefined, undefined],
    ];
    for (const [input, expected] of cases) {
      const { binding, calls } = createMockBinding();
      const plugin = firkinRolldownPlugin({}, { binding });
      await plugin.buildStart.handler(input === undefined ? {} : { input });
      assert.equal(calls[0].entries, undefined);
      assert.deepEqual(calls[0].defaultEntries, expected);
    }
  });

  it("runs on the first buildStart, then only after watchChange names an input or a create that may become one", async () => {
    const { binding, calls } = createMockBinding(() => resultWithInputs());
    const plugin = firkinRolldownPlugin({ cwd: ROOT }, { binding, stdout: () => {} });
    const build = () => plugin.buildStart.handler({ input: "src/index.ts" });

    await build();
    assert.equal(calls.length, 1);
    await build();
    assert.equal(calls.length, 1);

    plugin.watchChange(at("README.md"), { event: "update" });
    plugin.watchChange(at("vite.config.ts"), { event: "update" });
    plugin.watchChange(at("src/a.test.ts"), { event: "update" });
    plugin.watchChange(at("src/index.ts"), { event: "update" });
    plugin.watchChange(at("src/style.css"), { event: "create" });
    plugin.watchChange(at("docs/new.ts"), { event: "create" });
    await build();
    assert.equal(calls.length, 1);

    for (const [rel, event] of [
      ["src/a.ts", "update"],
      ["shared/b.ts", "update"],
      ["tsconfig.json", "update"],
      ["src/new.ts", "create"],
      ["src/a.ts", "delete"],
      ["src/new.ts", undefined],
    ]) {
      const before = calls.length;
      plugin.watchChange(at(rel), event === undefined ? undefined : { event });
      await build();
      assert.equal(calls.length, before + 1, `${event} ${rel}`);
    }
  });

  it("a watchChange during a build is judged against that build's result", async () => {
    let inputsNow = [at("src"), at("src/index.ts")];
    const { binding, calls, release } = createMockBinding(
      () => resultWithInputs({ inputs: inputsNow, entries: [entry("src/index.ts"), entry("lib/index.ts")] }),
      { manual: true },
    );
    const plugin = firkinRolldownPlugin({ cwd: ROOT }, { binding, stdout: () => {} });
    const build = () => plugin.buildStart.handler({});

    // The build writes a barrel it plans for the first time; the create is its own output, not a change.
    const first = build();
    plugin.watchChange(at("lib/index.ts"), { event: "create" });
    plugin.watchChange(at("lib/.tmpXyZ789"), { event: "create" });
    await release();
    await first;
    await build();
    assert.equal(calls.length, 1);

    // A file the build newly reads is an input of its result, so an edit during the build reruns at the next one.
    inputsNow = [at("src"), at("src/index.ts"), at("lib/extra.ts")];
    plugin.watchChange(at("src/a.ts"), { event: "create" });
    const second = build();
    plugin.watchChange(at("lib/extra.ts"), { event: "update" });
    await release();
    await second;
    const third = build();
    assert.equal(calls.length, 3);
    await release();
    await third;
  });

  it("an edit during the first build, before any result exists, reruns exactly once at the next buildStart", async () => {
    const startFirstBuild = () => {
      const mock = createEditableBinding();
      const stdout = [];
      const plugin = firkinRolldownPlugin({ cwd: ROOT }, { binding: mock.binding, stdout: (line) => stdout.push(line) });
      const build = () => plugin.buildStart.handler({});
      const first = build();
      // The first build's atomic write of the barrel it plans: a dot temp file, then the barrel itself.
      plugin.watchChange(at("src/.tmpXyZ789"), { event: "create" });
      plugin.watchChange(at("src/index.ts"), { event: "create" });
      return { ...mock, stdout, plugin, build, first };
    };

    const quiet = startFirstBuild();
    await quiet.release();
    await quiet.first;
    await quiet.build();
    assert.equal(quiet.calls.length, 1);
    assert.deepEqual(quiet.stdout, ["firkin: updated src/index.ts (1 exports)"]);

    const edited = startFirstBuild();
    edited.source.exports = 2;
    edited.plugin.watchChange(at("src/a.ts"), { event: "update" });
    await edited.release();
    await edited.first;
    assert.equal(edited.calls.length, 1);
    const second = edited.build();
    assert.equal(edited.calls.length, 2);
    await edited.release();
    await second;
    await edited.build();
    assert.equal(edited.calls.length, 2);
    assert.equal(edited.waiting.length, 0);
    assert.deepEqual(edited.stdout, [
      "firkin: updated src/index.ts (1 exports)",
      "firkin: updated src/index.ts (2 exports)",
    ]);
  });

  it("a burst of 500 watchChange events runs one generate at the next buildStart", async () => {
    const { binding, calls } = createMockBinding(() => resultWithInputs());
    const plugin = firkinRolldownPlugin({ cwd: ROOT }, { binding, stdout: () => {} });
    await plugin.buildStart.handler({});
    for (let i = 0; i < 500; i += 1) {
      plugin.watchChange(at("src/a.ts"), { event: "update" });
    }
    await plugin.buildStart.handler({});
    await plugin.buildStart.handler({});
    assert.equal(calls.length, 2);
  });

  it("restores the pending flag when generate rejects or returns error diagnostics so the next buildStart retries", async () => {
    let mode = "throw";
    const { binding, calls } = createMockBinding(() => {
      if (mode === "throw") {
        throw new Error("simulated native error");
      }
      if (mode === "error-diag") {
        return makeGenerateResult({
          diagnostics: [{ level: "error", code: "cycle.self-barrel", file: "src/bad.ts", message: "imports its own barrel src/index.ts" }],
        });
      }
      return makeGenerateResult({ entries: [entry("src/index.ts", true, 7)], written: 1 });
    });
    const stdout = [];
    const stderr = [];
    const plugin = firkinRolldownPlugin(
      { cwd: "/workspace/rolldown-retry" },
      { binding, stdout: (line) => stdout.push(line), stderr: (line) => stderr.push(line) },
    );

    await assert.rejects(plugin.buildStart.handler({ input: "src/index.ts" }), /simulated native error/);
    assert.equal(calls.length, 1);

    mode = "error-diag";
    await assert.rejects(plugin.buildStart.handler({ input: "src/index.ts" }), /cycle\.self-barrel/);
    assert.equal(calls.length, 2);
    assert.deepEqual(stderr, ["firkin: error src/bad.ts: imports its own barrel src/index.ts"]);

    mode = "ok";
    await plugin.buildStart.handler({ input: "src/index.ts" });
    assert.equal(calls.length, 3);
    assert.deepEqual(stdout, ["firkin: updated src/index.ts (7 exports)"]);

    await plugin.buildStart.handler({ input: "src/index.ts" });
    assert.equal(calls.length, 3);
  });

  it("forwards options verbatim and logs changed barrels and diagnostics by severity", async () => {
    const stdout = [];
    const stderr = [];
    const options = {
      cwd: "/repo/rolldown-opts",
      typeFormat: "declaration",
      stripInternal: false,
      cycles: "warn",
      entries: { index: "src/index.ts" },
    };
    const { binding, calls } = createMockBinding(() =>
      makeGenerateResult({
        entries: [entry("src/index.ts", true, 12)],
        written: 1,
        diagnostics: [
          { level: "warn", code: "star.unresolved", file: "src/a.ts", message: "cannot follow external star export" },
          { level: "info", code: "derived.strip", message: "stripInternal derived from tsconfig" },
        ],
      }),
    );
    const plugin = firkinRolldownPlugin(options, {
      binding,
      stdout: (line) => stdout.push(line),
      stderr: (line) => stderr.push(line),
    });
    await plugin.buildStart.handler({ input: "src/ignored.ts" });

    assert.equal(calls.length, 1);
    assert.deepEqual(calls[0], options);
    assert.deepEqual(stdout, [
      "firkin: updated src/index.ts (12 exports)",
      "firkin: info stripInternal derived from tsconfig",
    ]);
    assert.deepEqual(stderr, ["firkin: warn src/a.ts: cannot follow external star export"]);
  });
});
