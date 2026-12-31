# 03. tsconfig

This is the feature that makes firkin more than a rewrite. The goal: a project that already has a correct `tsconfig.json` needs no extra firkin configuration for what to include or how to write specifiers.

Architecture decision: Rust reads tsconfig, through `oxc_resolver`. See [ADR 0001](../adr/0001-rust-core-reads-tsconfig-through-oxc-resolver.md). The predecessor kept tsconfig reading in JavaScript, because a naive Rust walker once diverged from TypeScript on package-style `extends`. One walker must still be the rule. The walker moves to Rust, where the standalone CLI and the monorepo mode need it, and it is validated against `tsc` ([Oracles](#oracles)).

## What is derived

| firkin setting | Derived from | Notes |
| --- | --- | --- |
| Scan file set | `files`, `include`, `exclude` | [File set](#file-set) |
| Output and root directories | `outDir`, `declarationDir`, `rootDir` | `outDir` and `declarationDir` are excluded by TypeScript's defaults; `rootDir` defaults to the tsconfig directory in TS 7.0/7.1 |
| Specifier style | `moduleResolution`, `module`, `allowImportingTsExtensions`, `rewriteRelativeImportExtensions`, nearest `package.json` `type` | [Specifier extensions](#specifier-extensions) |
| Alias resolution for star re-exports | `paths`, `baseUrl` (TS 5.x/6.x; removed in TS 7.0) | Through `oxc_resolver` |
| Workspace package graph | `references` | [05](05-monorepo.md) |
| Extension set | `allowJs`, `jsx` | `.js` and `.jsx` are out of scope until demanded; `allowJs` projects get an info diagnostic saying so |
| Asset mapping | `contentMappers` (TS 7.1) | Emits an info diagnostic when present |

Every derived value is reported with its source by `firkin explain`.

## Precedence

```
CLI flag > firkin.toml (project) > firkin.toml (workspace defaults) > tsconfig-derived > built-in default
```

Setting a value explicitly always wins. A tsconfig-derived value is never an error when absent.

## File set

TypeScript's rules, which firkin must match:

- No `files` and no `include`: include is `**/*`.
- Default `exclude`: `node_modules`, `bower_components`, `jspm_packages`, and the `outDir`. If `exclude` is set, the defaults no longer apply.
- `include` and `exclude` in an extending config replace the base's. They do not merge.
- Relative paths in an inherited `include`, `exclude` or `files` resolve against the config file that declares them, not the extending config.
- `extends` may be an array (TypeScript 5.0). Later entries override earlier ones.
- An `extends` chain deeper than 64 configs is an error (`firkin::tsconfig::extends_depth`) naming the chain's first config. Real chains are a handful deep; the limit stops a crafted chain from exhausting the stack (a 1,793-deep chain aborted the process before the limit existed). `oxc_resolver` recurses into `extends` with no depth hook, so a pre-walk reads the `extends` configs a second time, outside `resolve_tsconfig`, to count depth. This departs from one read through one function ([ADR 0001](../adr/0001-rust-core-reads-tsconfig-through-oxc-resolver.md)) until the resolver offers a depth limit.
- **Known gap.** `references` chain depth is unbounded inside `oxc_resolver`; a crafted deep `references` chain can still exhaust the stack.
- `${configDir}` in paths resolves to the directory of the extending config (TypeScript 5.5).
- A path with no wildcard that names a directory includes every supported file under it.
- `exclude` filters only what `include` matched. A file named in `files` stays.
- `references` do not inherit; each referenced project has its own file set.

firkin intersects that set with the entry's source directory, then applies the scanner's default floor from [02](02-baseline-behavior.md#scanner) (tests, stories, specs, `.d.ts`, `.d.mts`, `.d.cts`). Glob matching compiles TypeScript `include` and `exclude` patterns with `globset`.

Which tsconfig applies to a directory: the nearest `tsconfig.json` at or above the entry source directory, or the one named by `tsconfig` in `firkin.toml`. A project with several configs (`tsconfig.build.json`) sets `tsconfig` explicitly.

### TypeScript 7.0 and 7.1 defaults

firkin applies TS 7.0/7.1 defaults when fields are unset while still accepting older configs:

- `module` defaults to `esnext`.
- `rootDir` defaults to the tsconfig directory.
- `baseUrl`, `moduleResolution: "node10"` (and `"node"`), and `moduleResolution: "classic"` were removed in TS 7.0; firkin still handles them when present in TS 5.x/6.x configs.
- `contentMappers` (TS 7.1) emits an info diagnostic when present, since firkin does not transform mapped non-TypeScript assets.

## stripInternal

`compilerOptions.stripInternal` strips `@internal` JSDoc declarations from emitted `.d.ts` files. It does not set firkin's default.

Rule: `strip_internal` defaults to `true` whatever tsconfig says, and `firkin.toml` or a plugin option overrides it. The `@internal` tag is the author's statement that a symbol is not public API; a project that ships no `.d.ts` still means it, and a barrel that exports a tagged symbol breaks the declaration file of a project that does strip ([ADR 0004](../adr/0004-barrels-follow-declared-export-intent.md)). The loader still reads `stripInternal` and `tsc --showConfig` checks it, so `firkin explain` can be compared with the compiler. The detection rule itself is in [02](02-baseline-behavior.md#internal-stripping).

## Specifier extensions

The predecessor wrote extensionless relative specifiers (`export * from "./button"`). That is correct under `moduleResolution: bundler` and `node`, and wrong for native ESM resolution.

| `moduleResolution` | Relative specifier in an ESM file | firkin writes |
| --- | --- | --- |
| `bundler` | Extensionless allowed | `./button` |
| `node`, `node10`, `classic` (legacy; removed in TS 7.0) | Extensionless | `./button` |
| `node16`, `node18`, `node20`, `nodenext` and the file is ESM (`type: module`, or `.mts`) | Extension required, written as the output extension | `./button.js` (`.mjs` for `.mts`) |
| `node16`, `node18`, `node20`, `nodenext` and the file is CJS (or `.cts`) | Extensionless allowed (`.cjs` for explicit `.cts` output) | `./button` |

Overrides:

- `allowImportingTsExtensions: true` permits `./button.ts`. Not the default output, available as `specifier_extension = "ts"`.
- `rewriteRelativeImportExtensions: true` (TypeScript 5.7) lets source keep `.ts` and rewrites on emit. Treat like `allowImportingTsExtensions` for availability.
- `directory-modules` boundaries write `./icons/payments/index.js` under nodenext, since directory imports are not resolved there. Under `bundler` they write `./icons/payments`.

`specifier_extension = "auto" | "none" | "js" | "ts"`, default `auto`. In `auto`, firkin picks from the table and records which row it used in a `derived.specifier-extension` info diagnostic.

**Verification.** The table is verified against TypeScript 7.1.2 `tsc --noEmit` across `nodenext`, `node16`, `bundler`, and CommonJS fixtures ([09](09-testing.md#new-fixtures)).

## Aliases for star re-exports

`export * from "@/shared/utils"` resolves through `paths` and `baseUrl`. Use `oxc_resolver` with the tsconfig attached, so the same resolver also serves workspace packages and cycle detection ([04](04-cycles-and-diagnostics.md)). Resolution failure is a warn diagnostic, not a silent empty list.

## Using `oxc_resolver`

Responsibility is split cleanly behind one Rust tsconfig loader function in `crates/firkin` ([ADR 0001](../adr/0001-rust-core-reads-tsconfig-through-oxc-resolver.md)):

- **`oxc_resolver`** owns `extends` chain resolution (`extended_paths()`), `paths`, and module resolution (including package-style `extends` from `node_modules` and `${configDir}`).
- **firkin's single Rust tsconfig loader** walks that resolved chain to read and merge the additional compiler and file-set fields (`include`, `exclude`, `files`, `outDir`, `declarationDir`, `rootDir`, `stripInternal`, `module`, `moduleResolution`, `allowImportingTsExtensions`, `rewriteRelativeImportExtensions`, `allowJs`, `contentMappers`) using TypeScript's inheritance rules, `globset` matchers, and TS 7.0/7.1 defaults.

## Oracles

`tsc` and TS 7.1 `tsgo` are the oracles ([09](09-testing.md#oracles)). Dev-only, never a runtime dependency.

- `tsc --showConfig -p <dir>` gives the merged config. Compare the fields firkin reads.
- `tsc --listFilesOnly -p <dir>` gives the file set. Compare it with firkin's set before the `.d.ts` and test floor.
- `tsc --noEmit` on a fixture with the generated barrel proves the specifiers resolve under the fixture's `moduleResolution`.

## Not in scope here

- Reading `jsconfig.json`.
- Editing tsconfig. firkin never writes it.
- `composite` and incremental build info.
