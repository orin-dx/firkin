#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";

async function loadResolveNativeBinaryPath() {
  const distUrl = new URL("../dist/index.js", import.meta.url);
  if (existsSync(distUrl)) {
    const mod = await import(distUrl.href);
    return mod.resolveNativeBinaryPath;
  }
  const srcUrl = new URL("../src/loader.ts", import.meta.url);
  const mod = await import(srcUrl.href);
  return mod.resolveNativeBinaryPath;
}

async function main() {
  let binPath = process.env.FIRKIN_BIN;
  if (!binPath) {
    const resolveNativeBinaryPath = await loadResolveNativeBinaryPath();
    binPath = resolveNativeBinaryPath();
  }

  const result = spawnSync(binPath, process.argv.slice(2), {
    stdio: "inherit",
  });

  if (result.error) {
    process.stderr.write(`firkin: failed to launch native binary "${binPath}": ${result.error.message}\n`);
    process.exit(1);
  }

  if (result.signal !== null) {
    process.kill(process.pid, result.signal);
    return;
  }

  process.exit(result.status ?? 1);
}

main().catch((error) => {
  const message = error instanceof Error ? error.message : String(error);
  process.stderr.write(`firkin: ${message}\n`);
  process.exit(1);
});
