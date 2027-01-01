import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import type { NativeBinding } from "./types.ts";

const PLATFORM_PACKAGES: Readonly<Record<string, string>> = {
  "darwin-arm64": "@orin-dx/firkin-darwin-arm64",
  "darwin-x64": "@orin-dx/firkin-darwin-x64",
  "linux-arm64": "@orin-dx/firkin-linux-arm64-gnu",
  "linux-x64": "@orin-dx/firkin-linux-x64-gnu",
};

const REQUIRED_EXPORTS: readonly (keyof NativeBinding)[] = [
  "generate",
  "generateAsync",
  "verify",
  "explain",
  "clearCache",
];

const requireFromHere = createRequire(import.meta.url);

export function resolvePlatformPackage(
  platform: string = process.platform,
  arch: string = process.arch,
): string {
  const key = `${platform}-${arch}`;
  const pkg = PLATFORM_PACKAGES[key];
  if (pkg === undefined) {
    const supported = Object.keys(PLATFORM_PACKAGES).join(", ");
    throw new Error(
      `Unsupported platform "${key}" for @orin-dx/firkin. Supported platforms: ${supported}.`,
    );
  }
  return pkg;
}

function isNativeBinding(candidate: unknown): candidate is NativeBinding {
  if (typeof candidate !== "object" || candidate === null) {
    return false;
  }
  const record = candidate as Record<string, unknown>;
  return REQUIRED_EXPORTS.every((name) => typeof record[name] === "function");
}

function findMissingExports(candidate: unknown): string[] {
  if (typeof candidate !== "object" || candidate === null) {
    return [...REQUIRED_EXPORTS];
  }
  const record = candidate as Record<string, unknown>;
  return REQUIRED_EXPORTS.filter((name) => typeof record[name] !== "function");
}

export function loadNativeBinding(
  platform: string = process.platform,
  arch: string = process.arch,
): NativeBinding {
  const pkg = resolvePlatformPackage(platform, arch);

  let loaded: unknown;
  try {
    loaded = requireFromHere(pkg);
  } catch (error) {
    throw new Error(
      `Failed to load native binding package "${pkg}". Install it for this platform (for example: npm install ${pkg}) and ensure optional dependencies are not disabled.`,
      { cause: error },
    );
  }

  if (!isNativeBinding(loaded)) {
    const missing = findMissingExports(loaded);
    throw new Error(
      `Native binding package "${pkg}" is missing required exports: ${missing.join(", ")}. Reinstall "${pkg}" to match your @orin-dx/firkin version.`,
    );
  }

  return loaded;
}

export function resolveNativeBinaryPath(
  platform: string = process.platform,
  arch: string = process.arch,
): string {
  const pkg = resolvePlatformPackage(platform, arch);

  try {
    return requireFromHere.resolve(`${pkg}/bin/firkin`);
  } catch (directError) {
    try {
      const pkgJsonPath = requireFromHere.resolve(`${pkg}/package.json`);
      const candidate = path.join(path.dirname(pkgJsonPath), "bin", "firkin");
      if (existsSync(candidate)) {
        return candidate;
      }
    } catch {
      // Fall through to unified actionable error below.
    }

    throw new Error(
      `Failed to locate native firkin binary in package "${pkg}". Install it for this platform (for example: npm install ${pkg}) and ensure optional dependencies are not disabled.`,
      { cause: directError },
    );
  }
}
