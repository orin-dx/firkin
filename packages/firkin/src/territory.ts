import { realpathSync } from "node:fs";
import path from "node:path";
import type { Diagnostic, GenerateResult } from "./types.ts";

export type BundlerEntryInput = string | string[] | Record<string, string>;

export interface EntryScope {
  readonly territories: readonly string[];
  readonly barrelOutputs: ReadonlySet<string>;
  readonly configFiles: ReadonlySet<string>;
}

export const DENIED_DIR_NAMES: ReadonlySet<string> = new Set([
  "node_modules",
  ".git",
  ".svn",
  ".hg",
  "dist",
  "build",
  "out",
  "target",
  ".cache",
  ".turbo",
  ".moon",
  ".next",
  ".nuxt",
  ".vite",
  "coverage",
]);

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

function canonicalizeConfigFiles(
  canonRoot: string,
  configFiles?: Iterable<string>,
): Set<string> {
  const resolved = new Set<string>();
  if (configFiles === undefined) {
    return resolved;
  }
  for (const file of configFiles) {
    if (file.trim() !== "") {
      resolved.add(canonicalizeBestEffort(path.resolve(canonRoot, file)));
    }
  }
  return resolved;
}

export function computeEntryScope(
  rootDir: string,
  entries: Record<string, string> | undefined,
  configFiles?: Iterable<string>,
): EntryScope {
  const canonRoot = canonicalizeBestEffort(rootDir);
  const resolvedConfigs = canonicalizeConfigFiles(canonRoot, configFiles);
  if (entries === undefined) {
    return { territories: [], barrelOutputs: new Set(), configFiles: resolvedConfigs };
  }
  const territories = new Set<string>();
  const barrelOutputs = new Set<string>();
  for (const entryPath of Object.values(entries)) {
    const absEntry = canonicalizeBestEffort(path.resolve(canonRoot, entryPath));
    barrelOutputs.add(absEntry);
    territories.add(path.dirname(absEntry));
  }
  return {
    territories: Array.from(territories),
    barrelOutputs,
    configFiles: resolvedConfigs,
  };
}

export function scopeFromGenerateResult(
  rootDir: string,
  result: GenerateResult,
  fallbackScope: EntryScope,
  configFiles?: Iterable<string>,
): EntryScope {
  const canonRoot = canonicalizeBestEffort(rootDir);
  const mergedConfigs = new Set<string>(fallbackScope.configFiles);
  for (const file of canonicalizeConfigFiles(canonRoot, configFiles)) {
    mergedConfigs.add(file);
  }

  if (result.entries.length === 0) {
    return {
      territories: fallbackScope.territories,
      barrelOutputs: fallbackScope.barrelOutputs,
      configFiles: mergedConfigs,
    };
  }
  const territories = new Set<string>();
  const barrelOutputs = new Set<string>();
  for (const entry of result.entries) {
    const absEntry = canonicalizeBestEffort(path.resolve(canonRoot, entry.file));
    barrelOutputs.add(absEntry);
    territories.add(path.dirname(absEntry));
  }
  return {
    territories: Array.from(territories),
    barrelOutputs,
    configFiles: mergedConfigs,
  };
}

function isConfigFilename(baseName: string): boolean {
  if (baseName === "firkin.toml" || baseName === "package.json") {
    return true;
  }
  const lower = baseName.toLowerCase();
  return lower.startsWith("tsconfig") && lower.endsWith(".json");
}

export function isRelevantTypeScriptSource(baseName: string): boolean {
  if (
    baseName === "" ||
    baseName.startsWith(".") ||
    baseName.endsWith("~") ||
    baseName.endsWith(".swp") ||
    baseName.endsWith(".swo") ||
    baseName.endsWith(".tmp")
  ) {
    return false;
  }
  const lower = baseName.toLowerCase();
  if (lower.endsWith(".d.ts") || lower.endsWith(".d.mts") || lower.endsWith(".d.cts")) {
    return false;
  }
  return (
    lower.endsWith(".ts") ||
    lower.endsWith(".tsx") ||
    lower.endsWith(".mts") ||
    lower.endsWith(".cts")
  );
}

function hasDeniedDirSegment(relativePath: string): boolean {
  const dirPart = path.dirname(relativePath);
  if (dirPart === "." || dirPart === "") {
    return false;
  }
  for (const segment of dirPart.split(/[\\/]/)) {
    if (DENIED_DIR_NAMES.has(segment)) {
      return true;
    }
  }
  return false;
}

function isConfigInScope(
  absFile: string,
  canonRoot: string,
  territories: readonly string[],
): boolean {
  const fileDir = path.dirname(absFile);
  if (fileDir === canonRoot) {
    return true;
  }
  // Accept config files in ancestor directories (e.g. monorepo root firkin.toml or shared tsconfig.base.json)
  // as well as inside any entry territory, while skipping denied directories.
  const relFromRoot = path.relative(canonRoot, absFile);
  if (
    !relFromRoot.startsWith("..") &&
    !path.isAbsolute(relFromRoot) &&
    hasDeniedDirSegment(relFromRoot)
  ) {
    return false;
  }
  const relRootFromFileDir = path.relative(fileDir, canonRoot);
  if (
    relRootFromFileDir === "" ||
    (!relRootFromFileDir.startsWith("..") && !path.isAbsolute(relRootFromFileDir))
  ) {
    return true;
  }
  for (const territory of territories) {
    const canonTerritory = canonicalizeBestEffort(territory);
    const rel = path.relative(canonTerritory, absFile);
    if (!rel.startsWith("..") && !path.isAbsolute(rel) && !hasDeniedDirSegment(rel)) {
      return true;
    }
  }
  return false;
}

export function isRelevantPluginChange(
  filePath: string,
  scope: EntryScope,
  rootDir: string,
): boolean {
  const canonRoot = canonicalizeBestEffort(rootDir);
  const absFile = canonicalizeBestEffort(path.resolve(canonRoot, filePath));
  if (scope.barrelOutputs.has(absFile)) {
    return false;
  }

  if (scope.configFiles.has(absFile)) {
    return true;
  }

  const baseName = path.basename(absFile);
  if (isConfigFilename(baseName)) {
    return isConfigInScope(absFile, canonRoot, scope.territories);
  }

  if (!isRelevantTypeScriptSource(baseName)) {
    return false;
  }

  for (const territory of scope.territories) {
    const canonTerritory = canonicalizeBestEffort(territory);
    const rel = path.relative(canonTerritory, absFile);
    if (
      rel !== "" &&
      !rel.startsWith("..") &&
      !path.isAbsolute(rel) &&
      !hasDeniedDirSegment(rel)
    ) {
      return true;
    }
  }
  return false;
}

export function collectDiagnostics(result: GenerateResult): Diagnostic[] {
  if (result.diagnostics.length > 0) {
    return result.diagnostics;
  }
  const collected: Diagnostic[] = [];
  for (const entry of result.entries) {
    for (const diag of entry.diagnostics) {
      collected.push(diag);
    }
  }
  return collected;
}

export function logGenerateResult(
  result: GenerateResult,
  stdout: (line: string) => void,
  stderr: (line: string) => void,
): void {
  for (const entry of result.entries) {
    if (entry.changed) {
      stdout(`firkin: updated ${entry.file} (${entry.exportCount} exports)`);
    }
  }

  for (const diag of collectDiagnostics(result)) {
    const location = diag.file !== undefined ? ` ${diag.file}:` : "";
    const line = `firkin: ${diag.level}${location} ${diag.message}`;
    if (diag.level === "info") {
      stdout(line);
    } else {
      stderr(line);
    }
  }
}
