import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { loadNativeBinding } from "./loader.ts";
import { canonicalizeBestEffort } from "./paths.ts";
import type { BarrelExport, GenerateResult, NativeBinding, FirkinOptions } from "./types.ts";
import { firkinPlugin, type VitePlugin, type VitePluginRuntimeHooks } from "./vite-plugin.ts";

/** ESTree node as `this.parse` returns it; only the fields the rewrite reads are typed. */
export interface EstreeNode {
  type: string;
  start: number;
  end: number;
  [key: string]: unknown;
}

export interface VitestTransformContext {
  parse(code: string): EstreeNode;
  resolve(source: string, importer: string): Promise<{ id: string } | null>;
}

/** The part of Vitest's `configureVitest` context the rewrite reads. */
export interface VitestConfigureContext {
  project: {
    config: { setupFiles: string[] };
    matchesTestGlob(moduleId: string, source?: () => string): boolean;
  };
  defineCacheKeyGenerator?(
    generator: (context: { id: string; sourceCode: string }) => string | false | null | undefined,
  ): void;
}

export interface VitestImportRewritePlugin {
  name: string;
  configureVitest(context: VitestConfigureContext): void;
  transform(this: VitestTransformContext, code: string, id: string): Promise<{ code: string; map: null } | null>;
}

/** Why a static import of a barrel kept its barrel specifier. */
export type KeptImportReason =
  | "namespace"
  | "default"
  | "unknown-name"
  | "type"
  | "mocked"
  | "bare"
  | "attributes";

type BarrelMap = Map<string, BarrelExport>;

interface BarrelState {
  exports: BarrelMap;
  /** Whether the nearest `package.json` declares `"sideEffects": false`, the license to skip the barrel. */
  sideEffectFree: boolean;
  packageJson: string | undefined;
  warned: boolean;
}

/**
 * Vitest's default test file names, used only when no Vitest project reports its own `include`/`exclude` (the plugin
 * runs under plain Vite with `VITEST` set). Only test files are rewritten: a module under test keeps its barrel
 * imports, so a `vi.mock` of the barrel in the test still reaches it.
 */
const TEST_FILE = /\.(test|spec)\.[cm]?[jt]sx?$/;
const MOCK_CALLS = new Set(["mock", "doMock"]);
/**
 * A `mock`/`doMock` call naming a literal specifier, under any callee name. Setup files are scanned as text, before
 * any transform, so a TypeScript setup file needs no parser; matching too much only keeps more barrel imports.
 */
