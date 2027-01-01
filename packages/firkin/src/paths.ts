import { realpathSync } from "node:fs";
import path from "node:path";

export type BundlerEntryInput = string | string[] | Record<string, string>;

/** `realpath` of the path, or of its nearest existing ancestor joined with the rest when it does not exist. */
export function canonicalizeBestEffort(targetPath: string): string {
  const abs = path.resolve(targetPath);
  try {
    return realpathSync(abs);
  } catch {
    // Walk up to the nearest existing ancestor when the path does not exist yet (or was just unlinked).
  }

  const tail: string[] = [];
  let current = abs;
  while (true) {
    const parent = path.dirname(current);
    if (parent === current) {
      return abs;
    }
    tail.push(path.basename(current));
    current = parent;
    try {
      const resolvedAncestor = realpathSync(current);
      tail.reverse();
      return path.join(resolvedAncestor, ...tail);
    } catch {
      // Continue climbing until an existing ancestor is found.
    }
  }
}

function normalizeEntryTarget(target: string, canonRoot: string | undefined): string {
  if (canonRoot === undefined || !path.isAbsolute(target)) {
    return target;
  }
  const canonTarget = canonicalizeBestEffort(target);
  const rel = path.relative(canonRoot, canonTarget);
  if (rel !== "" && !rel.startsWith("..") && !path.isAbsolute(rel)) {
    return rel;
  }
  return canonTarget;
}

/**
 * Turns a bundler entry (`build.lib.entry` or Rolldown `input`) into firkin's entry map: a string becomes `index`,
 * an array `index, entry1, entry2, ...`, a record passes through. Absolute targets under the root become relative.
 */
export function normalizeEntryMap(
  entry: BundlerEntryInput | undefined,
  rootDir?: string,
): Record<string, string> | undefined {
  if (entry === undefined) {
    return undefined;
  }
  const canonRoot = rootDir !== undefined ? canonicalizeBestEffort(rootDir) : undefined;
  if (typeof entry === "string") {
    return { index: normalizeEntryTarget(entry, canonRoot) };
  }
  if (Array.isArray(entry)) {
    if (entry.length === 0) {
      return undefined;
    }
    const normalized: Record<string, string> = {};
    for (let i = 0; i < entry.length; i += 1) {
      const target = entry[i];
      if (target !== undefined) {
        normalized[i === 0 ? "index" : `entry${i}`] = normalizeEntryTarget(target, canonRoot);
      }
    }
    return normalized;
  }
  const normalized: Record<string, string> = {};
  for (const [name, target] of Object.entries(entry)) {
    normalized[name] = normalizeEntryTarget(target, canonRoot);
  }
  return normalized;
}
