import assert from "node:assert/strict";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { describe, it } from "node:test";
import { pathToFileURL } from "node:url";

import { rolldown } from "rolldown";
import { build as viteBuild, createServer as viteCreateServer } from "vite";

const USE_DIST = process.env.FIRKIN_TEST_DIST === "1";
const { firkinPlugin, firkinRolldownPlugin, firkinVitestPlugin } = await import(
  USE_DIST ? "../dist/index.js" : "../src/index.ts"
);

const require = createRequire(import.meta.url);
const DEFAULT_ADDON_PATH = "/tmp/firkin-native-test/firkin.node";

let cachedBinding;

function isNativeRequired() {
  if (process.env.FIRKIN_REQUIRE_NATIVE === "1") {
    return true;
  }
  const ci = process.env.CI;
  return ci !== undefined && ci !== "" && ci !== "0" && ci !== "false";
}

function resolveAddonPath() {
  const configured = process.env.FIRKIN_NATIVE_ADDON;
  if (configured !== undefined && configured !== "") {
    const resolved = path.resolve(configured);
    return existsSync(resolved) ? resolved : null;
  }
  return existsSync(DEFAULT_ADDON_PATH) ? DEFAULT_ADDON_PATH : null;
}

function loadBindingOrSkip(t) {
  if (cachedBinding !== undefined) {
    return cachedBinding;
  }

  const addonPath = resolveAddonPath();
  if (addonPath === null) {
    const expected = process.env.FIRKIN_NATIVE_ADDON || DEFAULT_ADDON_PATH;
    if (isNativeRequired()) {
      assert.fail(
        `Native .node addon is required (CI or FIRKIN_REQUIRE_NATIVE=1), but was not found at ${expected}. Set FIRKIN_NATIVE_ADDON to the built .node path.`,
      );
    }
    const reason = `SKIPPED bundlers-e2e: native .node addon not found at ${expected}; set FIRKIN_NATIVE_ADDON=<path> to run`;
    process.stderr.write(`${reason}\n`);
    t.skip(reason);
    return null;
  }

  cachedBinding = require(addonPath);
  return cachedBinding;
}

async function withTempProject(files, fn) {
  const dir = realpathSync(mkdtempSync(path.join(os.tmpdir(), "firkin-bundlers-e2e-")));
  try {
    for (const [relPath, content] of Object.entries(files)) {
      const fullPath = path.join(dir, relPath);
      mkdirSync(path.dirname(fullPath), { recursive: true });
      writeFileSync(fullPath, content, "utf8");
    }
    return await fn(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

async function waitForCondition(check, timeoutMs = 5000, intervalMs = 40) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (check()) {
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, intervalMs));
  }
  assert.fail(`Condition not met within ${timeoutMs}ms`);
}

