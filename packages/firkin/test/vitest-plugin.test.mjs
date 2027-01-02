import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, it } from "node:test";
import { parseAst } from "vite";

const USE_DIST = process.env.FIRKIN_TEST_DIST === "1";
const { firkinVitestPlugin } = await import(USE_DIST ? "../dist/vitest-plugin.js" : "../src/vitest-plugin.ts");
const { firkinPlugin } = await import(USE_DIST ? "../dist/vite-plugin.js" : "../src/vite-plugin.ts");

const tempDirs = [];
after(() => {
  for (const dir of tempDirs) {
    rmSync(dir, { recursive: true, force: true });
  }
});

/** A package at a real temp dir whose `src/index.ts` barrel re-exports `exports` (name, kind, member file). */
function makePackage(exports, packageJson = { name: "pkg", type: "module", sideEffects: false }) {
  const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), "firkin-vitest-")));
  tempDirs.push(root);
  mkdirSync(path.join(root, "src"), { recursive: true });
  mkdirSync(path.join(root, "test"), { recursive: true });
  writeFileSync(path.join(root, "package.json"), JSON.stringify(packageJson));
  writeFileSync(path.join(root, "src", "index.ts"), "");
  const result = {
    root,
    inputs: [],
    unplannedRoots: [],
    memberParentDirs: [],
    workspaceMarkers: [],
    entries: [
      {
        name: "index",
        file: "src/index.ts",
        changed: false,
        exportCount: exports.length,
        exports: exports.map(([name, kind, file]) => ({ name, kind, file: path.join(root, "src", file) })),
        diagnostics: [],
      },
    ],
    written: 0,
    unchanged: 1,
    skippedFiles: {},
    omittedExports: {},
    diagnostics: [],
    stats: { filesScanned: 0, filesParsed: 0, cacheHits: 0, resolversCreated: 0 },
  };
  return { root, result };
}

const binding = (result) => ({
  generate: () => result,
  generateAsync: async () => result,
  verify() {
    throw new Error("plugins never verify");
  },
  explain() {
    throw new Error("plugins never explain");
  },
  clearCache() {},
});

const context = {
  parse: (code) => parseAst(code),
  resolve: async (source, importer) => ({ id: path.resolve(path.dirname(importer), source) }),
};

/** Runs the plugin pair under `VITEST` (or not), generates once, and returns a transform for test files. */
async function setup(exports, { packageJson, vitest = true, project } = {}) {
  const pkg = makePackage(exports, packageJson);
  const stdout = [];
  const stderr = [];
  const saved = process.env.VITEST;
  if (vitest) {
    process.env.VITEST = "true";
  } else {
    delete process.env.VITEST;
  }
  let plugins;
  try {
    plugins = firkinVitestPlugin(
      { cwd: pkg.root },
      { binding: binding(pkg.result), stdout: (l) => stdout.push(l), stderr: (l) => stderr.push(l) },
    );
  } finally {
    if (saved === undefined) {
      delete process.env.VITEST;
    } else {
      process.env.VITEST = saved;
    }
  }
  const [base, rewrite] = plugins;
  // Vitest calls `configureVitest`, and may ask for cache keys, before the base plugin's first generate.
  const generators = [];
  const cacheKey = (file) => generators.map((generate) => generate({ id: path.join(pkg.root, file), sourceCode: "" }));
  let keyBeforeGenerate;
  if (project !== undefined) {
    rewrite.configureVitest({ project: project(pkg.root), defineCacheKeyGenerator: (g) => generators.push(g) });
    keyBeforeGenerate = { test: cacheKey("test/a.test.ts"), source: cacheKey("src/a.ts") };
  }
  await base.buildStart();
  const transform = (code, file = "test/a.test.ts") => rewrite.transform.call(context, code, path.join(pkg.root, file));
  return { ...pkg, base, rewrite, transform, cacheKey, keyBeforeGenerate, stdout, stderr };
}

const src = (root, file) => JSON.stringify(path.join(root, "src", file));

/** A Vitest project whose `include` is `check/**\/*.check.ts` and whose setup files are `setupFiles` under the root. */
const checkProject =
  (setupFiles = []) =>
  (root) => ({
    config: { setupFiles: setupFiles.map((file) => path.join(root, file)) },
    matchesTestGlob: (id) => id.startsWith(path.join(root, "check")) && id.endsWith(".check.ts"),
  });

