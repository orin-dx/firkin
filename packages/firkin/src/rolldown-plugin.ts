import path from "node:path";
import { loadNativeBinding } from "./loader.ts";
import type {
  Diagnostic,
  FirkinOptions,
  GenerateResult,
  NativeBinding,
} from "./types.ts";

export type RolldownInput = string | string[] | Record<string, string>;

export interface RolldownInputOptions {
  input?: RolldownInput;
}

export interface RolldownBuildStartHook {
  order: "pre";
  handler(inputOptions?: RolldownInputOptions): void;
}

export interface RolldownPlugin {
  name: string;
  buildStart: RolldownBuildStartHook;
  watchChange(id: string): void;
}

export interface RolldownPluginRuntimeHooks {
  binding?: NativeBinding;
  stdout?: (line: string) => void;
  stderr?: (line: string) => void;
}

function normalizeEntries(input: RolldownInput | undefined): Record<string, string> | undefined {
  if (input === undefined) {
    return undefined;
  }
  if (typeof input === "string") {
    return { index: input };
  }
  if (Array.isArray(input)) {
    if (input.length === 0) {
      return undefined;
    }
    const normalized: Record<string, string> = {};
    for (let i = 0; i < input.length; i += 1) {
      const target = input[i];
      if (target !== undefined) {
        normalized[i === 0 ? "index" : `entry${i}`] = target;
      }
    }
    return normalized;
  }
  return { ...input };
}

function computeTerritories(
  rootDir: string,
  entries: Record<string, string> | undefined,
): string[] {
  if (entries === undefined) {
    return [];
  }
  const unique = new Set<string>();
  for (const entryPath of Object.values(entries)) {
    const absEntry = path.resolve(rootDir, entryPath);
    unique.add(path.dirname(absEntry));
  }
  return Array.from(unique);
}

function isInsideTerritory(
  filePath: string,
  territories: readonly string[],
  rootDir: string,
): boolean {
  const absFile = path.resolve(rootDir, filePath);
  for (const territory of territories) {
    const prefix = territory.endsWith(path.sep) ? territory : `${territory}${path.sep}`;
    if (absFile === territory || absFile.startsWith(prefix)) {
      return true;
    }
  }
  return false;
}

function collectDiagnostics(result: GenerateResult): Diagnostic[] {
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

function logGenerateResult(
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

export function firkinRolldownPlugin(
  options: FirkinOptions = {},
  hooks?: RolldownPluginRuntimeHooks,
): RolldownPlugin {
  const writeStdout =
    hooks?.stdout ??
    ((line: string): void => {
      process.stdout.write(`${line}\n`);
    });
  const writeStderr =
    hooks?.stderr ??
    ((line: string): void => {
      process.stderr.write(`${line}\n`);
    });

  let resolvedBinding: NativeBinding | undefined = hooks?.binding;
  const rootDir = path.resolve(options.cwd ?? process.cwd());
  let normalizedEntries: Record<string, string> | undefined = options.entries;
  let territories = computeTerritories(rootDir, normalizedEntries);
  let pending = true;

  function getBinding(): NativeBinding {
    if (resolvedBinding === undefined) {
      resolvedBinding = loadNativeBinding();
    }
    return resolvedBinding;
  }

  return {
    name: "firkin",

    buildStart: {
      order: "pre",
      handler(inputOptions?: RolldownInputOptions): void {
        normalizedEntries = options.entries ?? normalizeEntries(inputOptions?.input);
        territories = computeTerritories(rootDir, normalizedEntries);

        if (!pending) {
          return;
        }

        const snapshot = pending;
        pending = false;

        try {
          const callOptions: FirkinOptions = { ...options };
          if (callOptions.entries === undefined && normalizedEntries !== undefined) {
            callOptions.entries = normalizedEntries;
          }
          const result = getBinding().generate(callOptions);
          logGenerateResult(result, writeStdout, writeStderr);
        } catch (error) {
          pending = snapshot;
          throw error;
        }
      },
    },

    watchChange(id: string): void {
      if (territories.length === 0) {
        return;
      }
      if (isInsideTerritory(id, territories, rootDir)) {
        pending = true;
      }
    },
  };
}
