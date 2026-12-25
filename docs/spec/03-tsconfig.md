# 03. tsconfig

This is the feature that makes firkin more than a rewrite. The goal: a project that already has a correct `tsconfig.json` needs no extra firkin configuration for what to include, how to write specifiers or what to strip.

Architecture decision: Rust reads tsconfig, through `oxc_resolver`. See [ADR 0001](../adr/0001-rust-core-reads-tsconfig-through-oxc-resolver.md). The predecessor kept tsconfig reading in JavaScript, because a naive Rust walker once diverged from TypeScript on package-style `extends`. One walker must still be the rule. The walker moves to Rust, where the standalone CLI and the monorepo mode need it, and it is validated against `tsc` ([Oracles](#oracles)).

## What is derived

| firkin setting | Derived from | Notes |
| --- | --- | --- |
| Scan file set | `files`, `include`, `exclude` | [File set](#file-set) |
| Output directory exclusion | `outDir`, `declarationDir` | Excluded by TypeScript's own defaults; firkin follows |
| `strip_internal` default | `compilerOptions.stripInternal` | [stripInternal](#stripinternal) |
| Specifier style | `moduleResolution`, `module`, `allowImportingTsExtensions`, `rewriteRelativeImportExtensions`, nearest `package.json` `type` | [Specifier extensions](#specifier-extensions) |
| Alias resolution for star re-exports | `paths`, `baseUrl` | Through `oxc_resolver` |
| Workspace package graph | `references` | [05](05-monorepo.md) |
| Extension set | `allowJs`, `jsx` | `.js` and `.jsx` are out of scope until demanded; `allowJs` projects get an info diagnostic saying so |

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
- `${configDir}` in paths resolves to the directory of the extending config (TypeScript 5.5).
- A path with no wildcard that names a directory includes every supported file under it.
- `exclude` filters only what `include` matched. A file named in `files` stays.
- `references` do not inherit; each referenced project has its own file set.

firkin intersects that set with the entry's source directory, then applies the scanner's default floor from [02](02-baseline-behavior.md#scanner) (tests, stories, specs, `.d.ts`). Glob matching uses the `ignore` crate's override engine, with the gitignore-style differences noted in the test plan.

Which tsconfig applies to a directory: the nearest `tsconfig.json` at or above the entry source directory, or the one named by `tsconfig` in `firkin.toml`. A project with several configs (`tsconfig.build.json`) sets `tsconfig` explicitly.

## stripInternal

`compilerOptions.stripInternal` strips `@internal` JSDoc declarations from emitted `.d.ts` files. A barrel that exports an `@internal` symbol makes the built declaration file reference a name that no longer exists, so the barrel should follow the same flag.

Rule: `strip_internal` defaults to the resolved `stripInternal`, with `firkin.toml` overriding. The detection rule itself is in [02](02-baseline-behavior.md#internal-stripping).

## Specifier extensions

The predecessor wrote extensionless relative specifiers (`export * from "./button"`). That is correct under `moduleResolution: bundler` and `node`, and wrong for native ESM resolution.

| `moduleResolution` | Relative specifier in an ESM file | firkin writes |
| --- | --- | --- |
| `bundler` | Extensionless allowed | `./button` |
| `node`, `node10`, `classic` | Extensionless | `./button` |
| `node16`, `nodenext` and the file is ESM (`type: module`, or `.mts`) | Extension required, written as the output extension | `./button.js` |
| `node16`, `nodenext` and the file is CJS | Extensionless allowed | `./button` |

Overrides:

- `allowImportingTsExtensions: true` permits `./button.ts`. Not the default output, available as `specifier_extension = "ts"`.
- `rewriteRelativeImportExtensions: true` (TypeScript 5.7) lets source keep `.ts` and rewrites on emit. Treat like `allowImportingTsExtensions` for availability.
- `directory-modules` boundaries write `./icons/payments/index.js` under nodenext, since directory imports are not resolved there. Under `bundler` they write `./icons/payments`.

`specifier_extension = "auto" | "none" | "js" | "ts"`, default `auto`. In `auto`, firkin picks from the table and says which row it used in an info diagnostic. This is the highest-value tsconfig-aware behavior because a wrong choice breaks the build in a way that is hard to read.

**Confidence.** The table is written from the TypeScript module-resolution documentation. Fixtures must confirm it against `tsc` before M2 closes ([09](09-testing.md#new-fixtures)).

## Aliases for star re-exports

`export * from "@/shared/utils"` resolves through `paths` and `baseUrl`. Use `oxc_resolver` with the tsconfig attached, so the same resolver also serves workspace packages and cycle detection ([04](04-cycles-and-diagnostics.md)). Resolution failure is a warn diagnostic, not a silent empty list.

## Using `oxc_resolver`

The crate exposes `TsconfigDiscovery`, `TsconfigOptions`, `TsconfigReferences` and a `TsConfig` struct with `files`, `include`, `exclude`, `extends`, `compiler_options`, `references` and `references_resolved`, plus `extended_paths()`, `diagnostics()` and `resolve_path_alias_or_base_url()`. The docs page researched does not show whether `include`, `exclude` and `files` are merged through `extends`, or which `compiler_options` fields are exposed.

**Spike 0.1 decides this.** Outcomes:

| Spike result | Plan |
| --- | --- |
| `oxc_resolver` merges `include`, `exclude` and `files` through `extends` correctly | Use it as the only tsconfig reader |
| It exposes the extends chain (`extended_paths`) but not merged file-set fields | Use it for `extends` resolution and `paths`; merge `include`, `exclude`, `files` in firkin with the rules above, reading each config in the chain |
| It exposes too little | Parse tsconfig JSONC with `serde` plus a JSONC reader, and use `oxc_resolver` only for resolving `extends` specifiers and module paths |

Whichever applies, there is one tsconfig walker, in `crates/firkin`, behind one function. Record the result as an amendment to ADR 0001.

## Oracles

`tsc` is the oracle. Dev-only, never a runtime dependency.

- `tsc --showConfig -p <dir>` gives the merged config. Compare the fields firkin reads.
- `tsc --listFilesOnly -p <dir>` gives the file set. Compare it with firkin's set before the `.d.ts` and test floor.
- `tsc --noEmit` on a fixture with the generated barrel proves the specifiers resolve under the fixture's `moduleResolution`.

## Not in scope here

- Reading `jsconfig.json`.
- Editing tsconfig. firkin never writes it.
- `composite` and incremental build info.
