import path from "node:path";
import { canonicalizeBestEffort } from "./paths.ts";
import type { GenerateResult } from "./types.ts";

/** What happened to a path: its content changed, or it was created or removed. */
export type ChangeKind = "change" | "add" | "unlink";

function isTypeScriptSource(baseName: string): boolean {
  const lower = baseName.toLowerCase();
  if (baseName.startsWith(".") || /\.d\.[cm]?ts$/.test(lower)) {
    return false;
  }
  return /\.(ts|tsx|mts|cts)$/.test(lower);
}

// Directories the scanner never enters, so a file created below one cannot become an input.
const SKIPPED_DIRS: ReadonlySet<string> = new Set([
  "node_modules",
  ".git",
  ".svn",
  ".hg",
  "dist",
  "build",
  "out",
  "target",
  ".cache",
  ".turbo",
  ".moon",
  ".next",
  ".nuxt",
  ".vite",
  "coverage",
]);

function isUnder(file: string, dir: string): boolean {
  const rel = path.relative(dir, file);
  return rel !== "" && !rel.startsWith("..") && !path.isAbsolute(rel);
}

function isConfigFile(baseName: string): boolean {
  const lower = baseName.toLowerCase();
  return (
    baseName === "firkin.toml" ||
    baseName === "package.json" ||
    (lower.startsWith("tsconfig") && lower.endsWith(".json"))
  );
}

/**
 * Decides from the last result's `inputs` whether a file event can change the barrels. A change to an input is
 * relevant. A change to any other existing file is not, since the plan never read it. A created or removed
 * TypeScript source under an input directory is relevant, as it may become an input; so is a created or removed
 * config file in a directory at or above an input, as it may be a nearer tsconfig or a new `firkin.toml`.
 * Barrel outputs the last run wrote are ignored unless removed.
 *
 * At a workspace root, a source or config event under a member that failed to plan is relevant, as is any event on
 * a workspace marker file, and a config file created or removed in a new package under a member directory.
 */
export class InputIndex {
  readonly #inputs: ReadonlySet<string>;
  readonly #outputs: ReadonlySet<string>;
  readonly #unplannedRoots: readonly string[];
  readonly #memberParentDirs: ReadonlySet<string>;
  readonly #workspaceMarkers: ReadonlySet<string>;

  constructor(result: GenerateResult) {
    this.#inputs = new Set(result.inputs);
    this.#unplannedRoots = result.unplannedRoots;
    this.#memberParentDirs = new Set(result.memberParentDirs);
    this.#workspaceMarkers = new Set(result.workspaceMarkers);
    this.#outputs = new Set(result.entries.map((entry) => path.resolve(result.root, entry.file)));
  }

  isRelevant(file: string, kind: ChangeKind): boolean {
    const spellings = [...new Set([path.resolve(file), canonicalizeBestEffort(file)])];
    if (kind !== "unlink" && spellings.some((spelling) => this.#outputs.has(spelling))) {
      return false;
    }
    if (spellings.some((spelling) => this.#inputs.has(spelling) || this.#workspaceMarkers.has(spelling))) {
      return true;
    }
    const baseName = path.basename(file);
    const source = isTypeScriptSource(baseName);
    const config = isConfigFile(baseName);
    if (
      (source || config) &&
      spellings.some((spelling) => this.#unplannedRoots.some((root) => isUnder(spelling, root)))
    ) {
      return true;
    }
    if (kind === "change") {
      return false;
    }
    if (source) {
      return spellings.some((spelling) => this.#hasInputAncestor(spelling));
    }
    if (config) {
      return spellings.some(
        (spelling) =>
          this.#hasInputBelow(path.dirname(spelling)) ||
          this.#memberParentDirs.has(path.dirname(path.dirname(spelling))),
      );
    }
    return false;
  }

  #hasInputAncestor(file: string): boolean {
    let dir = path.dirname(file);
    while (true) {
      if (this.#inputs.has(dir)) {
        return true;
      }
      if (SKIPPED_DIRS.has(path.basename(dir))) {
        return false;
      }
      const parent = path.dirname(dir);
      if (parent === dir) {
        return false;
      }
      dir = parent;
    }
  }

  #hasInputBelow(dir: string): boolean {
    const prefix = dir.endsWith(path.sep) ? dir : `${dir}${path.sep}`;
    for (const input of this.#inputs) {
      if (input.startsWith(prefix)) {
        return true;
      }
    }
    return false;
  }
}
