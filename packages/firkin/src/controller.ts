import path from "node:path";
import { loadNativeBinding } from "./loader.ts";
import { normalizeEntryMap, type BundlerEntryInput } from "./paths.ts";
import { InputIndex, type ChangeKind } from "./relevance.ts";
import type { Diagnostic, FirkinOptions, GenerateResult, NativeBinding } from "./types.ts";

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
  getRawRootDir(): string;
  configure(update: BundlerConfigUpdate): void;
  setFallbackEntries(entry: BundlerEntryInput | undefined): void;
  /** Whether a file event can change the barrels; every event is relevant before the first result. */
  isRelevantChange(filePath: string, kind: ChangeKind): boolean;
  /**
   * Runs generate, coalesced: while a run is in flight, further requests mark one follow-up run and share the
   * in-flight promise. In build mode a failure (a thrown error or an error diagnostic) rejects; in serve mode it is
   * logged and the promise resolves.
   */
  schedule(mode: BundlerRunMode): Promise<void>;
  logError(message: string): void;
}

function collectDiagnostics(result: GenerateResult): Diagnostic[] {
  if (result.diagnostics.length > 0) {
    return result.diagnostics;
  }
  return result.entries.flatMap((entry) => entry.diagnostics);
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
  onResult?: (result: GenerateResult) => void,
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
  let fallbackEntries: Record<string, string> | undefined;
  let inputs: InputIndex | undefined;
  let inFlight: Promise<void> | undefined;
  let queued: BundlerRunMode | undefined;

  function getBinding(): NativeBinding {
    if (resolvedBinding === undefined) {
      resolvedBinding = loadNativeBinding();
    }
    return resolvedBinding;
  }

  function setFallbackEntries(entry: BundlerEntryInput | undefined): void {
    fallbackEntries = options.entries === undefined ? normalizeEntryMap(entry, rawRootDir) : undefined;
  }

  function callOptions(): FirkinOptions {
    const call: FirkinOptions = { ...options };
    if (call.cwd === undefined && configRoot !== undefined) {
      call.cwd = configRoot;
    }
    if (call.entries === undefined && call.defaultEntries === undefined && fallbackEntries !== undefined) {
      call.defaultEntries = fallbackEntries;
    }
    return call;
  }

  function logError(message: string): void {
    writeStderr(`firkin: error ${message}`);
  }

  async function runOnce(mode: BundlerRunMode): Promise<void> {
    try {
      const result = await getBinding().generateAsync(callOptions());
      inputs = new InputIndex(result);
      logGenerateResult(result, writeStdout, writeStderr);
      onResult?.(result);
      failOnErrorDiagnostics(result, mode);
    } catch (error) {
      if (mode === "build") {
        throw error;
      }
      logError(error instanceof Error ? error.message : String(error));
    }
  }

  async function drain(first: BundlerRunMode): Promise<void> {
    try {
      let mode: BundlerRunMode | undefined = first;
      while (mode !== undefined) {
        queued = undefined;
        await runOnce(mode);
        mode = queued;
      }
    } finally {
      // Cleared in the same microtask that reads `queued` last, so no request can land between the two.
      inFlight = undefined;
      queued = undefined;
    }
  }

  return {
    getRawRootDir(): string {
      return rawRootDir;
    },

    configure(update: BundlerConfigUpdate): void {
      if (update.root !== undefined) {
        configRoot = path.resolve(update.root);
        if (options.cwd === undefined) {
          rawRootDir = configRoot;
        }
      }
      setFallbackEntries(update.fallbackEntry);
    },

    setFallbackEntries,

    isRelevantChange(filePath: string, kind: ChangeKind): boolean {
      return inputs === undefined || inputs.isRelevant(filePath, kind);
    },

    schedule(mode: BundlerRunMode): Promise<void> {
      if (inFlight !== undefined) {
        queued = queued === "build" ? queued : mode;
        return inFlight;
      }
      inFlight = drain(mode);
      return inFlight;
    },

    logError,
  };
}
