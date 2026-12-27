import path from "node:path";
import { loadNativeBinding } from "./loader.ts";
import type {
  Diagnostic,
  FirkinOptions,
  GenerateResult,
  NativeBinding,
} from "./types.ts";

export type ViteLibEntry = string | string[] | Record<string, string>;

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

function normalizeEntries(entry: ViteLibEntry | undefined): Record<string, string> | undefined {
  if (entry === undefined) {
    return undefined;
  }
  if (typeof entry === "string") {
    return { index: entry };
  }
  if (Array.isArray(entry)) {
    if (entry.length === 0) {
      return undefined;
    }
    const normalized: Record<string, string> = {};
    for (let i = 0; i < entry.length; i += 1) {
      const target = entry[i];
      if (target !== undefined) {
        normalized[i === 0 ? "index" : `entry${i}`] = target;
      }
    }
    return normalized;
  }
  return { ...entry };
}

function computeTerritories(
  rootDir: string,
  entries: Record<string, string> | undefined,
): string[] {
  if (entries === undefined) {
    return [];
  }
  const unique = new Set<string>();
  for (const entryPath of Object.values(entries)) {
    const absEntry = path.resolve(rootDir, entryPath);
    unique.add(path.dirname(absEntry));
  }
  return Array.from(unique);
}

function isInsideTerritory(
  filePath: string,
  territories: readonly string[],
  rootDir: string,
): boolean {
  const absFile = path.resolve(rootDir, filePath);
  for (const territory of territories) {
    const prefix = territory.endsWith(path.sep) ? territory : `${territory}${path.sep}`;
    if (absFile === territory || absFile.startsWith(prefix)) {
      return true;
    }
  }
  return false;
}

function collectDiagnostics(result: GenerateResult): Diagnostic[] {
  if (result.diagnostics.length > 0) {
    return result.diagnostics;
  }
  const collected: Diagnostic[] = [];
  for (const entry of result.entries) {
    for (const diag of entry.diagnostics) {
      collected.push(diag);
    }
  }
  return collected;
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
  let normalizedEntries: Record<string, string> | undefined = options.entries;
  let territories = computeTerritories(rootDir, normalizedEntries);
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
    if (callOptions.entries === undefined && normalizedEntries !== undefined) {
      callOptions.entries = normalizedEntries;
    }

    const result = getBinding().generate(callOptions);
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
      normalizedEntries = options.entries ?? normalizeEntries(libEntry);
      territories = computeTerritories(rootDir, normalizedEntries);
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
      if (territories.length === 0 || !isInsideTerritory(ctx.file, territories, rootDir)) {
        return;
      }
      runGenerate();
    },
  };
}
