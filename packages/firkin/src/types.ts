export type TypeFormat = "declaration" | "modifier";

export type SpecifierExtension = "auto" | "none" | "js" | "ts";

export type CyclePolicy = "warn" | "error" | "off";

export type DepthMode = "recursive" | "shallow" | "directory-modules";

export type WorkspaceEntriesMode = "config" | "package-json";

export type DiagnosticLevel = "error" | "warn" | "info";

export interface EntryOverride {
  depth?: DepthMode;
  excludeDirs?: string[];
}

export interface WorkspaceOptions {
  entries?: WorkspaceEntriesMode;
}

export interface FirkinOptions {
  cwd?: string;
  config?: string;
  tsconfig?: string;
  typeFormat?: TypeFormat;
  stripInternal?: boolean;
  specifierExtension?: SpecifierExtension;
  header?: boolean;
  cycles?: CyclePolicy;
  exclude?: string[];
  omit?: string[];
  skip?: string[];
  enabled?: boolean;
  verbose?: boolean;
  force?: boolean;
  entries?: Record<string, string>;
  defaultEntries?: Record<string, string>;
  entry?: Record<string, EntryOverride>;
  workspace?: WorkspaceOptions;
}

export interface Diagnostic {
  level: DiagnosticLevel;
  code: string;
  message: string;
  file?: string;
  fields?: Record<string, string>;
}

export interface RunStats {
  filesScanned: number;
  filesParsed: number;
  cacheHits: number;
  resolversCreated: number;
}

export interface BarrelExport {
  /** Exported name; importing it from `file` gives the same binding as importing it from the barrel. */
  name: string;
  kind: "value" | "type";
  /** Canonical absolute path of the member file the barrel re-exports `name` from. */
  file: string;
}

export interface GenerateEntryResult {
  name: string;
  file: string;
  changed: boolean;
  exportCount: number;
  /** Each name the barrel emits with the member file it re-exports it from, sorted by name bytes. */
  exports: BarrelExport[];
  diagnostics: Diagnostic[];
}

export interface GenerateResult {
  /** Absolute directory entry `file` paths are relative to: the project root, or the workspace root. */
  root: string;
  /** Absolute paths the plans read, sorted: sources, scanned directories, config files and peer barrels. */
  inputs: string[];
  /** Canonical roots of workspace members that failed to plan; empty for a single project. */
  unplannedRoots: string[];
  /** Directories holding workspace members; empty for a single project. */
  memberParentDirs: string[];
  /** The workspace root's marker files, existing or not; empty for a single project. */
  workspaceMarkers: string[];
  entries: GenerateEntryResult[];
  written: number;
  unchanged: number;
  skippedFiles: Record<string, number>;
  omittedExports: Record<string, number>;
  diagnostics: Diagnostic[];
  stats: RunStats;
}

export interface VerifyEntryResult {
  name: string;
  file: string;
  inSync: boolean;
  diff: string;
  missingExports: string[];
  extraExports: string[];
  diagnostics: Diagnostic[];
}

export interface VerifyResult {
  inSync: boolean;
  entries: VerifyEntryResult[];
  stale: number;
  diagnostics: Diagnostic[];
  stats: RunStats;
}

export interface ExplainSetting {
  setting: string;
  value: string;
  source: string;
}

export interface ExplainEntry {
  name: string;
  output: string;
  depth: DepthMode | string;
  skipped: boolean;
}

export interface FileExplain {
  path: string;
  included: boolean;
  entry?: string;
  barrel?: string;
  excludedBy?: string;
  detail?: string;
  diagnostics?: Diagnostic[];
}

export interface ExplainResult {
  projectRoot: string;
  tsconfig?: string;
  tsconfigExtends: string[];
  settings: ExplainSetting[];
  entries: ExplainEntry[];
  matchedFiles: number;
  excludedFiles: Record<string, number>;
  omittedExports: Record<string, number>;
  fileQuery?: FileExplain;
}

export interface NativeBinding {
  generate(options?: FirkinOptions): GenerateResult;
  generateAsync(options?: FirkinOptions): Promise<GenerateResult>;
  verify(options?: FirkinOptions): VerifyResult;
  explain(options?: FirkinOptions, filePath?: string): ExplainResult;
  clearCache(): void;
}

export function defineConfig(options: FirkinOptions): FirkinOptions {
  return options;
}
