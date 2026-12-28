import path from "node:path";
import { loadNativeBinding } from "./loader.ts";
import {
  canonicalizeBestEffort,
  collectDiagnostics,
  computeEntryScope,
  isRelevantPluginChange,
  logGenerateResult,
  normalizeEntryMap,
  scopeFromGenerateResult,
  type BundlerEntryInput,
  type EntryScope,
} from "./territory.ts";
import type { FirkinOptions, GenerateResult, NativeBinding } from "./types.ts";

export interface BundlerRuntimeHooks {
  binding?: NativeBinding;
  stdout?: (line: string) => void;
  stderr?: (line: string) => void;
}

export type BundlerRunMode = "build" | "serve";

export interface BundlerConfigUpdate {
  root?: string;
  fallbackEntry?: BundlerEntryInput;
}

export interface BundlerController {
  getRootDir(): string;
  getRawRootDir(): string;
  getScope(): EntryScope;
  configure(update: BundlerConfigUpdate): void;
  setFallbackEntries(entry: BundlerEntryInput | undefined): void;
  isRelevantChange(filePath: string): boolean;
  runGenerate(mode: BundlerRunMode): GenerateResult;
  logError(message: string): void;
}

function collectExplicitConfigFiles(rootDir: string, options: FirkinOptions): string[] {
  const files: string[] = [];
  if (options.config !== undefined && options.config.trim() !== "") {
    files.push(canonicalizeBestEffort(path.resolve(rootDir, options.config)));
  }
  if (options.tsconfig !== undefined && options.tsconfig.trim() !== "") {
    files.push(canonicalizeBestEffort(path.resolve(rootDir, options.tsconfig)));
  }
  return files;
}

export function failOnErrorDiagnostics(result: GenerateResult, mode: BundlerRunMode): void {
  if (mode !== "build") {
    return;
  }
  const errors = collectDiagnostics(result).filter((diag) => diag.level === "error");
  if (errors.length === 0) {
    return;
  }
  const summary = errors
    .map((diag) => {
      const location = diag.file !== undefined ? `${diag.file}: ` : "";
      return `[${diag.code}] ${location}${diag.message}`;
    })
    .join("; ");
  throw new Error(
    `firkin failed with ${errors.length} error diagnostic${errors.length === 1 ? "" : "s"}: ${summary}`,
  );
}

export function createBundlerController(
  options: FirkinOptions = {},
  hooks?: BundlerRuntimeHooks,
): BundlerController {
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
  let configRoot: string | undefined;
  let rawRootDir = path.resolve(options.cwd ?? process.cwd());
  let rootDir = canonicalizeBestEffort(rawRootDir);
  let fallbackEntries: Record<string, string> | undefined;
  let explicitConfigFiles = collectExplicitConfigFiles(rootDir, options);
  let scope: EntryScope = computeEntryScope(rootDir, options.entries, explicitConfigFiles);

  function getBinding(): NativeBinding {
    if (resolvedBinding === undefined) {
      resolvedBinding = loadNativeBinding();
    }
    return resolvedBinding;
  }

  return {
    getRootDir(): string {
      return rootDir;
    },

    getRawRootDir(): string {
      return rawRootDir;
    },

    getScope(): EntryScope {
      return scope;
    },

    configure(update: BundlerConfigUpdate): void {
      if (update.root !== undefined) {
        const resolvedRoot = path.resolve(update.root);
        configRoot = canonicalizeBestEffort(resolvedRoot);
        if (options.cwd === undefined) {
          rawRootDir = resolvedRoot;
          rootDir = configRoot;
          explicitConfigFiles = collectExplicitConfigFiles(rootDir, options);
        }
      }

      fallbackEntries =
        options.entries === undefined
          ? normalizeEntryMap(update.fallbackEntry, rootDir)
          : undefined;
      scope = computeEntryScope(rootDir, options.entries ?? fallbackEntries, explicitConfigFiles);
    },

    setFallbackEntries(entry: BundlerEntryInput | undefined): void {
      fallbackEntries =
        options.entries === undefined ? normalizeEntryMap(entry, rootDir) : undefined;
      if (scope.territories.length === 0) {
        scope = computeEntryScope(
          rootDir,
          options.entries ?? fallbackEntries,
          explicitConfigFiles,
        );
      }
    },

    isRelevantChange(filePath: string): boolean {
      return isRelevantPluginChange(filePath, scope, rootDir);
    },

    runGenerate(mode: BundlerRunMode): GenerateResult {
      const callOptions: FirkinOptions = { ...options };
      if (callOptions.cwd === undefined && configRoot !== undefined) {
        callOptions.cwd = configRoot;
      }
      if (
        callOptions.entries === undefined &&
        callOptions.defaultEntries === undefined &&
        fallbackEntries !== undefined
      ) {
        callOptions.defaultEntries = fallbackEntries;
      }

      const result = getBinding().generate(callOptions);
      const fallbackScope =
        scope.territories.length > 0
          ? scope
          : computeEntryScope(rootDir, options.entries ?? fallbackEntries, explicitConfigFiles);
      scope = scopeFromGenerateResult(rootDir, result, fallbackScope, explicitConfigFiles);
      logGenerateResult(result, writeStdout, writeStderr);
      failOnErrorDiagnostics(result, mode);
      return result;
    },

    logError(message: string): void {
      writeStderr(`firkin: error ${message}`);
    },
  };
}