describe("firkinVitestPlugin", () => {
  it("returns the firkin Vite plugin unchanged in shape, then the import rewrite", async () => {
    const { base, rewrite } = await setup([]);
    assert.deepEqual(Object.keys(base).sort(), Object.keys(firkinPlugin()).sort());
    assert.equal(base.name, "firkin");
    assert.equal(rewrite.name, "firkin:vitest-imports");
  });

  it("rewrites named imports to the member files, grouped per file, keeping aliases and line numbers", async () => {
    const { root, transform, stdout } = await setup([
      ["a", "value", "a.ts"],
      ["b", "value", "a.ts"],
      ["c", "value", "c.ts"],
    ]);
    const out = await transform('import {\n  a,\n  b as bee,\n  c,\n} from "../src/index.ts";\nuse(a, bee, c);\n');
    assert.deepEqual(out, {
      code:
        `import { a, b as bee } from ${src(root, "a.ts")}; import { c } from ${src(root, "c.ts")};` +
        "\n\n\n\n\nuse(a, bee, c);\n",
      map: null,
    });
    assert.deepEqual(stdout, []);
  });

  it("imports a renamed re-export by the name the barrel and its member file export it under", async () => {
    // `renamed.ts` holds `const inner = 41; export { inner as answer }`: `answer` is importable there, `inner` is not.
    const { root, transform } = await setup([["answer", "value", "renamed.ts"]]);
    const out = await transform('import { answer as a } from "../src/index.ts";\n');
    assert.equal(out.code, `import { answer as a } from ${src(root, "renamed.ts")};\n`);
  });

  it("imports an `export * as ns` namespace from the member file that declares it", async () => {
    const { root, transform } = await setup([["math", "value", "ns.ts"]]);
    const out = await transform('import { math } from "../src/index.ts";\n');
    assert.equal(out.code, `import { math } from ${src(root, "ns.ts")};\n`);
  });

  it("keeps namespace and default imports of the barrel and counts them", async () => {
    const { transform, stdout } = await setup([["a", "value", "a.ts"]]);
    const code =
      'import * as all from "../src/index.ts";\nimport def from "../src/index.ts";\n' +
      'import { default as d } from "../src/index.ts";\n';
    assert.equal(await transform(code), null);
    assert.equal(stdout.length, 1);
    assert.match(stdout[0], /^firkin: kept 3 barrel imports in .*test\/a\.test\.ts \(namespace 1, default 2\)$/);
  });

  it("keeps an import that names a type-only export or a name the barrel does not export", async () => {
    const { transform, stdout } = await setup([
      ["a", "value", "a.ts"],
      ["Shape", "type", "types.ts"],
    ]);
    const code = 'import { a, Shape } from "../src/index.ts";\nimport { a as x, missing } from "../src/index.ts";\n';
    assert.equal(await transform(code), null);
    assert.equal(stdout.length, 1);
    assert.match(stdout[0], /\(type 1, unknown-name 1\)$/);
  });

  it("keeps every barrel import of a file that mocks the barrel", async () => {
    const { root, transform, stdout } = await setup([["a", "value", "a.ts"]]);
    const mocked = 'import { a } from "../src/index.ts";\nvi.mock("../src/index.ts", () => ({ a: 1 }));\n';
    assert.equal(await transform(mocked), null);
    assert.match(stdout[0], /\(mocked 1\)$/);
    const viaImport = 'import { a } from "../src/index.ts";\nvi.doMock(import("../src/index.ts"));\n';
    assert.equal(await transform(viaImport), null);
    const other = 'import { a } from "../src/index.ts";\nvi.mock("./helper.ts");\n';
    assert.equal((await transform(other)).code, `import { a } from ${src(root, "a.ts")};\nvi.mock("./helper.ts");\n`);
  });

  it("keeps imports of a barrel whose package does not declare sideEffects false, warning once", async () => {
    for (const packageJson of [{ name: "pkg" }, { name: "pkg", sideEffects: ["./src/register.ts"] }]) {
      const { transform, stderr, stdout } = await setup([["a", "value", "a.ts"]], { packageJson });
      assert.equal(await transform('import { a } from "../src/index.ts";\n'), null);
      assert.equal(await transform('import { a } from "../src/index.ts";\n', "test/b.test.ts"), null);
      assert.equal(stderr.length, 1);
      const warning = /^firkin: warn kept imports of .*src\/index\.ts: .*package\.json does not declare "sideEffects": false$/;
      assert.match(stderr[0], warning);
      assert.deepEqual(stdout, []);
    }
  });

  it("rewrites only test files under Vitest, so a module under test keeps the barrel a test may mock", async () => {
    const outside = await setup([["a", "value", "a.ts"]], { vitest: false });
    assert.equal(await outside.transform('import { a } from "../src/index.ts";\n'), null);

    const { root, transform, stdout } = await setup([["a", "value", "a.ts"]]);
    assert.equal(await transform('import { a } from "./index.ts";\n', "src/consumer.ts"), null);
    assert.equal(await transform('import { a } from "./index.ts";\n', "src/index.ts"), null);
    assert.equal(await transform('import { a } from "../src/index.ts";\n', "test/helper.ts"), null);
    assert.equal(await transform('import { a } from "../../src/index.ts";\n', "node_modules/x/y.test.js"), null);
    assert.deepEqual(stdout, []);
    for (const file of ["test/a.spec.tsx", "src/a.test.mts"]) {
      const spec = file.startsWith("src/") ? "./index.ts" : "../src/index.ts";
      assert.equal((await transform(`import { a } from "${spec}";\n`, file)).code, `import { a } from ${src(root, "a.ts")};\n`);
    }
  });

  it("keeps and counts bare imports and imports with attributes, wherever they sit", async () => {
    const { transform, stdout } = await setup([["a", "value", "a.ts"]]);
    const code =
      '// setup\nimport "../src/index.ts";\nimport {} from "../src/index.ts";\n' +
      'import { a } from "../src/index.ts" with { type: "javascript" };\nrun();\n';
    assert.equal(await transform(code), null);
    assert.equal(stdout.length, 1);
    assert.match(stdout[0], /\(bare 2, attributes 1\)$/);
  });

  it("keeps every barrel import of a file that mocks the barrel through an alias of vi", async () => {
    const { transform, stdout } = await setup([["a", "value", "a.ts"]]);
    const code =
      'import { vi as v } from "vitest";\nimport { a } from "../src/index.ts";\nv.mock("../src/index.ts");\n';
    assert.equal(await transform(code), null);
    assert.match(stdout[0], /\(mocked 1\)$/);
  });

  it("keeps a barrel in every test file when a setup file mocks it, under any callee name", async () => {
    const { root, transform, stdout } = await setup(
      [
        ["a", "value", "a.ts"],
        ["b", "value", "b.ts"],
      ],
      { project: checkProject(["setup.ts"]) },
    );
    writeFileSync(path.join(root, "setup.ts"), 'import { vi as v } from "vitest";\nv.mock("./src/index.ts");\n');
    assert.equal(await transform('import { a } from "../src/index.ts";\n', "check/a.check.ts"), null);
    assert.match(stdout[0], /check\/a\.check\.ts \(mocked 1\)$/);
  });

  it("rewrites the files the Vitest project's include and exclude select, not the default test names", async () => {
    const { root, transform } = await setup([["a", "value", "a.ts"]], { project: checkProject() });
    assert.equal(await transform('import { a } from "../src/index.ts";\n', "test/a.test.ts"), null);
    const out = await transform('import { a } from "../src/index.ts";\n', "check/a.check.ts");
    assert.equal(out.code, `import { a } from ${src(root, "a.ts")};\n`);
  });

  it("keys Vitest's module cache for test files by the export maps, sideEffects gates and setup files", async () => {
    const pkg = await setup([["a", "value", "a.ts"]], { project: checkProject(["setup.ts"]) });
    assert.deepEqual(pkg.keyBeforeGenerate, { test: [undefined], source: [undefined] });
    assert.deepEqual(pkg.cacheKey("src/a.ts"), [undefined]);
    const keys = [pkg.cacheKey("check/a.check.ts?v=1")[0]];
    assert.match(keys[0], /^[0-9a-f]{64}$/);
    assert.deepEqual(pkg.cacheKey("check/b.check.ts"), [keys[0]]);

    const regenerate = async () => {
      await pkg.base.buildStart();
      keys.push(pkg.cacheKey("check/a.check.ts")[0]);
    };
    pkg.result.entries[0].exports[0].file = path.join(pkg.root, "src", "a2.ts");
    await regenerate();
    writeFileSync(path.join(pkg.root, "package.json"), JSON.stringify({ name: "pkg" }));
    await regenerate();
    writeFileSync(path.join(pkg.root, "setup.ts"), 'vi.mock("./src/index.ts");\n');
    await regenerate();
    await regenerate();
    assert.equal(new Set(keys).size, 4);
    assert.equal(keys[3], keys[4]);
  });

  it("bails a test file out of Vitest's module cache until the barrels are generated", async () => {
    const everyFile = (root) => ({ ...checkProject()(root), matchesTestGlob: (id) => id.endsWith(".test.ts") });
    const pkg = await setup([["a", "value", "a.ts"]], { project: everyFile });
    assert.deepEqual(pkg.keyBeforeGenerate, { test: [false], source: [undefined] });
  });
});
