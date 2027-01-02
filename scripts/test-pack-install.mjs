#!/usr/bin/env node
// End-to-end clean tarball packing and installation test for @orin-dx/firkin
// and its host platform package (@orin-dx/firkin-<platform>).
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SOURCE_PKG_DIR = path.join(REPO_ROOT, "packages", "firkin");

const PLATFORM_MAP = {
  "darwin-arm64": "darwin-arm64",
  "darwin-x64": "darwin-x64",
  "linux-arm64": "linux-arm64-gnu",
  "linux-x64": "linux-x64-gnu",
};

function parseArgs(argv) {
  let addon = process.env.FIRKIN_NATIVE_ADDON;
  let bin = process.env.FIRKIN_BIN;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--addon") {
      addon = argv[i + 1];
      i += 1;
    } else if (arg.startsWith("--addon=")) {
      addon = arg.slice("--addon=".length);
    } else if (arg === "--bin") {
      bin = argv[i + 1];
      i += 1;
    } else if (arg.startsWith("--bin=")) {
      bin = arg.slice("--bin=".length);
    } else if (arg === "--help" || arg === "-h") {
      console.log(
        "Usage: node scripts/test-pack-install.mjs --addon <path-to-.node> --bin <path-to-firkin-binary>",
      );
      process.exit(0);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }

  if (!addon) {
    throw new Error("Missing --addon <path-to-.node> (or FIRKIN_NATIVE_ADDON env var).");
  }
  if (!bin) {
    throw new Error("Missing --bin <path-to-firkin-binary> (or FIRKIN_BIN env var).");
  }

  const resolvedAddon = path.resolve(addon);
  const resolvedBin = path.resolve(bin);
  if (!existsSync(resolvedAddon)) {
    throw new Error(`Native addon not found at ${resolvedAddon}`);
  }
  if (!existsSync(resolvedBin)) {
    throw new Error(`Native firkin binary not found at ${resolvedBin}`);
  }

  return { addon: resolvedAddon, bin: resolvedBin };
}

function runChecked(command, args, { cwd, env }) {
  const result = spawnSync(command, args, {
    cwd,
    env,
    encoding: "utf8",
  });
  if (result.error) {
    throw new Error(`Failed to run "${command} ${args.join(" ")}": ${result.error.message}`);
  }
  if (result.status !== 0) {
    throw new Error(
      [
        `Command failed (exit ${result.status}): ${command} ${args.join(" ")}`,
        `cwd: ${cwd}`,
        result.stdout ? `stdout:\n${result.stdout}` : "",
        result.stderr ? `stderr:\n${result.stderr}` : "",
      ]
        .filter(Boolean)
        .join("\n"),
    );
  }
  return result;
}

function buildCleanEnv() {
  const env = { ...process.env };
  // Strip override env vars so production loader.ts and bin/firkin.mjs paths are exercised.
  delete env.FIRKIN_BIN;
  delete env.FIRKIN_NATIVE_ADDON;
  return env;
}

