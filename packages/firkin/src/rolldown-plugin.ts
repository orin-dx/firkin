import path from "node:path";
import { loadNativeBinding } from "./loader.ts";
import {
  computeEntryScope,
  isRelevantPluginChange,
  logGenerateResult,
  normalizeEntryMap,
  scopeFromGenerateResult,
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
  let fallbackEntries: Record<string, string> | undefined;
  let scope = computeEntryScope(rootDir, options.entries);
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
        fallbackEntries = options.entries === undefined ? normalizeEntryMap(inputOptions?.input) : undefined;
        if (scope.territories.length === 0) {
          scope = computeEntryScope(rootDir, options.entries ?? fallbackEntries);
        }

        if (!pending) {
          return;
        }

        const snapshot = pending;
        pending = false;

        try {
          const callOptions: FirkinOptions = { ...options };
          if (
            callOptions.entries === undefined &&
            callOptions.defaultEntries === undefined &&
            fallbackEntries !== undefined
          ) {
            callOptions.defaultEntries = fallbackEntries;
          }
          const result = getBinding().generate(callOptions);
          scope = scopeFromGenerateResult(
            rootDir,
            result,
            computeEntryScope(rootDir, options.entries ?? fallbackEntries),
          );
          logGenerateResult(result, writeStdout, writeStderr);
        } catch (error) {
          pending = snapshot;
          throw error;
        }
      },
    },

    watchChange(id: string): void {
      if (isRelevantPluginChange(id, scope, rootDir)) {
        pending = true;
      }
    },
  };
}
