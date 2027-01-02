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
  /**
   * Reports a file event and calls `onRelevant` if it can change the barrels. An event is judged against the last
   * result; one that arrives while a run is in flight waits for that run's result, as the run may be what wrote it.
   * Every event is relevant while there is no result. The promise settles once any run the event caused is done.
   */
  fileChanged(filePath: string, kind: ChangeKind, onRelevant: () => void): Promise<void>;
  /**
   * Runs generate, coalesced: while a run is in flight, further requests mark one follow-up run and share the
   * in-flight promise. In build mode a failure (a thrown error or an error diagnostic) rejects; in serve mode it is
   * logged and the promise resolves.
   */
  schedule(mode: BundlerRunMode): Promise<void>;
  logError(message: string): void;
}

interface HeldEvent {
  filePath: string;
  kind: ChangeKind;
  onRelevant: () => void;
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
  let heldEvents: HeldEvent[] = [];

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

  function isRelevant(filePath: string, kind: ChangeKind): boolean {
    return inputs === undefined || inputs.isRelevant(filePath, kind);
  }

  function releaseHeldEvents(): void {
    const events = heldEvents;
    heldEvents = [];
    for (const event of events) {
      if (isRelevant(event.filePath, event.kind)) {
        event.onRelevant();
      }
    }
  }

  async function drain(first: BundlerRunMode): Promise<void> {
    try {
      let mode: BundlerRunMode | undefined = first;
      while (mode !== undefined) {
        queued = undefined;
        await runOnce(mode);
        // Still in flight here, so an event that calls `schedule` queues the follow-up of this drain.
        releaseHeldEvents();
        mode = queued;
      }
    } finally {
      // Cleared in the same microtask that reads `queued` last, so no request can land between the two.
      inFlight = undefined;
      queued = undefined;
      // Only left over when a build-mode run threw; judged against the last result that did arrive.
      releaseHeldEvents();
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

    fileChanged(filePath: string, kind: ChangeKind, onRelevant: () => void): Promise<void> {
      if (inFlight !== undefined) {
        heldEvents.push({ filePath, kind, onRelevant });
        return inFlight;
      }
      if (isRelevant(filePath, kind)) {
        onRelevant();
      }
      return inFlight ?? Promise.resolve();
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
