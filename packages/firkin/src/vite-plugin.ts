import path from "node:path";
import {
  createBundlerController,
  type BundlerRunMode,
  type BundlerRuntimeHooks,
} from "./controller.ts";
import { canonicalizeBestEffort, type BundlerEntryInput } from "./paths.ts";
import type { ChangeKind } from "./relevance.ts";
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
  buildStart(): Promise<void>;
  handleHotUpdate(ctx: ViteHmrContext): Promise<void>;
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
  let isServe = false;
  let server: ViteDevServer | undefined;

  function invalidateChangedBarrels(result: GenerateResult): void {
    if (server === undefined) {
      return;
    }
    const rawRootDir = controller.getRawRootDir();
    const canonRawRoot = canonicalizeBestEffort(rawRootDir);
    for (const entry of result.entries) {
      if (!entry.changed) {
        continue;
      }
      const barrel = path.resolve(result.root, entry.file);
      const candidates = new Set<string>([barrel]);
      const underRawRoot = path.relative(canonRawRoot, barrel);
      if (!underRawRoot.startsWith("..") && !path.isAbsolute(underRawRoot)) {
        // The module graph keys files as Vite spells them, which may go through a symlinked root.
        candidates.add(path.join(rawRootDir, underRawRoot));
      }
      const invalidated = new Set<ViteModuleNode>();
      for (const candidate of candidates) {
        for (const mod of server.moduleGraph.getModulesByFile(candidate) ?? []) {
          if (!invalidated.has(mod)) {
            invalidated.add(mod);
            server.moduleGraph.invalidateModule(mod);
          }
        }
      }
    }
  }

  const controller = createBundlerController(options, hooks, invalidateChangedBarrels);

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
      const watch = (kind: ChangeKind) => (filePath: string): void => {
        if (controller.isRelevantChange(filePath, kind)) {
          void controller.schedule("serve");
        }
      };
      devServer.watcher?.on("add", watch("add"));
      devServer.watcher?.on("unlink", watch("unlink"));
    },

    async buildStart(): Promise<void> {
      const mode: BundlerRunMode = isServe || server !== undefined ? "serve" : "build";
      await controller.schedule(mode);
    },

    async handleHotUpdate(ctx: ViteHmrContext): Promise<void> {
      // Refresh server reference because some hosts invoke HMR without calling configureServer.
      server = ctx.server;
      if (controller.isRelevantChange(ctx.file, "change")) {
        await controller.schedule("serve");
      }
    },
  };
}
