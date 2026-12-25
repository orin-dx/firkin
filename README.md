<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/hero-dark.png">
    <img src="assets/brand/hero-light.png" alt="firkin, an Orin DX tool" width="360">
  </picture>
</p>

<p align="center">
  <b>tsconfig-aware barrel files for TypeScript.</b><br />
  <i>Parser-accurate exports, deterministic output, one process for a whole monorepo. Built for build tools and coding agents.</i>
</p>

> **Status: specification and scaffold only.** The workspace compiles, but no command does anything yet. Everything below describes the designed behavior, and the example output is the specified output, not a recorded run. The build plan is in [`docs/spec/`](docs/spec/README.md), and the milestones are in [Roadmap](#roadmap).

---

## What you get

A barrel generator that reads your compiler settings instead of asking you to repeat them.

- **Correct type and value exports.** Exports come from a real parser ([OXC](https://oxc.rs)), not a regex, so `export type`, declaration merging, overloads, destructured exports and `export *` are classified right under `isolatedModules` and `verbatimModuleSyntax`.
- **Your tsconfig is the config.** The file set follows `files`, `include` and `exclude` (with `extends`), `@internal` stripping follows `stripInternal`, and star re-exports resolve through `paths`. A project with a correct `tsconfig.json` needs no extra setup for any of these.
- **The right import specifiers.** Under `moduleResolution: bundler` it writes `./button`. Under `nodenext` in an ESM package it writes `./button.js`, which is what the compiler requires. A wrong choice breaks the build in a way that is hard to read, so this is derived, not configured.
- **It tells you why.** `firkin explain` prints every derived value with its source, and says why a given file is in or out of a barrel.
- **Nothing is dropped silently.** A skipped file, a missing star-export target, an unresolvable package re-export or a bad exclude pattern carries a count or a diagnostic. An unknown config key is an error, not a default.
- **Barrel cycles, and only those.** It reports `export *` loops and files that import their own barrel (the cycle that breaks bundlers and test runners). Whole-package import cycles stay with `oxlint`'s `import/no-cycle`.
- **Several entries per package.** Peer-aware boundaries keep one barrel from re-exporting another entry's files, and directory-modules mode stops at real module boundaries.
- **Deterministic.** The same input gives the same bytes on any machine and any thread count. A file is written only when its content changed, and atomically.
- **One process for a monorepo.** `--workspace` walks a moon, pnpm or npm workspace, runs projects in parallel and shares a parse cache.
- **Output sized for an agent's context.** Compact, counted, bounded results in text, JSON or [TOON](https://github.com/toon-format/spec) through [michi](https://github.com/orin-dx/michi), and help lines that name the next command.

```mermaid
%%{init: {'theme': 'base', 'flowchart': {'curve': 'basis', 'nodeSpacing': 40, 'rankSpacing': 48}, 'themeVariables': {'fontFamily': 'Inter, ui-sans-serif, system-ui, sans-serif', 'fontSize': '14px', 'lineColor': '#94a3b8', 'edgeLabelBackground': '#ffffff'}}}%%
flowchart LR
    classDef input fill:#eef2ff,stroke:#6366f1,stroke-width:2px,color:#1e1b4b,rx:8px,ry:8px;
    classDef engine fill:#f5f3ff,stroke:#8b5cf6,stroke-width:2px,color:#4c1d95,rx:8px,ry:8px;
    classDef output fill:#ecfdf5,stroke:#10b981,stroke-width:2px,color:#064e3b,rx:8px,ry:8px;
    classDef warn fill:#fffbeb,stroke:#f59e0b,stroke-width:2px,color:#78350f,rx:8px,ry:8px;

    cfg["<b>Settings</b><br/>flags, firkin.toml, tsconfig.json"]:::input
    scan["<b>Scan</b><br/>tsconfig file set, entry territory"]:::engine
    ana["<b>Analyze</b><br/>OXC, parallel, cached"]:::engine
    gen["<b>Generate</b><br/>sort, dedupe, format"]:::engine
    wr["<b>Write or verify</b><br/>only on change"]:::output
    dg["<b>Diagnostics</b><br/>counted, coded, sorted"]:::warn

    cfg --> scan --> ana --> gen --> wr
    scan -.-> dg
    ana -.-> dg
    gen -.-> dg
```

## Install

Planned. Nothing is published yet. Firkin ships as release binaries and an npm package. It is not published to crates.io (the `firkin` crate name belongs to an unrelated project).

**Prebuilt binary**, attached to each [GitHub release](https://github.com/orin-dx/firkin/releases) (tag `firkin@<version>`):

```
curl -sL "https://github.com/orin-dx/firkin/releases/download/firkin@<version>/firkin-<target>.tar.gz" | tar -xz
```

Targets: `aarch64-apple-darwin`, `x86_64-apple-darwin`, `aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-gnu`. The archive holds `firkin` and its short alias `frk`.

**npm**, for Vite and Rolldown projects (the native addon arrives as a platform package):

```
npm install --save-dev @orin-dx/firkin
```

**proto**, for moon workspaces: a TOML plugin pointing at the release assets, as Callisto does. Releases publish `.sha256` files so the plugin can verify them.

## Try it

Generate barrels for the current project:

```
$ firkin generate
wrote src/index.ts (42 exports)
unchanged src/server.ts (9 exports)
warn src/components/Button.tsx: imports its own barrel src/index.ts
help: firkin explain src/components/Button.tsx
```

Every run ends with totals: barrels written, unchanged and files skipped by reason. In CI, check that nothing is stale and write nothing:

```
$ firkin verify
stale src/index.ts
  + Tooltip
  - OldThing
help: firkin generate to update
```

Ask why something happened:

```
$ firkin explain
tsconfig: tsconfig.build.json (extends @org/tsconfig/library.json)
type_format: declaration (default)
strip_internal: true (tsconfig stripInternal)
specifier_extension: js (moduleResolution nodenext, package type module)
entries: index=src/index.ts (firkin.toml)
files: 214 matched, 31 excluded (tests 12, stories 9, tsconfig exclude 10)
```

`firkin explain src/Button.stories.tsx` answers for one file: included or excluded, the rule that decided, and which barrel exports it.

## What a barrel looks like

Given `button.ts` (a value `Button`), `types.ts` (types `ButtonProps` and `ButtonSlots`) and `utils.ts` (a value `clamp`), the default `declaration` format writes:

```ts
export { Button } from "./button";
export type { ButtonProps, ButtonSlots } from "./types";
export { clamp } from "./utils";
```

`type_format = "modifier"` writes one line per file instead, for example `export { Comp, type CompProps, Size } from "./component";`. Files sort by relative path, names sort case-insensitively, and a name exported by two files goes to the first one with a warning for the other. Under `nodenext` in an ESM package, every specifier gains `.js`.

## How tsconfig drives it

| firkin setting | Derived from |
| --- | --- |
| Which files are scanned | `files`, `include`, `exclude`, following TypeScript's rules for `extends`, `${configDir}` and defaults |
| Output directories excluded | `outDir`, `declarationDir` |
| `strip_internal` default | `compilerOptions.stripInternal` |
| Specifier style | `moduleResolution`, `module`, `allowImportingTsExtensions`, `rewriteRelativeImportExtensions`, and the nearest `package.json` `type` |
| Star re-exports through aliases | `paths`, `baseUrl` |
| Project graph in a monorepo | `references` |

Precedence, highest first: CLI flag, project `firkin.toml`, workspace `[defaults]`, tsconfig, built-in default. An explicit setting always wins, and a missing tsconfig value is never an error.

| `moduleResolution` | In an ESM file | Written |
| --- | --- | --- |
| `bundler` | Extensionless allowed | `./button` |
| `node`, `node10`, `classic` | Extensionless | `./button` |
| `node16`, `nodenext`, ESM (`type: module` or `.mts`) | Extension required | `./button.js` |
| `node16`, `nodenext`, CJS | Extensionless allowed | `./button` |

`specifier_extension` can be forced to `none`, `js` or `ts`. This table is written from the TypeScript documentation and is confirmed against `tsc --noEmit` in the test fixtures before it ships.

## Configuration

Most projects need no `firkin.toml`. When you do need one, it is TOML. There is no `package.json` field and no `firkin.config.ts`, because a Rust CLI should not need a JavaScript runtime to read its config ([ADR 0002](docs/adr/0002-toml-config-and-no-script-config.md)).

```toml
tsconfig = "tsconfig.build.json"     # default: nearest tsconfig.json
type_format = "declaration"          # declaration | modifier
specifier_extension = "auto"         # auto | none | js | ts
cycles = "warn"                      # warn | error | off
exclude = ["**/*.stories.*", "**/__fixtures__/**"]
skip = ["icons"]                     # entries another tool owns

[entries]
index = "src/index.ts"
server = "src/server.ts"
"icons/brands" = "src/icons/brands/index.ts"

[entry."icons/brands"]
depth = "directory-modules"          # recursive | shallow | directory-modules
```

Unknown keys are errors that name the closest valid key. `firkin schema` prints a JSON Schema for editor completion, generated from the same Rust types the loader uses. All keys are in [`docs/spec/06-config.md`](docs/spec/06-config.md).

Depth modes: `recursive` (every matching file), `shallow` (the directory only) and `directory-modules` (stop at any subdirectory that has its own `index.ts` or `index.tsx` and export that as the module).

By default, file names containing `.test.`, `.stories.` or `.spec.`, and `.d.ts` files, are left out, along with `node_modules`, `dist`, `build`, `.git` and similar directories.

## Vite and Rolldown

The plugins regenerate barrels on the first build and on save, and they invalidate only what changed.

```
@orin-dx/firkin/vite-plugin
@orin-dx/firkin/rolldown-plugin
```

They take the same options as `firkin.toml`, camelCased (`typeFormat`, `stripInternal`, `specifierExtension`, `entries`), and an option overrides the file per key. With neither set, the entries come from `build.lib.entry` (Vite) or `input` (Rolldown). The exact import shape is fixed in milestone M4.

## Monorepos

```
firkin generate --workspace
firkin verify --workspace
```

Firkin finds the workspace root (`.moon/workspace.yml`, `pnpm-workspace.yaml` or a `package.json` with `workspaces`), treats every directory with a `package.json` and a `tsconfig.json` as a project, and runs them in parallel in one process with a shared parse cache. Results are reported in sorted path order whatever the thread count. One failing project does not stop the others. Two projects writing the same output path is an error, reported up front.

There is no moon extension. moon calls the binary as a task, and one inherited file covers every TypeScript project:

```yaml
# .moon/tasks/typescript.yml
tasks:
  barrels:
    command: firkin
    args: [generate]
    inputs: ["src/**/*", "tsconfig*.json", "firkin.toml", "package.json"]
    outputs: ["src/index.ts"]
    options: { runInCI: false }
  barrels-check:
    command: firkin
    args: [verify]
    inputs: ["src/**/*", "tsconfig*.json", "firkin.toml", "package.json"]
```

`export * from "@scope/ui"` where `@scope/ui` is a workspace package is a warning by default and the names are omitted. `follow = "workspace"` resolves it through `paths`, `references` or `package.json` `exports`, at the cost that a change in the other package makes this barrel stale. Design: [`docs/spec/05-monorepo.md`](docs/spec/05-monorepo.md).

## For agents

1. Run `firkin generate --format toon` once. The summary line has the totals, so the output usually answers without opening files.
2. Read the `help` lines. They are commands, not prose: `firkin explain <path>`, `firkin generate`.
3. When a file is missing from a barrel, run `firkin explain <path>`. It names the rule that excluded it.
4. In CI, run `firkin verify`. Exit 1 means stale, and the diff lists what is missing and what is extra.
5. In a monorepo, add `--workspace` instead of calling it once per package.

Lists are cut at 50 rows by default, with a count and the flag that brings the rest back.

## Diagnostics

Every diagnostic has a level (`error`, `warn`, `info`), a stable dotted code, one sentence naming the cause and the fix, and structured fields for JSON output. They are sorted by file, code and message.

| Code | Level | Means |
| --- | --- | --- |
| `cycle.export-star` | warn | `export *` chain loops back on itself. The message lists the chain |
| `cycle.barrel-self-import` | warn (info for `import type`) | A file inside a barrel imports that barrel |
| `star.unresolved` | warn | `export * from "pkg"` names cannot be listed |
| `star.missing-target` | warn | `export * from "./x"` points at a file that does not exist |
| `scan.invalid-pattern` | warn | An exclude pattern did not compile and was ignored |
| `entries.unmapped` | warn | A `package.json` export could not be mapped back to source |
| `workspace.output-collision` | error | Two projects write the same output path |
| `derived.*` | info | Why a derived value was chosen. Shown with `--verbose` and in `explain` |

`cycles = "error"` makes cycle diagnostics exit 1, for CI.

## Commands and options

| Command | Does |
| --- | --- |
| `firkin generate` (default) | Regenerate barrels, write what changed, report diagnostics |
| `firkin verify` | The same pipeline, writes nothing, exits 1 if a barrel is stale. `generate --check` is an alias |
| `firkin explain [PATH]` | Resolved settings with sources, or why one file is in or out |
| `firkin watch` | Regenerate on change under entry territories |
| `firkin init` | Write a minimal `firkin.toml` from what it finds |
| `firkin schema` | Print the JSON Schema for `firkin.toml` |

| Flag | Meaning |
| --- | --- |
| `--cwd DIR` | Project directory (default: current) |
| `--workspace`, `--all` | Every project under the workspace root. `--root DIR` overrides the root |
| `--config PATH` | Use this `firkin.toml` |
| `--entry NAME=PATH`, `--skip NAME` | Add, override or skip an entry. Repeatable. Entry paths must stay inside `--cwd` |
| `--type-format declaration\|modifier` | Barrel line format |
| `--strip-internal`, `--no-strip-internal` | Override the tsconfig-derived default |
| `--specifier-extension auto\|none\|js\|ts` | Override the derived specifier style |
| `--cycles warn\|error\|off` | Cycle diagnostic severity |
| `--format text\|json\|toon` | Output format. JSON field names are camelCase and permanent after 1.0 |
| `--verbose`, `--quiet` | Include `derived.*` diagnostics, or errors only |

Unknown flags are errors. A typo such as `--tyype-format` is never accepted.

**Exit codes.** `0`: success, or nothing stale in `verify`. `1`: `verify` found a stale barrel, or an error-level diagnostic fired. `2`: usage or config error.

## What it does not do

- **Per-directory `index.ts` files or nested `export * from "./sub"` chains.** `directory-modules` stops at real module boundaries, which is the better model.
- **Whole-package import cycles.** Use `oxlint`'s `import/no-cycle`. Firkin reports only cycles a barrel causes.
- **Format generated files.** Run your formatter in a pre-commit hook if you want one.
- **Lint bundle size.** `oxlint`'s `no-barrel-file` covers the common case.
- **Vue or Svelte single-file components, `.js` and `.jsx` sources, or Windows.** Out of scope until demanded (Windows is out of scope). A project with `allowJs` gets an info diagnostic saying so.
- **Run a persistent index or daemon.** Runs are stateless. `watch` and the Node addon keep a parse cache for the life of the process only.

## How it differs

| Tool | Approach | Where firkin differs |
| --- | --- | --- |
| barrelsby | Directory walk, text-based export detection, unmaintained | AST-accurate type vs value exports, boundary-aware directory modules, verify mode |
| ctix | TypeScript compiler API, per-directory create mode | Native speed, no compiler dependency, peer-aware multi-entry, cycle diagnostics |
| `oxlint` `no-barrel-file`, `import/no-cycle` | Lint rules that flag barrels and cycles | Complementary. Firkin generates barrels and reports the cycles they cause |

## Roadmap

| Milestone | Delivers |
| --- | --- |
| M0 (current) | Scaffold, decisions, and five spikes that check OXC and `oxc_resolver` assumptions |
| M1 | Parity with the earlier Rust barrel tool: scanner, analyzer, generator, writer, verify, CLI |
| M2 | tsconfig file set, `stripInternal`, `paths`, `explain`, `firkin.toml`, `firkin schema` |
| M3 | Specifier extension auto-detection, cycle diagnostics, silent-drop fixes |
| M4 | Node addon, Vite and Rolldown plugins |
| M5 | Release wiring through Callisto, proto plugin, checksums |
| M6 | Monorepo mode, moon tasks, `follow = "workspace"` |
| M7 | `watch`, `init`, polish |

Targets, not measurements: a warm full pipeline on a 235-file tree at or under 4 ms median, and `verify --workspace` on an unchanged 50-package workspace in under a second.

## Docs

| File | Covers |
| --- | --- |
| [ARCHITECTURE.md](ARCHITECTURE.md) | How it is built |
| [PRINCIPLES.md](PRINCIPLES.md) | Design tenets and non-goals |
| [`docs/spec/`](docs/spec/README.md) | The implementation spec and build plan |
| [`docs/adr/`](docs/adr/README.md) | Decisions that are expensive to reverse |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Setup, commands, changesets |
| [AGENTS.md](AGENTS.md) | Rules for any coding agent working in this repo |

## Name

A firkin is a small cask, a quarter of a barrel. The binary is `firkin`, and `frk` is a short alias.

## License

MIT. See [`LICENSE`](LICENSE).
