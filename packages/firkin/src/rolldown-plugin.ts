import path from "node:path";
import { loadNativeBinding } from "./loader.ts";
import {
  computeEntryScope,
  isRelevantPluginChange,
  logGenerateResult,
  normalizeEntryMap,
  type BundlerEntryInput,
} from "./territory.ts";
import type { FirkinOptions, NativeBinding } from "./types.ts";

export type RolldownInput = BundlerEntryInput;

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
  let scope = computeEntryScope(rootDir, normalizedEntries);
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
        normalizedEntries = options.entries ?? normalizeEntryMap(inputOptions?.input);
        scope = computeEntryScope(rootDir, normalizedEntries);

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
      if (scope.territories.length === 0) {
        return;
      }
      if (isRelevantPluginChange(id, scope, rootDir)) {
        pending = true;
      }
    },
  };
}
