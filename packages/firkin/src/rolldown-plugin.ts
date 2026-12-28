import {
  createBundlerController,
  type BundlerRuntimeHooks,
} from "./controller.ts";
import type { BundlerEntryInput } from "./territory.ts";
import type { FirkinOptions } from "./types.ts";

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

export type RolldownPluginRuntimeHooks = BundlerRuntimeHooks;

export function firkinRolldownPlugin(
  options: FirkinOptions = {},
  hooks?: RolldownPluginRuntimeHooks,
): RolldownPlugin {
  const controller = createBundlerController(options, hooks);
  let pending = true;

  return {
    name: "firkin",

    buildStart: {
      order: "pre",
      handler(inputOptions?: RolldownInputOptions): void {
        controller.setFallbackEntries(inputOptions?.input);

        if (!pending) {
          return;
        }

        const snapshot = pending;
        pending = false;

        try {
          controller.runGenerate("build");
        } catch (error) {
          pending = snapshot;
          throw error;
        }
      },
    },

    watchChange(id: string): void {
      if (controller.isRelevantChange(id)) {
        pending = true;
      }
    },
  };
}
