import path from "node:path";
import type { Diagnostic, GenerateResult } from "./types.ts";

export type BundlerEntryInput = string | string[] | Record<string, string>;

export interface EntryScope {
  readonly territories: readonly string[];
  readonly barrelOutputs: ReadonlySet<string>;
}

const DENIED_DIR_NAMES: ReadonlySet<string> = new Set([
  "node_modules",
  ".git",
  "dist",
  "build",
  "target",
]);

export function normalizeEntryMap(
  entry: BundlerEntryInput | undefined,
): Record<string, string> | undefined {
  if (entry === undefined) {
    return undefined;
  }
  if (typeof entry === "string") {
    return { index: entry };
  }
  if (Array.isArray(entry)) {
    if (entry.length === 0) {
      return undefined;
    }
    const normalized: Record<string, string> = {};
    for (let i = 0; i < entry.length; i += 1) {
      const target = entry[i];
      if (target !== undefined) {
        normalized[i === 0 ? "index" : `entry${i}`] = target;
      }
    }
    return normalized;
  }
  return { ...entry };
}

export function computeEntryScope(
  rootDir: string,
  entries: Record<string, string> | undefined,
): EntryScope {
  if (entries === undefined) {
    return { territories: [], barrelOutputs: new Set() };
  }
  const territories = new Set<string>();
  const barrelOutputs = new Set<string>();
  for (const entryPath of Object.values(entries)) {
    const absEntry = path.resolve(rootDir, entryPath);
    barrelOutputs.add(absEntry);
    territories.add(path.dirname(absEntry));
  }
  return { territories: Array.from(territories), barrelOutputs };
}

export function scopeFromGenerateResult(
  rootDir: string,
  result: GenerateResult,
  fallbackScope: EntryScope,
): EntryScope {
  if (result.entries.length === 0) {
    return fallbackScope;
  }
  const territories = new Set<string>();
  const barrelOutputs = new Set<string>();
  for (const entry of result.entries) {
    const absEntry = path.resolve(rootDir, entry.file);
    barrelOutputs.add(absEntry);
    territories.add(path.dirname(absEntry));
  }
  return { territories: Array.from(territories), barrelOutputs };
}

function isConfigFilename(baseName: string): boolean {
  if (baseName === "firkin.toml" || baseName === "package.json") {
    return true;
  }
  return baseName.startsWith("tsconfig") && baseName.endsWith(".json");
}

function hasDeniedSegment(relativePath: string): boolean {
  for (const segment of relativePath.split(path.sep)) {
    if (DENIED_DIR_NAMES.has(segment)) {
      return true;
    }
  }
  return false;
}

function isConfigInScope(
  absFile: string,
  rootDir: string,
  territories: readonly string[],
): boolean {
  const fileDir = path.dirname(absFile);
  const absRoot = path.resolve(rootDir);
  if (fileDir === absRoot) {
    return true;
  }
  // Accept config files in ancestor directories (e.g. monorepo root firkin.toml or shared tsconfig.base.json)
  // as well as inside any entry territory, while skipping node_modules and build directories.
  const relFromRoot = path.relative(absRoot, absFile);
  if (!relFromRoot.startsWith("..") && !path.isAbsolute(relFromRoot) && hasDeniedSegment(relFromRoot)) {
    return false;
  }
  const relRootFromFileDir = path.relative(fileDir, absRoot);
  if (relRootFromFileDir === "" || (!relRootFromFileDir.startsWith("..") && !path.isAbsolute(relRootFromFileDir))) {
    return true;
  }
  for (const territory of territories) {
    const rel = path.relative(territory, absFile);
    if (!rel.startsWith("..") && !path.isAbsolute(rel) && !hasDeniedSegment(rel)) {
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
  const absFile = path.resolve(rootDir, filePath);
  if (scope.barrelOutputs.has(absFile)) {
    return false;
  }

  const baseName = path.basename(absFile);
  if (isConfigFilename(baseName)) {
    return isConfigInScope(absFile, rootDir, scope.territories);
  }

  for (const territory of scope.territories) {
    const rel = path.relative(territory, absFile);
    if (rel !== "" && !rel.startsWith("..") && !path.isAbsolute(rel) && !hasDeniedSegment(rel)) {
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
