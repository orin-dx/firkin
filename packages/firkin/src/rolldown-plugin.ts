import {
  createBundlerController,
  type BundlerRuntimeHooks,
} from "./controller.ts";
import type { BundlerEntryInput } from "./paths.ts";
import type { ChangeKind } from "./relevance.ts";
import type { FirkinOptions } from "./types.ts";

export type RolldownInput = BundlerEntryInput;

export interface RolldownInputOptions {
  input?: RolldownInput;
}

export interface RolldownBuildStartHook {
  order: "pre";
  handler(inputOptions?: RolldownInputOptions): Promise<void>;
}

/** The second argument Rolldown passes to `watchChange`. */
export interface RolldownWatchChange {
  event: "create" | "update" | "delete";
}

export interface RolldownPlugin {
  name: string;
  buildStart: RolldownBuildStartHook;
  watchChange(id: string, change?: RolldownWatchChange): void;
}

export type RolldownPluginRuntimeHooks = BundlerRuntimeHooks;

function changeKind(change: RolldownWatchChange | undefined): ChangeKind {
  switch (change?.event) {
    case "update":
      return "change";
    case "delete":
      return "unlink";
    // With no event given, judge it as a create, the kind the most changes are relevant to.
    case "create":
    case undefined:
      return "add";
  }
}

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
      async handler(inputOptions?: RolldownInputOptions): Promise<void> {
        controller.setFallbackEntries(inputOptions?.input);
        if (!pending) {
          return;
        }
        pending = false;
        try {
          await controller.schedule("build");
        } catch (error) {
          pending = true;
          throw error;
        }
      },
    },

    watchChange(id: string, change?: RolldownWatchChange): void {
      void controller.fileChanged(id, changeKind(change), () => {
        pending = true;
      });
    },
  };
}