const SETUP_MOCK = /\b(?:mock|doMock)\s*\(\s*(?:import\s*\(\s*)?(["'`])([^"'`]+)\1/g;

function nearestPackageJson(file: string): string | undefined {
  for (let dir = path.dirname(file); ; dir = path.dirname(dir)) {
    const candidate = path.join(dir, "package.json");
    if (existsSync(candidate)) {
      return candidate;
    }
    if (path.dirname(dir) === dir) {
      return undefined;
    }
  }
}

function declaresNoSideEffects(packageJson: string | undefined): boolean {
  if (packageJson === undefined) {
    return false;
  }
  try {
    const manifest: unknown = JSON.parse(readFileSync(packageJson, "utf8"));
    return typeof manifest === "object" && manifest !== null && Reflect.get(manifest, "sideEffects") === false;
  } catch {
    return false;
  }
}

function buildBarrels(result: GenerateResult): Map<string, BarrelState> {
  const barrels = new Map<string, BarrelState>();
  for (const entry of result.entries) {
    const barrel = canonicalizeBestEffort(path.resolve(result.root, entry.file));
    const packageJson = nearestPackageJson(barrel);
    barrels.set(barrel, {
      exports: new Map(entry.exports.map((exp) => [exp.name, exp])),
      sideEffectFree: declaresNoSideEffects(packageJson),
      packageJson,
      warned: false,
    });
  }
  return barrels;
}

function children(node: EstreeNode): EstreeNode[] {
  const out: EstreeNode[] = [];
  for (const value of Object.values(node)) {
    const items = Array.isArray(value) ? value : [value];
    for (const item of items) {
      if (typeof item === "object" && item !== null && typeof Reflect.get(item, "type") === "string") {
        out.push(item as EstreeNode);
      }
    }
  }
  return out;
}

function stringValue(node: unknown): string | undefined {
  if (typeof node !== "object" || node === null || Reflect.get(node, "type") !== "Literal") {
    return undefined;
  }
  const value: unknown = Reflect.get(node, "value");
  return typeof value === "string" ? value : undefined;
}

function nameOf(node: unknown): string | undefined {
  if (typeof node !== "object" || node === null) {
    return undefined;
  }
  const name: unknown = Reflect.get(node, "name");
  return typeof name === "string" ? name : stringValue(node);
}

/** Local names `vi` and `vitest` go by in `program`: the globals, plus any alias imported from `"vitest"`. */
function viNames(program: EstreeNode): Set<string> {
  const names = new Set(["vi", "vitest"]);
  for (const decl of (program.body as EstreeNode[] | undefined) ?? []) {
    if (decl.type !== "ImportDeclaration" || stringValue(decl.source) !== "vitest") {
      continue;
    }
    for (const spec of (decl.specifiers as EstreeNode[] | undefined) ?? []) {
      const imported = nameOf(spec.imported);
      const local = nameOf(spec.local);
      if (spec.type === "ImportSpecifier" && (imported === "vi" || imported === "vitest") && local !== undefined) {
        names.add(local);
      }
    }
  }
  return names;
}

/** Specifier strings `vi.mock` / `vi.doMock` name, as a literal or as `import("...")`, under any alias of `vi`. */
function mockedSpecifiers(program: EstreeNode): string[] {
  const vi = viNames(program);
  const out: string[] = [];
  const stack = [program];
  for (let node = stack.pop(); node !== undefined; node = stack.pop()) {
    if (node.type === "CallExpression") {
      const callee = node.callee as EstreeNode | undefined;
      const object = nameOf(callee?.object);
      const property = nameOf(callee?.property);
      const isVi = object !== undefined && vi.has(object);
      if (callee?.type === "MemberExpression" && isVi && MOCK_CALLS.has(property ?? "")) {
        const [first] = (node.arguments as EstreeNode[] | undefined) ?? [];
        const literal = first?.type === "ImportExpression" ? stringValue(first.source) : stringValue(first);
        if (literal !== undefined) {
          out.push(literal);
        }
      }
    }
    stack.push(...children(node));
  }
  return out;
}

interface Specifier {
  imported: string;
  local: string;
}

/** Named specifiers of a value import, or the reason the import cannot be split. */
function namedSpecifiers(decl: EstreeNode): Specifier[] | KeptImportReason {
  if (decl.importKind === "type") {
    return "type";
  }
  if (((decl.attributes as unknown[] | undefined) ?? []).length > 0) {
    return "attributes";
  }
  if (((decl.specifiers as unknown[] | undefined) ?? []).length === 0) {
    return "bare";
  }
  const specs: Specifier[] = [];
  for (const spec of (decl.specifiers as EstreeNode[] | undefined) ?? []) {
    if (spec.type === "ImportNamespaceSpecifier") {
      return "namespace";
    }
    if (spec.type === "ImportDefaultSpecifier") {
      return "default";
    }
    const imported = nameOf(spec.imported);
    const local = nameOf(spec.local);
    if (imported === undefined || local === undefined) {
      return "unknown-name";
    }
    if (imported === "default") {
      return "default";
    }
    specs.push({ imported, local });
  }
  return specs;
}

type Decision = { rewrite: string } | { keep: KeptImportReason };

/** Direct imports for `specs`, grouped by member file in first-use order, or the reason to keep the barrel import. */
function directImports(specs: Specifier[], exports: BarrelMap): Decision {
  const byFile = new Map<string, string[]>();
  for (const { imported, local } of specs) {
    const target = exports.get(imported);
    if (target === undefined) {
      return { keep: "unknown-name" };
    }
    if (target.kind !== "value") {
      return { keep: "type" };
    }
    const list = byFile.get(target.file) ?? [];
    list.push(imported === local ? imported : `${imported} as ${local}`);
    byFile.set(target.file, list);
  }
  const lines = [...byFile].map(([file, names]) => `import { ${names.join(", ")} } from ${JSON.stringify(file)};`);
  return { rewrite: lines.join(" ") };
}

function decide(decl: EstreeNode, state: BarrelState, mocked: boolean): Decision {
  if (mocked) {
    return { keep: "mocked" };
  }
  const specs = namedSpecifiers(decl);
  return typeof specs === "string" ? { keep: specs } : directImports(specs, state.exports);
}

function display(file: string): string {
  return path.relative(process.cwd(), file);
}

interface ImportRewriter {
  update(result: GenerateResult): void;
  plugin(): VitestImportRewritePlugin;
}

type VitestProject = VitestConfigureContext["project"];

/**
 * Digest of everything a rewrite reads besides the test file itself: each barrel's export map and `sideEffects` gate,
 * and the setup files.
 */
function rewriteInputsDigest(barrels: Map<string, BarrelState>, setupFiles: string[]): string {
  const barrelInputs = [...barrels]
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([file, state]) => [
      file,
      state.sideEffectFree,
      state.packageJson ?? null,
      [...state.exports.values()].map((exp) => [exp.name, exp.kind, exp.file]),
    ]);
  const setupInputs = setupFiles.map((file) => {
    try {
      return [file, readFileSync(file, "utf8")];
    } catch {
      return [file, null];
    }
  });
  return createHash("sha256").update(JSON.stringify([barrelInputs, setupInputs])).digest("hex");
}

/**
 * Rewrites a static named import of a generated barrel into imports of the member files the barrel re-exports the
 * names from, in test files only. Namespace, default, bare, type-only, unknown-name and attributed imports, imports in
 * a file that mocks the barrel, imports of a barrel any setup file mocks, and imports of a barrel whose package does
 * not declare `"sideEffects": false` keep the barrel; each file reports how many it kept and why.
 */
function createImportRewriter(info: (line: string) => void, warn: (line: string) => void): ImportRewriter {
  let barrels = new Map<string, BarrelState>();
  const projects: VitestProject[] = [];
  let generated = false;
  let digest: string | undefined;
  let setupMocked: Promise<Set<string>> | undefined;

  function setupFiles(): string[] {
    return [...new Set(projects.flatMap((project) => project.config.setupFiles))].sort();
  }

  /** Whether `file` is a file Vitest runs as a test: the projects' `include`/`exclude`, or the default names. */
  function isTestFile(file: string, code: string): boolean {
    if (projects.length === 0) {
      return TEST_FILE.test(file);
    }
    return projects.some((project) => project.matchesTestGlob(file, () => code));
  }

  function rewritable(id: string, code: string): string | undefined {
    const file = id.split("?")[0] ?? id;
    if (barrels.size === 0 || id.includes("\0") || file.includes("/node_modules/") || !isTestFile(file, code)) {
      return undefined;
    }
    return barrels.has(canonicalizeBestEffort(file)) ? undefined : file;
  }

  /** Barrels any setup file mocks: a mock there applies to every test file, so no test file may skip those barrels. */
  async function mockedInSetup(ctx: VitestTransformContext): Promise<Set<string>> {
    const out = new Set<string>();
    for (const setup of setupFiles()) {
      let text: string;
      try {
        text = readFileSync(setup, "utf8");
      } catch {
        warn(`firkin: warn kept every barrel import: cannot read setup file ${display(setup)}`);
        for (const barrel of barrels.keys()) {
          out.add(barrel);
        }
        continue;
      }
      for (const match of text.matchAll(SETUP_MOCK)) {
        const barrel = await barrelFor(ctx, match[2] ?? "", setup);
        if (barrel !== undefined) {
          out.add(barrel);
        }
      }
    }
    return out;
  }

  async function barrelFor(
    ctx: VitestTransformContext,
    source: string,
    importer: string,
  ): Promise<string | undefined> {
    const resolved = await ctx.resolve(source, importer);
    if (resolved === null) {
      return undefined;
    }
    const canon = canonicalizeBestEffort(resolved.id.split("?")[0] ?? resolved.id);
    return barrels.has(canon) ? canon : undefined;
  }

  async function transform(
    this: VitestTransformContext,
    code: string,
    id: string,
  ): Promise<{ code: string; map: null } | null> {
    const file = rewritable(id, code);
    if (file === undefined) {
      return null;
    }
    const program = this.parse(code);
    const decls = ((program.body as EstreeNode[] | undefined) ?? []).filter(
      (node) => node.type === "ImportDeclaration" && stringValue(node.source) !== undefined,
    );
    const targets: { decl: EstreeNode; barrel: string }[] = [];
    for (const decl of decls) {
      const barrel = await barrelFor(this, stringValue(decl.source) ?? "", file);
      if (barrel !== undefined) {
        targets.push({ decl, barrel });
      }
    }
    if (targets.length === 0) {
      return null;
    }

    setupMocked ??= mockedInSetup(this);
    const mocked = new Set(await setupMocked);
    for (const spec of mockedSpecifiers(program)) {
      const barrel = await barrelFor(this, spec, file);
      if (barrel !== undefined) {
        mocked.add(barrel);
      }
    }

    const kept = new Map<KeptImportReason, number>();
    let out = "";
    let cursor = 0;
    for (const { decl, barrel } of targets) {
      const state = barrels.get(barrel);
      if (state === undefined) {
        continue;
      }
      if (!state.sideEffectFree) {
        if (!state.warned) {
          state.warned = true;
          const where = state.packageJson === undefined ? "no package.json" : display(state.packageJson);
          warn(`firkin: warn kept imports of ${display(barrel)}: ${where} does not declare "sideEffects": false`);
        }
        continue;
      }
      const decision = decide(decl, state, mocked.has(barrel));
      if ("keep" in decision) {
        kept.set(decision.keep, (kept.get(decision.keep) ?? 0) + 1);
        continue;
      }
      // Pad with the newlines the original spanned so every later line keeps its number.
      const newlines = code.slice(decl.start, decl.end).split("\n").length - 1;
      out += code.slice(cursor, decl.start) + decision.rewrite + "\n".repeat(newlines);
      cursor = decl.end;
    }
    if (kept.size > 0) {
      const total = [...kept.values()].reduce((sum, n) => sum + n, 0);
      const detail = [...kept].map(([reason, n]) => `${reason} ${n}`).join(", ");
      info(`firkin: kept ${total} barrel import${total === 1 ? "" : "s"} in ${display(file)} (${detail})`);
    }
    if (out === "") {
      return null;
    }
    return { code: out + code.slice(cursor), map: null };
  }

  return {
    update(result: GenerateResult): void {
      barrels = buildBarrels(result);
      generated = true;
      digest = undefined;
      setupMocked = undefined;
    },
    plugin(): VitestImportRewritePlugin {
      return {
        name: "firkin:vitest-imports",
        // Vitest's on-disk module cache keys a transform by the file's own content, so a rewrite must also be keyed
        // by the barrel export maps, package gates and setup files it read, or a later run reuses a stale one.
        configureVitest(context: VitestConfigureContext): void {
          projects.push(context.project);
          digest = undefined;
          context.defineCacheKeyGenerator?.(({ id, sourceCode }) => {
            if (!generated) {
              // Before the first generate a test file's rewrite is unknown, so it must not be cached at all.
              return isTestFile(id.split("?")[0] ?? id, sourceCode) ? false : undefined;
            }
            if (rewritable(id, sourceCode) === undefined) {
              return undefined;
            }
            digest ??= rewriteInputsDigest(barrels, setupFiles());
            return digest;
          });
        },
        transform,
      };
    },
  };
}

function recordingBinding(
  getBinding: () => NativeBinding,
  onResult: (result: GenerateResult) => void,
): NativeBinding {
  return {
    generate: (options) => getBinding().generate(options),
    generateAsync: async (options) => {
      const result = await getBinding().generateAsync(options);
      onResult(result);
      return result;
    },
    verify: (options) => getBinding().verify(options),
    explain: (options, filePath) => getBinding().explain(options, filePath),
    clearCache: () => getBinding().clearCache(),
  };
}

/**
 * The firkin Vite plugin plus, when running under Vitest, a rewrite of named barrel imports to the member files that
 * declare them, so a test loads only the modules it uses.
 */
export function firkinVitestPlugin(
  options: FirkinOptions = {},
  hooks?: VitePluginRuntimeHooks,
): [VitePlugin, VitestImportRewritePlugin] {
  const stdout =
    hooks?.stdout ??
    ((line: string): void => {
      process.stdout.write(`${line}\n`);
    });
  const stderr =
    hooks?.stderr ??
    ((line: string): void => {
      process.stderr.write(`${line}\n`);
    });
  const rewriter = createImportRewriter(stdout, stderr);
  let binding = hooks?.binding;
  const getBinding = (): NativeBinding => {
    binding ??= loadNativeBinding();
    return binding;
  };
  const underVitest = process.env.VITEST !== undefined;
  const base = firkinPlugin(options, {
    ...hooks,
    binding: recordingBinding(getBinding, (result) => {
      if (underVitest) {
        rewriter.update(result);
      }
    }),
  });
  return [base, rewriter.plugin()];
}
