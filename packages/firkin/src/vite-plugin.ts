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
import type { FirkinOptions, GenerateResult, NativeBinding } from "./types.ts";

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

export interface ViteModuleNode {
  id?: string | null;
  file?: string | null;
}

export interface ViteModuleGraph {
  getModulesByFile(file: string): Set<ViteModuleNode> | undefined;
  invalidateModule(mod: ViteModuleNode): void;
}

export interface ViteDevServer {
  moduleGraph: ViteModuleGraph;
}

export interface ViteHmrContext {
  file: string;
  server: ViteDevServer;
}

export interface VitePlugin {
  name: string;
  enforce: "pre";
  config(config: ViteUserConfig): void;
  configureServer(server: ViteDevServer): void;
  buildStart(): void;
  handleHotUpdate(ctx: ViteHmrContext): void;
}

export interface VitePluginRuntimeHooks {
  binding?: NativeBinding;
  stdout?: (line: string) => void;
  stderr?: (line: string) => void;
}

export function firkinPlugin(
  options: FirkinOptions = {},
  hooks?: VitePluginRuntimeHooks,
): VitePlugin {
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
  let rootDir = path.resolve(options.cwd ?? process.cwd());
  let fallbackEntries: Record<string, string> | undefined;
  let scope = computeEntryScope(rootDir, options.entries);
  let server: ViteDevServer | undefined;

  function getBinding(): NativeBinding {
    if (resolvedBinding === undefined) {
      resolvedBinding = loadNativeBinding();
    }
    return resolvedBinding;
  }

  function invalidateChangedBarrels(result: GenerateResult): void {
    if (server === undefined) {
      return;
    }
    for (const entry of result.entries) {
      if (!entry.changed) {
        continue;
      }
      const absFile = path.resolve(rootDir, entry.file);
      const modules =
        server.moduleGraph.getModulesByFile(absFile) ??
        (entry.file !== absFile ? server.moduleGraph.getModulesByFile(entry.file) : undefined);
      if (modules === undefined) {
        continue;
      }
      for (const mod of modules) {
        server.moduleGraph.invalidateModule(mod);
      }
    }
  }

  function runGenerate(): void {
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
    scope = scopeFromGenerateResult(rootDir, result, scope);
    logGenerateResult(result, writeStdout, writeStderr);
    invalidateChangedBarrels(result);
  }

  return {
    name: "firkin",
    enforce: "pre",

    config(userConfig: ViteUserConfig): void {
      if (userConfig.root !== undefined) {
        configRoot = path.resolve(userConfig.root);
        if (options.cwd === undefined) {
          rootDir = configRoot;
        }
      }

      const libConfig = userConfig.build?.lib;
      const libEntry = libConfig && typeof libConfig === "object" ? libConfig.entry : undefined;
      fallbackEntries = options.entries === undefined ? normalizeEntryMap(libEntry) : undefined;
      scope = computeEntryScope(rootDir, options.entries ?? fallbackEntries);
    },

    configureServer(devServer: ViteDevServer): void {
      server = devServer;
    },

    buildStart(): void {
      runGenerate();
    },

    handleHotUpdate(ctx: ViteHmrContext): void {
      // Refresh server reference because some hosts invoke HMR without calling configureServer.
      server = ctx.server;
      if (!isRelevantPluginChange(ctx.file, scope, rootDir)) {
        return;
      }
      runGenerate();
    },
  };
}