function main() {
  const { addon, bin } = parseArgs(process.argv.slice(2));

  const hostKey = `${process.platform}-${process.arch}`;
  const plat = PLATFORM_MAP[hostKey];
  if (!plat) {
    throw new Error(`Unsupported host platform "${hostKey}" for pack-install E2E.`);
  }
  const platPkgName = `@orin-dx/firkin-${plat}`;
  const addonFilename = `firkin_napi.${plat}.node`;

  if (!existsSync(path.join(SOURCE_PKG_DIR, "dist", "index.js"))) {
    throw new Error(
      `Missing ${path.join(SOURCE_PKG_DIR, "dist", "index.js")}. Run "pnpm --filter @orin-dx/firkin run build" first.`,
    );
  }

  const cleanEnv = buildCleanEnv();
  const tmpRoot = realpathSync(mkdtempSync(path.join(os.tmpdir(), "firkin-pack-e2e-")));

  try {
    const stageMainDir = path.join(tmpRoot, "stage", "firkin");
    const stagePlatDir = path.join(stageMainDir, "npm", plat);
    const tarballsDir = path.join(tmpRoot, "tarballs");
    mkdirSync(tarballsDir, { recursive: true });

    // Copy packages/firkin (excluding node_modules and test) into an isolated staging directory.
    cpSync(SOURCE_PKG_DIR, stageMainDir, {
      recursive: true,
      filter: (src) => {
        const base = path.basename(src);
        return base !== "node_modules" && base !== "test";
      },
    });

    // Place real host .node addon and native CLI binary into packages/firkin/npm/<plat>.
    const stagedAddon = path.join(stagePlatDir, addonFilename);
    const stagedBinDir = path.join(stagePlatDir, "bin");
    const stagedBin = path.join(stagedBinDir, "firkin");
    mkdirSync(stagedBinDir, { recursive: true });
    copyFileSync(addon, stagedAddon);
    chmodSync(stagedAddon, 0o755);
    copyFileSync(bin, stagedBin);
    chmodSync(stagedBin, 0o755);

    // Pack the platform package with `npm pack` (matching Callisto's `release pack-npm`, which uses
    // npm for platform packages so executable mode bits on bin/firkin are preserved; pnpm pack v11
    // normalizes non-`bin` files to 0644) and the main workspace package with `pnpm pack`.
    runChecked("npm", ["pack", "--pack-destination", tarballsDir], {
      cwd: stagePlatDir,
      env: cleanEnv,
    });
    runChecked("pnpm", ["pack", "--pack-destination", tarballsDir], {
      cwd: stageMainDir,
      env: cleanEnv,
    });

    const tarballs = readdirSync(tarballsDir).filter((name) => name.endsWith(".tgz")).sort();
    const platTarballName = tarballs.find((name) => name.includes(`-${plat}-`));
    const mainTarballName = tarballs.find((name) => name !== platTarballName);
    assert.ok(platTarballName, `Expected platform tarball in ${tarballsDir}, got: ${tarballs.join(", ")}`);
    assert.ok(mainTarballName, `Expected main tarball in ${tarballsDir}, got: ${tarballs.join(", ")}`);

    const platTarball = path.join(tarballsDir, platTarballName);
    const mainTarball = path.join(tarballsDir, mainTarballName);

    // 1. Clean consumer install WITH both tarballs (offline, no mocks, no env overrides).
    const consumerFullDir = path.join(tmpRoot, "consumer-full");
    mkdirSync(consumerFullDir, { recursive: true });
    writeFileSync(
      path.join(consumerFullDir, "package.json"),
      `${JSON.stringify(
        {
          name: "firkin-pack-consumer-full",
          private: true,
          type: "module",
          dependencies: {
            "@orin-dx/firkin": `file:${mainTarball}`,
            [platPkgName]: `file:${platTarball}`,
          },
          overrides: {
            [platPkgName]: `file:${platTarball}`,
          },
        },
        null,
        2,
      )}\n`,
      "utf8",
    );

    runChecked(
      "npm",
      ["install", "--offline", "--no-audit", "--no-fund", "--omit=optional"],
      { cwd: consumerFullDir, env: cleanEnv },
    );

    // 1a. Verify `npx firkin --version` and `npx frk --version`.
    const firkinVer = runChecked("npx", ["--no-install", "firkin", "--version"], {
      cwd: consumerFullDir,
      env: cleanEnv,
    });
    assert.match(firkinVer.stdout.trim(), /^firkin\s+\d+\.\d+\.\d+/);

    const frkVer = runChecked("npx", ["--no-install", "frk", "--version"], {
      cwd: consumerFullDir,
      env: cleanEnv,
    });
    assert.equal(frkVer.stdout.trim(), firkinVer.stdout.trim());

    // 1b. Verify `npx firkin` and `npx firkin verify` on a fresh fixture.
    const cliFixtureDir = path.join(consumerFullDir, "cli-fixture");
    mkdirSync(path.join(cliFixtureDir, "src"), { recursive: true });
    writeFileSync(
      path.join(cliFixtureDir, "src/hello.ts"),
      'export const hello = () => "world";\n',
      "utf8",
    );

    runChecked("npx", ["--no-install", "firkin"], {
      cwd: cliFixtureDir,
      env: cleanEnv,
    });
    assert.equal(
      readFileSync(path.join(cliFixtureDir, "src/index.ts"), "utf8"),
      '// Generated by firkin. Do not edit.\nexport { hello } from "./hello";\n',
    );

    runChecked("npx", ["--no-install", "firkin", "verify"], {
      cwd: cliFixtureDir,
      env: cleanEnv,
    });

    // 1c. Verify production loader.ts + firkinPlugin + subpath exports from installed @orin-dx/firkin.
    const apiFixtureDir = path.join(consumerFullDir, "api-fixture");
    mkdirSync(path.join(apiFixtureDir, "src"), { recursive: true });
    writeFileSync(path.join(apiFixtureDir, "src/api.ts"), "export const ApiValue = 123;\n", "utf8");

    const pluginFixtureDir = path.join(consumerFullDir, "plugin-fixture");
    mkdirSync(path.join(pluginFixtureDir, "src"), { recursive: true });
    writeFileSync(
      path.join(pluginFixtureDir, "src/widget.ts"),
      'export const Widget = () => "ok";\n',
      "utf8",
    );

    const verifyScript = path.join(consumerFullDir, "verify-api.mjs");
    writeFileSync(
      verifyScript,
      [
        'import assert from "node:assert/strict";',
        'import { readFileSync } from "node:fs";',
        'import path from "node:path";',
        'import { loadNativeBinding, firkinPlugin, resolveNativeBinaryPath } from "@orin-dx/firkin";',
        'import { firkinPlugin as vitePluginSubpath } from "@orin-dx/firkin/vite-plugin";',
        'import { firkinRolldownPlugin } from "@orin-dx/firkin/rolldown-plugin";',
        'import { firkinVitestPlugin } from "@orin-dx/firkin/vitest";',
        "",
        'assert.equal(typeof vitePluginSubpath, "function");',
        'assert.equal(typeof firkinRolldownPlugin, "function");',
        'assert.equal(typeof firkinVitestPlugin, "function");',
        `const expectedPkg = ${JSON.stringify(platPkgName)};`,
        "const binPath = resolveNativeBinaryPath();",
        "assert.ok(binPath.includes(expectedPkg), `expected binPath to come from ${expectedPkg}, got ${binPath}`);",
        "",
        "const binding = loadNativeBinding();",
        `const apiDir = ${JSON.stringify(apiFixtureDir)};`,
        "const gen = binding.generate({ cwd: apiDir, header: false });",
        "assert.equal(gen.written, 1);",
        "assert.equal(",
        '  readFileSync(path.join(apiDir, "src/index.ts"), "utf8"),',
        '  \'export { ApiValue } from "./api";\\n\',',
        ");",
        "const genAsync = await binding.generateAsync({ cwd: apiDir, header: false });",
        "assert.equal(genAsync.unchanged, 1);",
        "const ver = binding.verify({ cwd: apiDir, header: false });",
        "assert.equal(ver.inSync, true);",
        "",
        `const pluginDir = ${JSON.stringify(pluginFixtureDir)};`,
        "const plugin = firkinPlugin({ cwd: pluginDir, header: false });",
        'plugin.configResolved({ root: pluginDir, command: "build", build: { lib: { entry: "src/index.ts" } } });',
        "await plugin.buildStart();",
        "assert.equal(",
        '  readFileSync(path.join(pluginDir, "src/index.ts"), "utf8"),',
        '  \'export { Widget } from "./widget";\\n\',',
        ");",
        'console.log("ok: production loader.ts and plugins verified");',
        "",
      ].join("\n"),
      "utf8",
    );

    runChecked(process.execPath, [verifyScript], {
      cwd: consumerFullDir,
      env: cleanEnv,
    });

    // 2. Clean consumer install with ONLY the main tarball and --omit=optional.
    const consumerNoOptDir = path.join(tmpRoot, "consumer-no-optional");
    mkdirSync(consumerNoOptDir, { recursive: true });
    writeFileSync(
      path.join(consumerNoOptDir, "package.json"),
      `${JSON.stringify(
        {
          name: "firkin-pack-consumer-no-optional",
          private: true,
          type: "module",
        },
        null,
        2,
      )}\n`,
      "utf8",
    );

    runChecked(
      "npm",
      ["install", "--offline", "--no-audit", "--no-fund", "--omit=optional", mainTarball],
      { cwd: consumerNoOptDir, env: cleanEnv },
    );

    // 2a. CLI launcher produces actionable missing-platform-package error.
    const missingCli = spawnSync("npx", ["--no-install", "firkin", "--version"], {
      cwd: consumerNoOptDir,
      env: cleanEnv,
      encoding: "utf8",
    });
    assert.notEqual(missingCli.status, 0, "CLI must fail when platform package is omitted");
    assert.ok(
      missingCli.stderr.includes(platPkgName),
      `CLI stderr must name ${platPkgName}, got: ${missingCli.stderr}`,
    );
    assert.ok(
      missingCli.stderr.includes(`npm install ${platPkgName}`),
      `CLI stderr must include install hint for ${platPkgName}, got: ${missingCli.stderr}`,
    );

    // 2b. Plugin loader produces actionable missing-platform-package error.
    const verifyMissingScript = path.join(consumerNoOptDir, "verify-missing.mjs");
    writeFileSync(
      verifyMissingScript,
      [
        'import assert from "node:assert/strict";',
        'import { loadNativeBinding, firkinPlugin } from "@orin-dx/firkin";',
        `const expectedPkg = ${JSON.stringify(platPkgName)};`,
        "",
        "assert.throws(",
        "  () => loadNativeBinding(),",
        "  (err) => {",
        "    assert.ok(err.message.includes(expectedPkg), err.message);",
        "    assert.ok(err.message.includes(`npm install ${expectedPkg}`), err.message);",
        "    return true;",
        "  },",
        ");",
        "",
        "await assert.rejects(",
        "  firkinPlugin().buildStart(),",
        "  (err) => {",
        "    assert.ok(err.message.includes(expectedPkg), err.message);",
        "    assert.ok(err.message.includes(`npm install ${expectedPkg}`), err.message);",
        "    return true;",
        "  },",
        ");",
        'console.log("ok: missing platform package errors verified");',
        "",
      ].join("\n"),
      "utf8",
    );

    runChecked(process.execPath, [verifyMissingScript], {
      cwd: consumerNoOptDir,
      env: cleanEnv,
    });

    console.log(
      `ok: clean tarball pack-install E2E verified for @orin-dx/firkin + ${platPkgName}`,
    );
  } finally {
    rmSync(tmpRoot, { recursive: true, force: true });
  }
}

main();
