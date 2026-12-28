import path from "node:path";
import {
  createBundlerController,
  type BundlerRunMode,
  type BundlerRuntimeHooks,
} from "./controller.ts";
import { canonicalizeBestEffort, type BundlerEntryInput } from "./territory.ts";
import type { FirkinOptions, GenerateResult } from "./types.ts";

export type ViteLibEntry = BundlerEntryInput;

export interface ViteUserConfig {
  root?: string;
  build?: {
    lib?:
      | false
      | {
          entry?: ViteLibEntry;
        };
  };
}

export interface ViteResolvedConfig extends ViteUserConfig {
  command?: "build" | "serve";
}

export interface ViteModuleNode {
  id?: string | null;
  file?: string | null;
}

export interface ViteModuleGraph {
  getModulesByFile(file: string): Set<ViteModuleNode> | undefined;
  invalidateModule(mod: ViteModuleNode): void;
}

export interface ViteWatcher {
  on(event: string, listener: (file: string) => void): unknown;
}

export interface ViteDevServer {
  moduleGraph: ViteModuleGraph;
  watcher?: ViteWatcher;
}

export interface ViteHmrContext {
  file: string;
  server: ViteDevServer;
}

export interface VitePlugin {
  name: string;
  enforce: "pre";
  config(config: ViteUserConfig): void;
  configResolved(config: ViteResolvedConfig): void;
  configureServer(server: ViteDevServer): void;
  buildStart(): void;
  handleHotUpdate(ctx: ViteHmrContext): void;
}

export type VitePluginRuntimeHooks = BundlerRuntimeHooks;

function extractLibEntry(cfg: ViteUserConfig): ViteLibEntry | undefined {
  const libConfig = cfg.build?.lib;
  return libConfig && typeof libConfig === "object" ? libConfig.entry : undefined;
}

export function firkinPlugin(
  options: FirkinOptions = {},
  hooks?: VitePluginRuntimeHooks,
): VitePlugin {
  const controller = createBundlerController(options, hooks);
  let isServe = false;
  let server: ViteDevServer | undefined;

  function invalidateChangedBarrels(result: GenerateResult): void {
    if (server === undefined) {
      return;
    }
    const rootDir = controller.getRootDir();
    const rawRootDir = controller.getRawRootDir();
    for (const entry of result.entries) {
      if (!entry.changed) {
        continue;
      }
      const candidates = new Set<string>([
        path.resolve(rootDir, entry.file),
        canonicalizeBestEffort(path.resolve(rootDir, entry.file)),
        path.resolve(rawRootDir, entry.file),
        entry.file,
      ]);
      const invalidated = new Set<ViteModuleNode>();
      for (const candidate of candidates) {
        const modules = server.moduleGraph.getModulesByFile(candidate);
        if (modules === undefined) {
          continue;
        }
        for (const mod of modules) {
          if (!invalidated.has(mod)) {
            invalidated.add(mod);
            server.moduleGraph.invalidateModule(mod);
          }
        }
      }
    }
  }

  function runAndInvalidate(mode: BundlerRunMode): void {
    const result = controller.runGenerate(mode);
    invalidateChangedBarrels(result);
  }

  return {
    name: "firkin",
    enforce: "pre",

    config(userConfig: ViteUserConfig): void {
      controller.configure({
        root: userConfig.root,
        fallbackEntry: extractLibEntry(userConfig),
      });
    },

    configResolved(resolvedConfig: ViteResolvedConfig): void {
      isServe = resolvedConfig.command === "serve";
      controller.configure({
        root: resolvedConfig.root,
        fallbackEntry: extractLibEntry(resolvedConfig),
      });
    },

    configureServer(devServer: ViteDevServer): void {
      server = devServer;
      const onWatchEvent = (filePath: string): void => {
        if (!controller.isRelevantChange(filePath)) {
          return;
        }
        try {
          runAndInvalidate("serve");
        } catch (error) {
          const message = error instanceof Error ? error.message : String(error);
          controller.logError(message);
        }
      };
      devServer.watcher?.on("add", onWatchEvent);
      devServer.watcher?.on("unlink", onWatchEvent);
    },

    buildStart(): void {
      const mode: BundlerRunMode = isServe || server !== undefined ? "serve" : "build";
      runAndInvalidate(mode);
    },

    handleHotUpdate(ctx: ViteHmrContext): void {
      // Refresh server reference because some hosts invoke HMR without calling configureServer.
      server = ctx.server;
      if (!controller.isRelevantChange(ctx.file)) {
        return;
      }
      runAndInvalidate("serve");
    },
  };
}
