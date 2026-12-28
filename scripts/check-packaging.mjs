#!/usr/bin/env node
// Verifies packaging invariants across @orin-dx/firkin and its platform packages.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const mainDir = path.join(root, "packages", "firkin");
const mainPkg = JSON.parse(readFileSync(path.join(mainDir, "package.json"), "utf8"));

assert.equal(mainPkg.name, "@orin-dx/firkin");
assert.equal(mainPkg.publishConfig?.access, "public", "main package must set publishConfig.access = public");
assert.equal(mainPkg.bin?.firkin, "./bin/firkin.mjs");
assert.equal(mainPkg.bin?.frk, "./bin/firkin.mjs");

const npmDir = path.join(mainDir, "npm");
const platformDirs = readdirSync(npmDir, { withFileTypes: true })
  .filter((entry) => entry.isDirectory())
  .map((entry) => entry.name)
  .sort();

const expectedOptionalDeps = {};
for (const plat of platformDirs) {
  const pkgPath = path.join(npmDir, plat, "package.json");
  const pkg = JSON.parse(readFileSync(pkgPath, "utf8"));
  const expectedName = `@orin-dx/firkin-${plat}`;
  const expectedNode = `firkin_napi.${plat}.node`;

  assert.equal(pkg.name, expectedName, `${pkgPath}: unexpected name`);
  assert.equal(pkg.version, mainPkg.version, `${pkgPath}: version must match @orin-dx/firkin`);
  assert.equal(pkg.publishConfig?.access, "public", `${pkgPath}: must set publishConfig.access = public`);
  assert.equal(pkg.main, expectedNode, `${pkgPath}: main must be ${expectedNode}`);
  assert.deepEqual(pkg.files, [expectedNode, "bin/firkin"], `${pkgPath}: files must include addon and bin/firkin`);

  if (plat.startsWith("linux-") && plat.endsWith("-gnu")) {
    assert.deepEqual(pkg.libc, ["glibc"], `${pkgPath}: linux gnu package must declare libc: ["glibc"]`);
  }
  expectedOptionalDeps[expectedName] = mainPkg.version;
}

assert.deepEqual(
  mainPkg.optionalDependencies,
  expectedOptionalDeps,
  "packages/firkin/package.json optionalDependencies must match packages/firkin/npm/*",
);

console.log(`ok: verified ${platformDirs.length} platform packages and @orin-dx/firkin packaging invariants`);
