import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";

import {
  defineConfig,
  firkinPlugin,
  firkinRolldownPlugin,
  loadNativeBinding,
  resolveNativeBinaryPath,
  resolvePlatformPackage,
} from "../src/index.ts";

const PACKAGE_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const BIN_SCRIPT = path.join(PACKAGE_ROOT, "bin", "firkin.mjs");

function makeGenerateResult(overrides = {}) {
  return {
    entries: [],
    written: 0,
    unchanged: 0,
    skippedFiles: {},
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

function createMockBinding(generateImpl) {
  const calls = [];
  const binding = {
    generate(options) {
      calls.push(options);
      return generateImpl ? generateImpl(options) : makeGenerateResult();
    },
    verify() {
      return {
        inSync: true,
        entries: [],
        stale: 0,
        diagnostics: [],
        stats: { filesScanned: 0, filesParsed: 0, cacheHits: 0, resolversCreated: 0 },
      };
    },
    explain() {
      return {
        projectRoot: "/project",
        tsconfig: "tsconfig.json",
        tsconfigExtends: [],
        settings: [],
        entries: [],
        matchedFiles: 0,
        excludedFiles: {},
      };
    },
    clearCache() {},
  };
  return { binding, calls };
}

function createMockServer(moduleMap) {
  const invalidated = [];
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
  return { server, invalidated };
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
  it("returns the expected plugin shape", () => {
    const { binding } = createMockBinding();
    const plugin = firkinPlugin({}, { binding });
    assert.equal(plugin.name, "firkin");
    assert.equal(plugin.enforce, "pre");
    assert.equal(typeof plugin.config, "function");
    assert.equal(typeof plugin.configureServer, "function");
    assert.equal(typeof plugin.buildStart, "function");
    assert.equal(typeof plugin.handleHotUpdate, "function");
  });

  it("normalizes string, array, record, and absent build.lib.entry as fallback defaultEntries", () => {
    // string
    {
      const { binding, calls } = createMockBinding();
      const plugin = firkinPlugin({}, { binding });
      plugin.config({ build: { lib: { entry: "src/index.ts" } } });
      plugin.buildStart();
      assert.equal(calls[0]?.entries, undefined);
      assert.deepEqual(calls[0]?.defaultEntries, { index: "src/index.ts" });
    }

    // array
    {
      const { binding, calls } = createMockBinding();
      const plugin = firkinPlugin({}, { binding });
      plugin.config({
        build: { lib: { entry: ["src/index.ts", "src/server.ts", "src/client.ts"] } },
      });
      plugin.buildStart();
      assert.equal(calls[0]?.entries, undefined);
      assert.deepEqual(calls[0]?.defaultEntries, {
        index: "src/index.ts",
        entry1: "src/server.ts",
        entry2: "src/client.ts",
      });
    }

    // record
    {
      const { binding, calls } = createMockBinding();
      const plugin = firkinPlugin({}, { binding });
      plugin.config({
        build: { lib: { entry: { index: "src/index.ts", icons: "src/icons/index.ts" } } },
      });
      plugin.buildStart();
      assert.equal(calls[0]?.entries, undefined);
      assert.deepEqual(calls[0]?.defaultEntries, {
        index: "src/index.ts",
        icons: "src/icons/index.ts",
      });
    }

    // absent
    {
      const { binding, calls } = createMockBinding();
      const plugin = firkinPlugin({}, { binding });
      plugin.config({});
      plugin.buildStart();
      assert.equal(calls[0]?.entries, undefined);
      assert.equal(calls[0]?.defaultEntries, undefined);
    }
  });

  it("forwards plugin options verbatim and prefers explicit options.entries over build.lib.entry", () => {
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
    plugin.buildStart();

    assert.equal(calls.length, 1);
    assert.deepEqual(calls[0], options);
  });

  it("logs changed barrels to stdout and diagnostics by severity", () => {
    const stdout = [];
    const stderr = [];
    const { binding } = createMockBinding(() =>
      makeGenerateResult({
        entries: [
          {
            name: "index",
            file: "src/index.ts",
            changed: true,
            exportCount: 42,
            diagnostics: [],
          },
          {
            name: "server",
            file: "src/server.ts",
            changed: false,
            exportCount: 5,
            diagnostics: [],
          },
        ],
        written: 1,
        unchanged: 1,
        diagnostics: [
          {
            level: "warn",
            code: "cycle.self-barrel",
            file: "src/components/Button.tsx",
            message: "imports its own barrel src/index.ts",
          },
          {
            level: "error",
            code: "parse.syntax",
            file: "src/broken.ts",
            message: "unexpected token",
          },
          {
            level: "info",
            code: "derived.extension",
            message: "using .js specifiers",
          },
        ],
      }),
    );

    const plugin = firkinPlugin(
      {},
      {
        binding,
        stdout: (line) => stdout.push(line),
        stderr: (line) => stderr.push(line),
      },
    );
    plugin.buildStart();

    assert.deepEqual(stdout, [
      "firkin: updated src/index.ts (42 exports)",
      "firkin: info using .js specifiers",
    ]);
    assert.deepEqual(stderr, [
      "firkin: warn src/components/Button.tsx: imports its own barrel src/index.ts",
      "firkin: error src/broken.ts: unexpected token",
    ]);
  });

  it("enforces path-component territory boundaries and gates handleHotUpdate", () => {
    const root = "/workspace/pkg";
    const { binding, calls } = createMockBinding();
    const { server } = createMockServer(new Map());

    const plugin = firkinPlugin({ cwd: root }, { binding });
    plugin.config({ build: { lib: { entry: "src/foo/index.ts" } } });

    // Sibling prefix directory must NOT match src/foo
    plugin.handleHotUpdate({ file: path.join(root, "src/foobar/widget.ts"), server });
    assert.equal(calls.length, 0);

    // Unrelated root file must NOT match
    plugin.handleHotUpdate({ file: path.join(root, "vite.config.ts"), server });
    assert.equal(calls.length, 0);

    // File inside src/foo MUST match
    plugin.handleHotUpdate({ file: path.join(root, "src/foo/nested/button.ts"), server });
    assert.equal(calls.length, 1);
  });

  it("supports multi-entry territory triggers", () => {
    const root = "/workspace/pkg";
    const { binding, calls } = createMockBinding();
    const { server } = createMockServer(new Map());

    const plugin = firkinPlugin({ cwd: root }, { binding });
    plugin.config({
      build: {
        lib: {
          entry: {
            client: "src/client/index.ts",
            server: "src/server/index.ts",
          },
        },
      },
    });

    plugin.handleHotUpdate({ file: path.join(root, "src/shared/util.ts"), server });
    assert.equal(calls.length, 0);

    plugin.handleHotUpdate({ file: path.join(root, "src/client/App.tsx"), server });
    assert.equal(calls.length, 1);

    plugin.handleHotUpdate({ file: path.join(root, "src/server/handler.ts"), server });
    assert.equal(calls.length, 2);
  });

  it("handles build mode with no server and invalidates only changed barrels in dev mode", () => {
    const root = "/workspace/pkg";
    const changedBarrel = path.join(root, "src/index.ts");
    const unchangedBarrel = path.join(root, "src/server.ts");

    const { binding } = createMockBinding(() =>
      makeGenerateResult({
        entries: [
          { name: "index", file: "src/index.ts", changed: true, exportCount: 3, diagnostics: [] },
          { name: "server", file: "src/server.ts", changed: false, exportCount: 2, diagnostics: [] },
        ],
        written: 1,
        unchanged: 1,
      }),
    );

    // Build mode: no configureServer called, must not throw
    const buildPlugin = firkinPlugin({ cwd: root }, { binding, stdout: () => {}, stderr: () => {} });
    buildPlugin.config({ build: { lib: { entry: "src/index.ts" } } });
    assert.doesNotThrow(() => buildPlugin.buildStart());

    // Dev mode via configureServer
    const modA = { id: changedBarrel };
    const modB = { id: unchangedBarrel };
    const { server, invalidated } = createMockServer(
      new Map([
        [changedBarrel, new Set([modA])],
        [unchangedBarrel, new Set([modB])],
      ]),
    );

    const devPlugin = firkinPlugin({ cwd: root }, { binding, stdout: () => {}, stderr: () => {} });
    devPlugin.config({ build: { lib: { entry: "src/index.ts" } } });
    devPlugin.configureServer(server);
    devPlugin.buildStart();
    assert.deepEqual(invalidated, [modA]);

    // HMR refreshes server reference even when configureServer was skipped
    const modC = { id: `${changedBarrel}?v=2` };
    const { server: hmrServer, invalidated: hmrInvalidated } = createMockServer(
      new Map([[changedBarrel, new Set([modC])]]),
    );
    const hmrOnlyPlugin = firkinPlugin(
      { cwd: root },
      { binding, stdout: () => {}, stderr: () => {} },
    );
    hmrOnlyPlugin.config({ build: { lib: { entry: "src/index.ts" } } });
    hmrOnlyPlugin.handleHotUpdate({ file: path.join(root, "src/a.ts"), server: hmrServer });
    assert.deepEqual(hmrInvalidated, [modC]);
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

  it("normalizes string, array, record, and absent input as fallback defaultEntries", () => {
    {
      const { binding, calls } = createMockBinding();
      const plugin = firkinRolldownPlugin({}, { binding });
      plugin.buildStart.handler({ input: "src/index.ts" });
      assert.equal(calls[0]?.entries, undefined);
      assert.deepEqual(calls[0]?.defaultEntries, { index: "src/index.ts" });
    }
    {
      const { binding, calls } = createMockBinding();
      const plugin = firkinRolldownPlugin({}, { binding });
      plugin.buildStart.handler({ input: ["src/index.ts", "src/extra.ts"] });
      assert.equal(calls[0]?.entries, undefined);
      assert.deepEqual(calls[0]?.defaultEntries, { index: "src/index.ts", entry1: "src/extra.ts" });
    }
    {
      const { binding, calls } = createMockBinding();
      const plugin = firkinRolldownPlugin({}, { binding });
      plugin.buildStart.handler({ input: { main: "src/main.ts", cli: "src/cli.ts" } });
      assert.equal(calls[0]?.entries, undefined);
      assert.deepEqual(calls[0]?.defaultEntries, { main: "src/main.ts", cli: "src/cli.ts" });
    }
    {
      const { binding, calls } = createMockBinding();
      const plugin = firkinRolldownPlugin({}, { binding });
      plugin.buildStart.handler({});
      assert.equal(calls[0]?.entries, undefined);
      assert.equal(calls[0]?.defaultEntries, undefined);
    }
  });

  it("runs on first buildStart, skips when clean, and re-runs only after in-territory watchChange", () => {
    const root = "/workspace/rolldown-pkg";
    const { binding, calls } = createMockBinding();
    const plugin = firkinRolldownPlugin({ cwd: root }, { binding });

    // First build runs because pending starts true
    plugin.buildStart.handler({
      input: {
        foo: "src/foo/index.ts",
        bar: "src/bar/index.ts",
      },
    });
    assert.equal(calls.length, 1);

    // Second build with no changes is skipped
    plugin.buildStart.handler({
      input: {
        foo: "src/foo/index.ts",
        bar: "src/bar/index.ts",
      },
    });
    assert.equal(calls.length, 1);

    // Outside-territory and sibling-prefix changes do NOT set pending
    plugin.watchChange(path.join(root, "README.md"));
    plugin.watchChange(path.join(root, "vite.config.ts"));
    plugin.watchChange(path.join(root, "src/foobar/sneaky.ts"));
    plugin.buildStart.handler({
      input: {
        foo: "src/foo/index.ts",
        bar: "src/bar/index.ts",
      },
    });
    assert.equal(calls.length, 1);

    // In-territory change sets pending -> next buildStart runs
    plugin.watchChange(path.join(root, "src/bar/mod.ts"));
    plugin.buildStart.handler({
      input: {
        foo: "src/foo/index.ts",
        bar: "src/bar/index.ts",
      },
    });
    assert.equal(calls.length, 2);

    // Subsequent buildStart skips again
    plugin.buildStart.handler({
      input: {
        foo: "src/foo/index.ts",
        bar: "src/bar/index.ts",
      },
    });
    assert.equal(calls.length, 2);
  });

  it("restores pending flag when generate throws so the next buildStart retries", () => {
    const root = "/workspace/rolldown-retry";
    let shouldThrow = true;
    const { binding, calls } = createMockBinding(() => {
      if (shouldThrow) {
        throw new Error("simulated native error");
      }
      return makeGenerateResult({
        entries: [
          { name: "index", file: "src/index.ts", changed: true, exportCount: 7, diagnostics: [] },
        ],
        written: 1,
      });
    });

    const stdout = [];
    const plugin = firkinRolldownPlugin(
      { cwd: root },
      { binding, stdout: (line) => stdout.push(line), stderr: () => {} },
    );

    // First build throws
    assert.throws(
      () => plugin.buildStart.handler({ input: "src/index.ts" }),
      /simulated native error/,
    );
    assert.equal(calls.length, 1);

    // Next build retries WITHOUT any watchChange because pending was restored
    shouldThrow = false;
    plugin.buildStart.handler({ input: "src/index.ts" });
    assert.equal(calls.length, 2);
    assert.deepEqual(stdout, ["firkin: updated src/index.ts (7 exports)"]);

    // Now that it succeeded, another buildStart without watchChange skips
    plugin.buildStart.handler({ input: "src/index.ts" });
    assert.equal(calls.length, 2);
  });

  it("forwards options verbatim and logs changed barrels and diagnostics by severity", () => {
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
        entries: [
          { name: "index", file: "src/index.ts", changed: true, exportCount: 12, diagnostics: [] },
        ],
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
    plugin.buildStart.handler({ input: "src/ignored.ts" });

    assert.equal(calls.length, 1);
    assert.deepEqual(calls[0], options);
    assert.deepEqual(stdout, [
      "firkin: updated src/index.ts (12 exports)",
      "firkin: info stripInternal derived from tsconfig",
    ]);
    assert.deepEqual(stderr, [
      "firkin: warn src/a.ts: cannot follow external star export",
    ]);
  });

  it("ignores barrel self-edits and triggers on tsconfig, firkin.toml, and package.json changes", () => {
    const root = "/workspace/plugin-config-watch";
    const { binding, calls } = createMockBinding();
    const vite = firkinPlugin({ cwd: root }, { binding, stdout: () => {}, stderr: () => {} });
    vite.config({ root, build: { lib: { entry: "src/index.ts" } } });
    const fakeServer = { moduleGraph: { getModulesByFile: () => undefined, invalidateModule: () => {} } };

    // Barrel output itself must NOT trigger a self-loop in Vite HMR.
    vite.handleHotUpdate({ file: path.join(root, "src/index.ts"), server: fakeServer });
    assert.equal(calls.length, 0);

    // Config files at project root trigger regeneration.
    vite.handleHotUpdate({ file: path.join(root, "tsconfig.json"), server: fakeServer });
    vite.handleHotUpdate({ file: path.join(root, "firkin.toml"), server: fakeServer });
    vite.handleHotUpdate({ file: path.join(root, "package.json"), server: fakeServer });
    assert.equal(calls.length, 3);

    // Same contract in Rolldown watchChange.
    const rolldownCalls = [];
    const rolldown = firkinRolldownPlugin(
      { cwd: root },
      {
        binding: {
          ...binding,
          generate(opts) {
            rolldownCalls.push(opts);
            return makeGenerateResult();
          },
        },
        stdout: () => {},
        stderr: () => {},
      },
    );
    rolldown.buildStart.handler({ input: "src/index.ts" });
    assert.equal(rolldownCalls.length, 1);

    // Barrel output itself must NOT mark pending.
    rolldown.watchChange(path.join(root, "src/index.ts"));
    rolldown.buildStart.handler({ input: "src/index.ts" });
    assert.equal(rolldownCalls.length, 1);

    // Editing tsconfig.json marks pending and triggers regeneration on next buildStart.
    rolldown.watchChange(path.join(root, "tsconfig.json"));
    rolldown.buildStart.handler({ input: "src/index.ts" });
    assert.equal(rolldownCalls.length, 2);
  });

  it("populates watched territories from generate() results when bundler entry is omitted", () => {
    const root = "/workspace/from-toml";
    const { binding, calls } = createMockBinding(() =>
      makeGenerateResult({
        entries: [
          { name: "api", file: "src/api/index.ts", changed: true, exportCount: 1, diagnostics: [] },
        ],
        written: 1,
      }),
    );

    const fakeServer = { moduleGraph: { getModulesByFile: () => undefined, invalidateModule: () => {} } };
    const vite = firkinPlugin({ cwd: root }, { binding, stdout: () => {}, stderr: () => {} });
    vite.config({ root });
    vite.buildStart();
    assert.equal(calls.length, 1);

    // Barrel output itself is ignored, while source files in the resolved territory trigger HMR.
    vite.handleHotUpdate({ file: path.join(root, "src/api/index.ts"), server: fakeServer });
    assert.equal(calls.length, 1);
    vite.handleHotUpdate({ file: path.join(root, "src/api/client.ts"), server: fakeServer });
    assert.equal(calls.length, 2);

    const rdCalls = [];
    const rolldown = firkinRolldownPlugin(
      { cwd: root },
      {
        binding: {
          ...binding,
          generate(opts) {
            rdCalls.push(opts);
            return makeGenerateResult({
              entries: [
                { name: "api", file: "src/api/index.ts", changed: true, exportCount: 1, diagnostics: [] },
              ],
              written: 1,
            });
          },
        },
        stdout: () => {},
        stderr: () => {},
      },
    );
    rolldown.buildStart.handler({});
    assert.equal(rdCalls.length, 1);
    rolldown.watchChange(path.join(root, "src/api/index.ts"));
    rolldown.buildStart.handler({});
    assert.equal(rdCalls.length, 1);
    rolldown.watchChange(path.join(root, "src/api/client.ts"));
    rolldown.buildStart.handler({});
    assert.equal(rdCalls.length, 2);
  });
});
