# Benchmarks and Competitor Comparison

Measured performance, memory, and accuracy results for `firkin` across representative single-package repositories and monorepos.

## Environment and methodology

- **Hardware:** macOS arm64 (Apple Silicon).
- **Binary:** `cargo build --release --bin firkin` (LTO, `codegen-units = 1`, stripped, **4.26 MB**).
- **TypeScript oracle:** TypeScript **7.1.2** (`tsc --noEmit`).
- **Competitors tested live:** `barrelsby` (latest npm release at benchmark time), `barrelify` (latest npm release at benchmark time), and `ctix@2.8.2` on Node.js v26.15.0.
- **Timing:** end-to-end subprocess wall-clock medians (`process.hrtime.bigint()`) across 5–9 runs per scenario; peak RSS measured via `/usr/bin/time -l`; in-process warm benchmarks measured with `criterion` (`cargo bench --bench pipeline`).

## Representative repository scenarios

Six realistic TypeScript setups were generated and verified:

1. **`01-bundler-react-ui` (120 files):** Vite/Rolldown UI library, `moduleResolution: "bundler"`, `isolatedModules`, `verbatimModuleSyntax`, `stripInternal: true`, 100 `.tsx` components + 10 `.test.ts` + 10 `.stories.tsx`, zero `firkin.toml`.
2. **`02-nodenext-esm-sdk` (80 files):** Strict Node ESM SDK (`"type": "module"`, `extends: "./tsconfig.base.json"`, `moduleResolution: "NodeNext"`, `isolatedModules`, `verbatimModuleSyntax`, `declaration`, `isolatedDeclarations`, `erasableSyntaxOnly`, `stripInternal`, `exclude: ["src/private/**"]`), zero `firkin.toml`.
3. **`03-multi-entry-icons` (150 files):** 4 entries (`index`, `server`, `hooks`, `skip = ["generated"]`), `directory-modules` over 20 nested icon packs (`index.tsx` boundaries), `nodenext`, and a path-rooted peer collision check (`src/hooks/` vs `src/utils/hooks/`).
4. **`04-cycles-and-safety` (40 files):** Deliberate `export *` loop, runtime barrel self-import, `import type` barrel self-import, and unresolved bare `export * from "some-uninstalled-pkg"`.
5. **`05-monorepo-12-pkgs` (12 packages, 300 files):** Startup pnpm monorepo mixing `nodenext` and `bundler` packages plus 1 web app with `enabled = false`.
6. **`06-monorepo-50-pkgs` (50 packages, 1,000 files):** Enterprise moon monorepo mixing `nodenext` and `bundler` packages.

Two additional scale benchmarks stress single-package and enterprise monorepo throughput:

- **`single-2500`:** 1 library with 2,500 files (7,500 symbols, `nodenext`, `stripInternal: true`).
- **`mono-100x50`:** 100 packages x 50 files = 5,000 files (`--workspace`).

## Cold CLI subprocess results (`firkin`)

| Scenario | Files | Cold `generate` | Warm `generate` (median) | `verify` (median) | `explain` (median) | Peak RSS | TS 7.1.2 `tsc --noEmit` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `01-bundler-react-ui` | 120 | 6.8 ms | 4.9 ms | 4.8 ms | 4.6 ms | 9.0 MB | Pass |
| `02-nodenext-esm-sdk` | 80 | 5.5 ms | 4.5 ms | 4.6 ms | 4.5 ms | 9.0 MB | Pass |
| `03-multi-entry-icons` | 150 | 7.3 ms | 5.9 ms | 6.1 ms | 5.6 ms | 8.9 MB | Pass |
| `04-cycles-and-safety` | 40 | 4.8 ms | 4.0 ms | 3.9 ms | 3.8 ms | 8.1 MB | N/A (intentional errors) |
| `05-monorepo-12-pkgs` | 300 | 9.5 ms | 8.3 ms | 8.5 ms | — | 11.7 MB | Pass (both modes) |
| `06-monorepo-50-pkgs` | 1,000 | 25.3 ms | 18.4 ms | 18.9 ms | — | 18.4 MB | — |
| `single-2500` | 2,500 | 27.3 ms | 27.8 ms | 28.2 ms | — | 14.8 MB | — |
| `mono-100x50` (100 pkgs) | 5,000 | 48.0 ms | 49.7 ms | 50.1 ms | — | 26.8 MB | — |