describe("real Vite and Rolldown bundler E2E with native firkin addon", () => {
  it("real vite.build generates missing barrel before entry resolution and exports generated symbols", async (t) => {
    const binding = loadBindingOrSkip(t);
    if (binding === null) {
      return;
    }

    await withTempProject(
      {
        "package.json": `${JSON.stringify({ name: "vite-build-e2e", type: "module" }, null, 2)}\n`,
        "tsconfig.json": `${JSON.stringify(
          {
            compilerOptions: {
              module: "esnext",
              moduleResolution: "bundler",
            },
          },
          null,
          2,
        )}\n`,
        "src/alpha.ts": 'export const greet = (name: string): string => `hello ${name}`;\n',
        "src/beta.ts": "export const VERSION = 42;\nexport type WidgetId = string;\n",
      },
      async (cwd) => {
        const barrelPath = path.join(cwd, "src/index.ts");
        assert.equal(existsSync(barrelPath), false);

        const stdout = [];
        const stderr = [];

        await viteBuild({
          root: cwd,
          configFile: false,
          logLevel: "silent",
          build: {
            outDir: path.join(cwd, "dist"),
            emptyOutDir: true,
            lib: {
              entry: path.join(cwd, "src/index.ts"),
              formats: ["es"],
              fileName: "bundle",
            },
          },
          plugins: [
            firkinPlugin(
              { cwd, header: false },
              {
                binding,
                stdout: (line) => stdout.push(line),
                stderr: (line) => stderr.push(line),
              },
            ),
          ],
        });

        assert.equal(existsSync(barrelPath), true);
        assert.equal(
          readFileSync(barrelPath, "utf8"),
          [
            'export { greet } from "./alpha";',
            'export { VERSION } from "./beta";',
            'export type { WidgetId } from "./beta";',
            "",
          ].join("\n"),
        );
        assert.deepEqual(stderr, []);
        assert.deepEqual(stdout, ["firkin: updated src/index.ts (3 exports)"]);

        const bundleJs = path.join(cwd, "dist/bundle.js");
        assert.equal(existsSync(bundleJs), true, `expected Vite bundle at ${bundleJs}`);

        const imported = await import(`${pathToFileURL(bundleJs).href}?t=${Date.now()}`);
        assert.equal(imported.VERSION, 42);
        assert.equal(imported.greet("firkin"), "hello firkin");
      },
    );
  });

  it("real vite.build fails when cycles: 'error' detects a barrel self-import", async (t) => {
    const binding = loadBindingOrSkip(t);
    if (binding === null) {
      return;
    }

    await withTempProject(
      {
        "package.json": `${JSON.stringify({ name: "vite-cycle-e2e", type: "module" }, null, 2)}\n`,
        "src/cyclic.ts": [
          'import { Helper } from "./index";',
          "export const Cyclic = () => Helper;",
          "",
        ].join("\n"),
        "src/helper.ts": "export const Helper = 7;\n",
      },
      async (cwd) => {
        const stderr = [];
        await assert.rejects(
          () =>
            viteBuild({
              root: cwd,
              configFile: false,
              logLevel: "silent",
              build: {
                outDir: path.join(cwd, "dist"),
                lib: {
                  entry: "src/index.ts",
                  formats: ["es"],
                  fileName: "bundle",
                },
              },
              plugins: [
                firkinPlugin(
                  { cwd, cycles: "error" },
                  {
                    binding,
                    stdout: () => {},
                    stderr: (line) => stderr.push(line),
                  },
                ),
              ],
            }),
          (err) => {
            assert.match(err.message, /error diagnostic/i);
            assert.match(err.message, /cycle/i);
            return true;
          },
        );
        assert.equal(
          stderr.some((line) => line.includes("firkin: error")),
          true,
          `expected cycle error on stderr, got: ${JSON.stringify(stderr)}`,
        );
      },
    );
  });

  it("real vite.createServer updates barrel on watcher add, edit, and unlink without HMR loops", async (t) => {
    const binding = loadBindingOrSkip(t);
    if (binding === null) {
      return;
    }

    await withTempProject(
      {
        "package.json": `${JSON.stringify({ name: "vite-dev-e2e", type: "module" }, null, 2)}\n`,
        "src/initial.ts": "export const Initial = 1;\n",
      },
      async (cwd) => {
        const barrelPath = path.join(cwd, "src/index.ts");
        let generateCalls = 0;
        const spiedBinding = {
          ...binding,
          generateAsync(opts) {
            generateCalls += 1;
            return binding.generateAsync(opts);
          },
        };

        const server = await viteCreateServer({
          root: cwd,
          configFile: false,
          logLevel: "silent",
          optimizeDeps: { noDiscovery: true },
          server: {
            middlewareMode: true,
            watch: {
              usePolling: true,
              interval: 50,
            },
          },
          build: {
            lib: {
              entry: "src/index.ts",
              formats: ["es"],
            },
          },
          plugins: [
            firkinPlugin(
              { cwd, header: false },
              {
                binding: spiedBinding,
                stdout: () => {},
                stderr: () => {},
              },
            ),
          ],
        });

        try {
          // Trigger initial buildStart + load barrel into Vite's module graph.
          await server.pluginContainer.buildStart({});
          assert.equal(
            readFileSync(barrelPath, "utf8"),
            'export { Initial } from "./initial";\n',
          );
          await server.transformRequest("/src/index.ts");

          // Let chokidar finish initial registration before mutating files.
          await new Promise((resolve) => setTimeout(resolve, 150));

          // 1. Add a new source file -> watcher "add" updates barrel.
          const extraPath = path.join(cwd, "src/extra.ts");
          writeFileSync(extraPath, "export const Extra = 10;\n", "utf8");

          await waitForCondition(() =>
            readFileSync(barrelPath, "utf8").includes("Extra"),
          );
          assert.equal(
            readFileSync(barrelPath, "utf8"),
            [
              'export { Extra } from "./extra";',
              'export { Initial } from "./initial";',
              "",
            ].join("\n"),
          );

          // 2. Edit the source file -> handleHotUpdate updates barrel with new export.
          writeFileSync(
            extraPath,
            "export const Extra = 10;\nexport const ExtraTwo = 20;\n",
            "utf8",
          );

          await waitForCondition(() =>
            readFileSync(barrelPath, "utf8").includes("ExtraTwo"),
          );
          assert.equal(
            readFileSync(barrelPath, "utf8"),
            [
              'export { Extra, ExtraTwo } from "./extra";',
              'export { Initial } from "./initial";',
              "",
            ].join("\n"),
          );

          // 3. Delete the source file -> watcher "unlink" removes exports from barrel.
          unlinkSync(extraPath);

          await waitForCondition(
            () => !readFileSync(barrelPath, "utf8").includes("Extra"),
          );
          assert.equal(
            readFileSync(barrelPath, "utf8"),
            'export { Initial } from "./initial";\n',
          );

          // 4. Verify no HMR self-triggering loop: count stays stable over a quiet window.
          const callsAfterUnlink = generateCalls;
          await new Promise((resolve) => setTimeout(resolve, 250));
          assert.equal(
            generateCalls,
            callsAfterUnlink,
            `expected no extra generate() calls from barrel self-writes (was ${callsAfterUnlink}, now ${generateCalls})`,
          );
        } finally {
          await server.close();
        }
      },
    );
  });

  it("real vite.createServer at a workspace root rebuilds only the barrel of the member whose input changed", async (t) => {
    const binding = loadBindingOrSkip(t);
    if (binding === null) {
      return;
    }
    const member = (name) => ({
      [`packages/${name}/package.json`]: `${JSON.stringify({ name, type: "module", main: "dist/index.js" })}\n`,
      [`packages/${name}/tsconfig.json`]: "{}\n",
      [`packages/${name}/src/${name}.ts`]: `export const ${name.toUpperCase()} = 1;\n`,
    });

    await withTempProject(
      {
        "pnpm-workspace.yaml": 'packages:\n  - "packages/*"\n',
        "package.json": `${JSON.stringify({ name: "vite-workspace-e2e", private: true, type: "module" })}\n`,
        ...member("a"),
        ...member("b"),
      },
      async (cwd) => {
        const barrelA = path.join(cwd, "packages/a/src/index.ts");
        const barrelB = path.join(cwd, "packages/b/src/index.ts");
        const results = [];
        const spiedBinding = {
          ...binding,
          async generateAsync(opts) {
            const result = await binding.generateAsync(opts);
            results.push(result);
            return result;
          },
        };
        const server = await viteCreateServer({
          root: cwd,
          configFile: false,
          logLevel: "silent",
          optimizeDeps: { noDiscovery: true },
          server: { middlewareMode: true, watch: { usePolling: true, interval: 50 } },
          plugins: [
            firkinPlugin({ cwd, header: false }, { binding: spiedBinding, stdout: () => {}, stderr: () => {} }),
          ],
        });

        try {
          await server.pluginContainer.buildStart({});
          assert.equal(readFileSync(barrelA, "utf8"), 'export { A } from "./a";\n');
          assert.equal(readFileSync(barrelB, "utf8"), 'export { B } from "./b";\n');
          assert.equal(results.length, 1);
          const barrelBStat = statSync(barrelB);
          await new Promise((resolve) => setTimeout(resolve, 150));

          writeFileSync(path.join(cwd, "packages/a/src/a.ts"), "export const A = 1;\nexport const A2 = 2;\n", "utf8");
          await waitForCondition(() => readFileSync(barrelA, "utf8").includes("A2"));
          await waitForCondition(() => results.length >= 2);
          assert.equal(readFileSync(barrelA, "utf8"), 'export { A, A2 } from "./a";\n');

          const rebuild = results[1];
          assert.equal(rebuild.written, 1);
          assert.deepEqual(
            rebuild.entries.map((entry) => [entry.file, entry.changed]),
            [
              ["packages/a/src/index.ts", true],
              ["packages/b/src/index.ts", false],
            ],
          );
          assert.equal(readFileSync(barrelB, "utf8"), 'export { B } from "./b";\n');
          assert.equal(statSync(barrelB).mtimeMs, barrelBStat.mtimeMs);
        } finally {
          await server.close();
        }
      },
    );
  });

  it("real vite.createServer under VITEST loads only the member files a test imports from the barrel", async (t) => {
    const binding = loadBindingOrSkip(t);
    if (binding === null) {
      return;
    }

    await withTempProject(
      {
        "package.json": `${JSON.stringify({ name: "vitest-e2e", type: "module", sideEffects: false }, null, 2)}\n`,
        "src/a.ts": "export const a = 1;\nexport interface Shape { id: number }\n",
        "src/renamed.ts": "const inner = 41;\nexport { inner as answer };\n",
        "src/heavy.ts": "export const heavy = (() => { throw new Error('heavy.ts must not load'); })();\n",
        "test/a.test.ts":
          'import { a, type Shape } from "../src/index";\nimport { answer } from "../src/index";\n' +
          "const s: Shape = { id: a };\nexport const seen = [s.id, answer];\n",
      },
      async (cwd) => {
        const saved = process.env.VITEST;
        process.env.VITEST = "true";
        let plugins;
        try {
          plugins = firkinVitestPlugin({ cwd, header: false }, { binding, stdout: () => {}, stderr: () => {} });
        } finally {
          if (saved === undefined) {
            delete process.env.VITEST;
          } else {
            process.env.VITEST = saved;
          }
        }
        const server = await viteCreateServer({
          root: cwd,
          configFile: false,
          logLevel: "silent",
          optimizeDeps: { noDiscovery: true },
          server: { middlewareMode: true, watch: null },
          plugins,
        });
        try {
          await server.pluginContainer.buildStart({});
          const mod = await server.ssrLoadModule(path.join(cwd, "test/a.test.ts"));
          assert.deepEqual(mod.seen, [1, 41]);
          const loaded = [...server.moduleGraph.idToModuleMap.keys()].map((id) => path.relative(cwd, id)).sort();
          assert.deepEqual(loaded, ["src/a.ts", "src/renamed.ts", "test/a.test.ts"]);
        } finally {
          await server.close();
        }
      },
    );
  });

  it("real Vitest with fsModuleCache re-rewrites a test after an export moves or the sideEffects gate flips", async (t) => {
    const binding = loadBindingOrSkip(t);
    if (binding === null) {
      return;
    }
    const { startVitest } = await import("vitest/node");
    const manifest = (extra) => `${JSON.stringify({ name: "vitest-cache-e2e", type: "module", ...extra }, null, 2)}\n`;

    await withTempProject(
      {
        "package.json": manifest({ sideEffects: false }),
        "src/a.ts": "export const a = 1;\n",
        "src/renamed.ts": "const inner = 41;\nexport { inner as answer };\n",
        "src/marker.ts": "(globalThis as any).markerLoaded = true;\nexport const marker = 0;\n",
        // The test file never changes, so only the cache key generator can tell Vitest its rewrite is stale.
        "test/a.test.ts":
          'import { a, answer } from "../src/index";\n' +
          'test("barrel", () => {\n  expect([a, answer]).toEqual([1, 41]);\n' +
          '  expect((globalThis as any).markerLoaded ?? false).toBe(process.env.EXPECT_BARREL === "1");\n});\n',
      },
      async (cwd) => {
        const cacheDir = path.join(cwd, "node_modules", ".vitest-cache");
        // Each run builds fresh plugins and a fresh Vitest, as a new `vitest run` process would.
        const run = async (expectBarrel) => {
          const saved = { VITEST: process.env.VITEST, EXPECT_BARREL: process.env.EXPECT_BARREL };
          process.env.VITEST = "true";
          process.env.EXPECT_BARREL = expectBarrel ? "1" : "0";
          const exitCode = process.exitCode;
          try {
            const plugins = firkinVitestPlugin({ cwd, header: false }, { binding, stdout: () => {}, stderr: () => {} });
            const vitest = await startVitest(
              "test",
              [],
              { root: cwd, config: false, watch: false, globals: true, fsModuleCache: true, reporters: [] },
              { plugins, logLevel: "silent" },
            );
            try {
              const errors = vitest.state.getFiles().flatMap((file) => file.result?.errors ?? []);
              return { failed: vitest.state.getCountOfFailedTests(), errors: errors.map((err) => err.message) };
            } finally {
              await vitest.close();
            }
          } finally {
            process.exitCode = exitCode;
            for (const [key, value] of Object.entries(saved)) {
              if (value === undefined) {
                delete process.env[key];
              } else {
                process.env[key] = value;
              }
            }
          }
        };

        assert.deepEqual(await run(false), { failed: 0, errors: [] });
        assert.ok(existsSync(cacheDir), "fsModuleCache wrote no cache, so the runs below prove nothing");

        writeFileSync(path.join(cwd, "src/a.ts"), "export const other = 0;\n");
        writeFileSync(path.join(cwd, "src/a2.ts"), "export const a = 1;\n");
        assert.deepEqual(await run(false), { failed: 0, errors: [] });

        writeFileSync(path.join(cwd, "package.json"), manifest({}));
        assert.deepEqual(await run(true), { failed: 0, errors: [] });
      },
    );
  });

  it("real rolldown.rolldown generates missing barrel before resolution, exports symbols, and fails on cycles: 'error'", async (t) => {
    const binding = loadBindingOrSkip(t);
    if (binding === null) {
      return;
    }

    await withTempProject(
      {
        "package.json": `${JSON.stringify({ name: "rolldown-e2e", type: "module" }, null, 2)}\n`,
        "src/math.ts": "export const add = (a: number, b: number): number => a + b;\n",
        "src/constants.ts": 'export const LABEL = "firkin-rolldown";\n',
      },
      async (cwd) => {
        const barrelPath = path.join(cwd, "src/index.ts");
        assert.equal(existsSync(barrelPath), false);

        const stdout = [];
        const stderr = [];
        const bundle = await rolldown({
          cwd,
          input: "src/index.ts",
          plugins: [
            firkinRolldownPlugin(
              { cwd, header: false },
              {
                binding,
                stdout: (line) => stdout.push(line),
                stderr: (line) => stderr.push(line),
              },
            ),
          ],
        });

        try {
          const { output } = await bundle.generate({ format: "es" });

          assert.equal(existsSync(barrelPath), true);
          assert.equal(
            readFileSync(barrelPath, "utf8"),
            [
              'export { LABEL } from "./constants";',
              'export { add } from "./math";',
              "",
            ].join("\n"),
          );
          assert.deepEqual(stderr, []);
          assert.deepEqual(stdout, ["firkin: updated src/index.ts (2 exports)"]);

          const chunk = output.find((item) => item.type === "chunk");
          assert.ok(chunk !== undefined, "expected an output chunk from rolldown");
          assert.deepEqual([...chunk.exports].sort(), ["LABEL", "add"]);

          const outFile = path.join(cwd, "rolldown-out.mjs");
          writeFileSync(outFile, chunk.code, "utf8");
          const mod = await import(`${pathToFileURL(outFile).href}?t=${Date.now()}`);
          assert.equal(mod.LABEL, "firkin-rolldown");
          assert.equal(mod.add(2, 3), 5);
        } finally {
          await bundle.close();
        }
      },
    );

    // Also verify cycles: "error" fails a real rolldown build.
    await withTempProject(
      {
        "package.json": `${JSON.stringify({ name: "rolldown-cycle-e2e", type: "module" }, null, 2)}\n`,
        "src/bad.ts": 'import { ok } from "./index";\nexport const bad = () => ok;\n',
        "src/ok.ts": "export const ok = 1;\n",
      },
      async (cwd) => {
        const bundle = await rolldown({
          cwd,
          input: "src/index.ts",
          plugins: [
            firkinRolldownPlugin(
              { cwd, cycles: "error" },
              {
                binding,
                stdout: () => {},
                stderr: () => {},
              },
            ),
          ],
        });
        try {
          await assert.rejects(
            () => bundle.generate({ format: "es" }),
            (err) => {
              assert.match(err.message, /error diagnostic/i);
              assert.match(err.message, /cycle/i);
              return true;
            },
          );
        } finally {
          await bundle.close();
        }
      },
    );
  });
});
