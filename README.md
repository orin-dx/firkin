<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/orin-dx/firkin/main/assets/brand/hero-dark.png">
    <img src="https://raw.githubusercontent.com/orin-dx/firkin/main/assets/brand/hero-light.png" alt="firkin, an Orin DX tool" width="360">
  </picture>
</p>

# firkin

Fast, tsconfig-aware TypeScript barrel generator written in Rust on [OXC](https://oxc.rs). Part of [Orin DX](https://orin-dx.com).

`firkin` scans TypeScript source directories and writes deterministic, explicit named-export barrels (`export { Button } from "./button";` and `export type { ButtonProps } from "./button";`). It reads your existing `tsconfig.json` so file sets, `nodenext` `.js` extensions, and `@internal` stripping work out of the box with zero duplicate configuration.

## Quick start

Zero config works on any TypeScript project with a `tsconfig.json`:

```bash
firkin                    # generate barrels (shorthand for `firkin generate`)
firkin verify             # CI gate: exit 1 with diff if any barrel is stale
firkin explain            # show what was derived from tsconfig, and why
firkin explain src/foo.ts # why one file is included or excluded
firkin init               # minimal interactive setup (or `firkin init --yes`)
firkin watch              # regenerate on save using a shared in-memory cache
firkin --workspace        # run every package in a moon/pnpm monorepo in one process
```

`firkin` refuses to overwrite an existing file containing hand-written non-barrel code unless you pass `--force`.

### Bundler plugins (Vite and Rolldown)

```ts
// vite.config.ts
import { defineConfig } from "vite";
import { firkinPlugin } from "@orin-dx/firkin/vite-plugin";

export default defineConfig({
  plugins: [firkinPlugin()],
  build: { lib: { entry: "src/index.ts" } },
});
```

```ts
// rolldown.config.ts
import { defineConfig } from "rolldown";
import { firkinRolldownPlugin } from "@orin-dx/firkin/rolldown-plugin";

export default defineConfig({
  input: "src/index.ts",
  plugins: [firkinRolldownPlugin()],
});
```

Plugins inherit entries from `build.lib.entry` / `input` automatically and reuse a process-lifetime parse cache during dev and HMR.

## Performance

Real subprocess wall-clock medians (release-LTO binary, 4.26 MB, macOS arm64, zero Node or TypeScript runtime dependency):

| Workload | **firkin** | **barrelsby** | **barrelify** | **ctix** | Speedup |
| --- | ---: | ---: | ---: | ---: | --- |
| 120-file React UI lib (`bundler`) | **4.9 ms** | 59.5 ms | 80.1 ms | 458.6 ms | **12x – 93x** |
| 80-file NodeNext ESM SDK (`nodenext`) | **4.5 ms** | 57.9 ms | 80.7 ms | 452.7 ms | **13x – 101x** |
| 12-package monorepo (300 files) | **8.3 ms** | 687.2 ms | 968.1 ms | 5,355.2 ms | **83x – 645x** |
| 50-package monorepo (1,000 files) | **18.4 ms** | ~2.9 s (est.) | ~4.0 s (est.) | ~22.3 s (est.) | **~155x – 1,200x** |
| 100-package monorepo (5,000 files) | **49.7 ms** | ~5.7 s (est.) | ~8.1 s (est.) | ~44.6 s (est.) | **~115x – 900x** |

In-process warm `Session` (Vite/Rolldown plugins and `firkin watch`): **2.17 ms** on 235 files and **3.99 ms** across a 50-package monorepo. Full methodology, peak memory, and TypeScript 7.1.2 verification details are in [docs/benchmarks.md](docs/benchmarks.md).

## How firkin compares

| Capability | **firkin** | **barrelsby** | **barrelify** | **ctix** |
| --- | --- | --- | --- | --- |
| Zero config from `tsconfig.json` (`extends`, `include`, `exclude`, `outDir`) | Yes | No | No | Partial |
| Explicit named value & type exports (`isolatedModules`, `verbatimModuleSyntax`) | Yes | No (`export *`) | No | Yes |
| Unlocks Rolldown & Rspack lazy barrel skipping (`sideEffects: false`) | Yes | No | No | Partial |
| Auto-detects `nodenext` `.js` / `/index.js` vs `bundler` extensionless | Yes | No | Per-dir only | Manual |
| Honors `stripInternal: true` (`@internal` JSDoc) | Yes | No | No | No |
| Passes TypeScript 7.1 (`isolatedDeclarations` + `erasableSyntaxOnly`) | Yes | No | Empty root | No (`peer <7`) |
| Path-rooted multi-entry peer boundaries & `directory-modules` | Yes | No | No | No |
| Catches `export *` loops and barrel self-imports at generation time | Yes | No | No | No |
| First-class CI `verify` diff + `explain [PATH]` provenance | Yes | No | `--check` only | No |
| Single-process monorepo (`--workspace`) + Vite & Rolldown plugins | Yes | No | No | No |
| Agent-ready output (`--format text \| json \| toon` via [michi](https://github.com/orin-dx/michi)) | Yes | No | No | No |

## Configuration (optional)

Most projects need no `firkin.toml`. Add one only when you want multiple entries, `directory-modules`, strict CI cycles, or extra excludes. Run `firkin init` to generate a minimal file, or `firkin schema` for Draft 2020-12 JSON Schema editor completion.

```toml
# Derived automatically from tsconfig.json: specifier_extension, strip_internal, include/exclude
cycles = "error"

[entries]
index = "src/index.ts"
server = "src/server/index.ts"

[entry.index]
depth = "directory-modules"
```

## Non-goals

`firkin` does not generate an `index.ts` in every subdirectory, build nested `export *` chains, duplicate `oxlint`'s whole-package `import/no-cycle`, execute JavaScript config files, or format output (leave formatting to your project formatter). See [PRINCIPLES.md](PRINCIPLES.md).

## Documentation

| Doc | Contents |
| --- | --- |
| [docs/guide.md](docs/guide.md) | Getting started, `firkin.toml` options, monorepo & moon tasks, Vite/Rolldown plugins, CI setup |
| [docs/benchmarks.md](docs/benchmarks.md) | Full representative benchmark suite, scaling curve, memory profile, competitor audit |
| [ARCHITECTURE.md](ARCHITECTURE.md) | Pipeline, unified `Session`, parse cache, crate layout |
| [docs/spec/README.md](docs/spec/README.md) | Detailed specification |
| [docs/adr/README.md](docs/adr/README.md) | Accepted architecture decision records |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Toolchain setup, test commands, changesets |

## Name

A firkin is a small cask, a quarter of a barrel.

## License

MIT. See [LICENSE](LICENSE).