Throughput reaches **~100,000 files/sec** end-to-end as a cold CLI process at 5,000 files, limited primarily by OS filesystem syscalls (`readdir`, `open`, `read`, `stat`).

## Warm in-process `Session` (`criterion`)

These numbers reflect `firkin watch`, the Vite and Rolldown plugins, and the library API, where the BLAKE3+`(mtime, len)` parse cache and tsconfig resolvers stay warm across runs:

| Benchmark | Shape | Median |
| --- | --- | ---: |
| `scanner_small_tree` | 20 files | 222 us |
| `scanner_large_tree` | 500 files | 896 us |
| `generator_dedup_hot` | 100 files, 500 symbols | 104 us |
| `full_pipeline` | 235 files, warm cache | 2.17 ms |
| `workspace_verify_50_projects` | 50 packages, 400 files, warm cache | 3.99 ms |
| `star_chain_500` | 500-file `export *` chain, every file scanned, cold session | 41.5 ms |

`star_chain_500` was 2.66 s before the star walk became iterative and memoized per pass: each scanned file re-walked and re-parsed the rest of the chain. Both medians are from one macOS arm64 machine under heavy load from parallel builds, so they show the order of the change, not a stable baseline.

Run locally with `cargo bench --bench pipeline`.

## Head-to-head vs. competitors (subprocess median)

| Scenario | **firkin** | **barrelsby** | **barrelify** | **ctix** | `firkin` speedup |
| --- | ---: | ---: | ---: | ---: | --- |
| `01-bundler-react-ui` (120 files) | **4.9 ms** | 59.5 ms | 80.1 ms | 458.6 ms | 12x – 93x |
| `02-nodenext-esm-sdk` (80 files) | **4.5 ms** | 57.9 ms | 80.7 ms | 452.7 ms | 13x – 101x |
| `05-monorepo-12-pkgs` (12 pkgs, 300 files) | **8.3 ms** | 687.2 ms | 968.1 ms | 5,355.2 ms | 83x – 645x |
| `06-monorepo-50-pkgs` (50 pkgs, 1,000 files) | **18.4 ms** | ~2.9 s (est.) | ~4.0 s (est.) | ~22.3 s (est.) | ~155x – 1,200x |
| `mono-100x50` (100 pkgs, 5,000 files) | **49.7 ms** | ~5.7 s (est.) | ~8.1 s (est.) | ~44.6 s (est.) | ~115x – 900x |

### Competitor output audit

Inspecting the actual files produced by each tool during the benchmark runs exposed structural gaps beyond raw speed:

- **`barrelsby`:** emitted blanket `export *` lines, leaked `@internal` declarations, weakened Rolldown/Rspack lazy barrel skipping, and produced no `src/index.ts` on `02-nodenext-esm-sdk` when `--exclude private` matched the macOS `/private/tmp/...` parent path.
- **`barrelify`:** only scans direct children of directories containing a `// AUTO-BARREL` marker, so it emitted 0 exports into `src/index.ts` on both `01` and `02` where source modules live in subdirectories; covering nested directories requires per-folder barrel chains.
- **`ctix@2.8.2`:** declares `peer typescript@">=5 <7"` (incompatible with TypeScript 7.1), installed 226 packages with deprecated `glob@10.5.0`, failed `tsc --noEmit` on both `01` and `02`, and required 5.36 seconds across 12 packages because it starts the TypeScript compiler once per package.
- **`firkin`:** passed `tsc --noEmit` on TypeScript 7.1.2 across `bundler`, `nodenext` + `isolatedDeclarations` + `erasableSyntaxOnly`, `directory-modules`, and mixed monorepos; stripped `@internal`, tests, stories, and `tsconfig` excludes; enforced path-rooted peer boundaries; and surfaced all cycle and unresolved star-export diagnostics.
