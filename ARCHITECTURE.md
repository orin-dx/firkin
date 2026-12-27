<h1 align="center">Firkin Architecture</h1>

<p align="center">Pipeline, crate map and the invariants every change must preserve.</p>

---

Nothing here is built yet. Each part says which milestone builds it ([roadmap](README.md#roadmap)), and the behavior is specified in [`docs/spec/`](docs/spec/README.md). Where a decision is expensive to reverse it has an ADR in [`docs/adr/`](docs/adr/README.md), all Accepted.

## Invariants

1. **Safe Rust only.** `unsafe_code = "deny"` workspace-wide. Only `crates/firkin-napi` may `#[allow]` it, at the FFI edge, because `napi-derive` injects it. That is why the lint is `deny` and not `forbid`.
2. **Parse once, own everything.** Each file is parsed once per run (once per process in `watch` and the Node addon). An analysis result is owned data. No AST node or reference into the parser's arena escapes the per-file analysis, so results cross threads and outlive the parse.
3. **One tsconfig walker.** tsconfig is read in one function, in `crates/firkin`, through `oxc_resolver` ([ADR 0001](docs/adr/0001-rust-core-reads-tsconfig-through-oxc-resolver.md)). `tsc` is the test oracle and never a runtime dependency. The JavaScript side never reads tsconfig.
4. **Determinism.** The same input gives the same bytes on any machine and any thread count. Files, exports, diagnostics and projects are sorted before they are emitted, and serialized maps are `BTreeMap`. Walk order and thread scheduling never reach the output.
5. **Never drop silently.** Every skipped file, unresolved star re-export, cut list or ignored pattern carries a count or a diagnostic. An unknown config key or enum value is an error that names it. Nothing falls back to a default without saying so.
6. **One write primitive.** A barrel is written only when its LF-normalized content differs from the file on disk, through a temp file in the same directory and a rename. A CRLF-versus-LF difference never causes a write, since a spurious write re-triggers file watchers.
7. **Core types are not wire types.** Result types in the core do not derive `Serialize`. The output layer maps them to camelCase wire types, and the CLI's JSON, the plugins' logs and the Node addon all render from those.
8. **Agent output goes through michi.** Sections, `AgentResponse`, TOON lists, structured errors and hints come from `michi-core`. They are never hand-rolled.
9. **User-facing errors are diagnosable.** They derive `miette::Diagnostic` with a code and a fix. Library errors are one `thiserror` enum, `FirkinError`, composed with `#[from]` and `#[source]`, and file I/O failures are a structured `FileIoError`.
10. **The NAPI edge is contained.** Every entry point runs inside the suite's panic-containment helper, converts options once through a single `TryFrom`, and returns either a value or a real `Error`. Every option the binding accepts is read, and a property test shows each one changes output.
11. **macOS and Linux only.** Four targets: `aarch64` and `x86_64` for both.

Licensing: firkin is MIT. `michi-core`, which the output layer uses, is FSL-1.1-MIT.

## Pipeline

```mermaid
%%{init: {'theme': 'base', 'flowchart': {'curve': 'basis', 'nodeSpacing': 40, 'rankSpacing': 56}, 'themeVariables': {'fontFamily': 'Inter, ui-sans-serif, system-ui, sans-serif', 'fontSize': '14px', 'lineColor': '#94a3b8', 'edgeLabelBackground': '#ffffff'}}}%%
flowchart TD
    classDef input fill:#eef2ff,stroke:#6366f1,stroke-width:2px,color:#1e1b4b,rx:8px,ry:8px;
    classDef config fill:#dbeafe,stroke:#2563eb,stroke-width:2px,color:#1e3a8a,rx:8px,ry:8px;
    classDef engine fill:#f5f3ff,stroke:#8b5cf6,stroke-width:2px,color:#4c1d95,rx:8px,ry:8px;
    classDef cache fill:#fffbeb,stroke:#f59e0b,stroke-width:2px,color:#78350f,rx:8px,ry:8px;
    classDef output fill:#ecfdf5,stroke:#10b981,stroke-width:2px,color:#064e3b,rx:8px,ry:8px;

    subgraph P1 [" PHASE 1: RESOLVE SETTINGS "]
        F["<b>CLI flags</b><br/>one run"]:::input
        T["<b>firkin.toml</b><br/>project, then workspace defaults"]:::input
        C["<b>tsconfig.json</b><br/>read once through oxc_resolver"]:::input
        R["<b>ResolvedSettings</b><br/>every value carries its source"]:::config
        F --> R
        T --> R
        C --> R
    end

    subgraph P2 [" PHASE 2: PLAN (PURE, VIA SESSION) "]
        S["<b>Scan</b><br/>tsconfig file set, entry territory, default floor, peer boundaries"]:::engine
        A["<b>Analyze</b><br/>OXC module record, rayon map_init allocator reuse, owned exports"]:::engine
        SES[("<b>Session</b><br/>ParseCache (mtime+len + BLAKE3) + ResolverCache")]:::cache
        G["<b>Generate</b><br/>sort, dedupe, header, format, specifier style"]:::engine
        PL["<b>ProjectPlan</b><br/>config provenance, file decisions, expected barrels, diagnostics"]:::config
        S --> A
        A <--> SES
        A --> G
        S --> PL
        G --> PL
    end

    subgraph P3 [" PHASE 3: CONSUME PLAN "]
        W["<b>Generate (write)</b><br/>overwrite guard, atomic write on change"]:::output
        V["<b>Verify</b><br/>parse existing barrel with OXC, diff against plan"]:::output
        E["<b>Explain</b><br/>print provenance and file decisions from plan"]:::output
    end

    subgraph P4 [" PHASE 4: REPORT "]
        D["<b>Diagnostics</b><br/>level, code, message, fields; sorted"]:::cache
        O["<b>Output layer</b><br/>michi: text, json, toon"]:::output
        D --> O
    end

    R --> S
    PL --> W
    PL --> V
    PL --> E
    PL -.-> D
    W --> O
    V --> O
    E --> O

    style P1 fill:#fafafa,stroke:#cbd5e1,stroke-width:1.5px,stroke-dasharray: 4 4,rx:10px,ry:10px
    style P2 fill:#fafafa,stroke:#cbd5e1,stroke-width:1.5px,stroke-dasharray: 4 4,rx:10px,ry:10px
    style P3 fill:#fafafa,stroke:#cbd5e1,stroke-width:1.5px,stroke-dasharray: 4 4,rx:10px,ry:10px
    style P4 fill:#fafafa,stroke:#cbd5e1,stroke-width:1.5px,stroke-dasharray: 4 4,rx:10px,ry:10px
```

Every stage returns diagnostics instead of aborting. A failure in one entry is an error result for that entry, and the others still run. Detail per stage:

| Stage | Behavior | Spec | Milestone |
| --- | --- | --- | --- |
| Settings | Precedence: flag, project `firkin.toml`, workspace `[defaults]`, tsconfig, built-in default. Lists replace, they do not merge. `firkin.toml` `extends` is deferred past v0.1 | [06](docs/spec/06-config.md) | M1, M2 |
| tsconfig | `oxc_resolver` owns `extends` (`extended_paths()`), `paths`, and module resolution; firkin's single Rust loader reads additional compiler/file-set fields along that chain with TypeScript rules and TS 7.0/7.1 defaults | [03](docs/spec/03-tsconfig.md) | M2 |
| Scanner | `.ts` and `.tsx` under the entry's source directory, intersected with the tsconfig set, then the default floor (tests, stories, specs, `.d.ts`) and a fixed deny list. Output sorted by relative path | [02](docs/spec/02-baseline-behavior.md#scanner) | M1 |
| Analyzer | Classifies exports from OXC's module record using per-thread `Allocator::reset()` via `rayon` `map_init`: type versus value, declaration-merging upgrade, overloads, destructuring, aliases, `default` never through a star. Follows `export *` with a visited set and a call stack | [02](docs/spec/02-baseline-behavior.md#analyzer) | M1 |
| Generator | Relative-path specifiers, `/index` stripped, first-file-wins dedupe, 1-line generated header (`header = true` default), `declaration` or `modifier` lines, case-insensitive name sort. Specifier extension follows `moduleResolution` | [02](docs/spec/02-baseline-behavior.md#generator), [03](docs/spec/03-tsconfig.md#specifier-extensions) | M1, M3 |
| Plan consumers | `plan` computes a pure `ProjectPlan` (config provenance, file decisions, expected barrel content, diagnostics). `generate` checks the non-barrel overwrite guard (`--force` overrides) and writes atomically on change; `verify` parses the existing barrel with OXC and diffs; `explain` prints provenance and file decisions | [02](docs/spec/02-baseline-behavior.md#writer), [07](docs/spec/07-cli-and-output.md) | M1 |

### Unified `Session` and pure `ProjectPlan`

Every execution mode — single-project CLI, `--workspace`, `watch`, and NAPI — runs through one `Session` holding two process-lifetime caches:

- **`ParseCache`**: keyed by canonical path plus `strip_internal`. Stores owned export lists and every transitively visited star re-export dependency with `(mtime, len)` and a BLAKE3 content hash captured at read time. Lookups clone a reference-counted entry under a read lock and release the lock before touching the file system. A matching `(mtime, len)` takes the fast path; a mismatch re-reads and checks the BLAKE3 hash, closing the read-then-stat race and avoiding re-parsing on touch-only edits.
- **`ResolverCache`**: one `oxc_resolver` instance per tsconfig path, shared across entries and workspace projects.

Within a `Session`, `plan(project)` is pure with respect to the workspace on disk: it resolves settings with provenance, records why each scanned file was included or excluded, computes the expected barrel content for every entry, and collects diagnostics into a `ProjectPlan`. The commands are thin consumers of that plan:

- `generate` applies the safe overwrite guard (refusing to overwrite an existing file with hand-written non-export statements unless `--force` is set) and writes changed barrels atomically.
- `verify` parses each existing barrel with OXC and diffs it against the plan's expected exports.
- `explain` prints the plan's config provenance and per-file decisions directly.

Because `generate`, `verify`, and `explain` share one `ProjectPlan`, they cannot drift on file selection, specifier style, or diagnostics.

### Peer entries

A package can have several entries. For each peer, directories are compared by path component, never by string prefix (`src/foo` does not match `src/foobar`). A peer strictly inside this entry's directory adds an exclusion for that subtree, a peer in the same directory adds its output file to the dropped list, and a disjoint peer has no effect. Exclusions are path-rooted, not name-matched at any depth, so a peer at `src/hooks/` no longer hides `src/utils/hooks/legacy.ts`. A skipped entry is not written, but its territory still blocks the live ones.

### Cycles

Barrel-induced only ([ADR 0003](docs/adr/0003-cycle-scope-is-barrel-induced-cycles.md)). Level 1 is an `export *` loop, found for free from the analyzer's visited set plus a call stack, with one diagnostic per distinct cycle. Level 1b is a file that imports its own barrel, found by resolving each import specifier with `oxc_resolver` and checking it against the entry's output path. A whole-package import graph is not built. If one ever is, it uses `michi-graph`, not `petgraph`.

## Crate and package map

```mermaid
%%{init: {'theme': 'base', 'flowchart': {'curve': 'basis', 'nodeSpacing': 40, 'rankSpacing': 56}, 'themeVariables': {'fontFamily': 'Inter, ui-sans-serif, system-ui, sans-serif', 'fontSize': '14px', 'lineColor': '#94a3b8', 'edgeLabelBackground': '#ffffff'}}}%%
flowchart TD
    classDef rust fill:#f5f3ff,stroke:#8b5cf6,stroke-width:2px,color:#4c1d95,rx:8px,ry:8px;
    classDef node fill:#ecfdf5,stroke:#10b981,stroke-width:2px,color:#064e3b,rx:8px,ry:8px;
    classDef ext fill:#eef2ff,stroke:#6366f1,stroke-width:2px,color:#1e1b4b,rx:8px,ry:8px;

    subgraph JS [" NODE SURFACE "]
        PKG["<b>@orin-dx/firkin</b><br/>Vite and Rolldown plugins, loader, native bin launcher"]:::node
        PLAT["<b>Platform packages</b><br/>@orin-dx/firkin-&lt;os&gt;-&lt;arch&gt;, .node addon + native firkin bin"]:::node
    end

    subgraph RS [" RUST "]
        NAPI["<b>crates/firkin-napi</b><br/>cdylib, panic-contained entry points (no CLI deps)"]:::rust
        LIB["<b>crates/firkin</b><br/>library, and the CLI behind feature <code>cli</code>"]:::rust
    end

    subgraph EXT [" EXTERNAL "]
        OXC["<b>OXC</b><br/>parser, ast, span, allocator"]:::ext
        RES["<b>oxc_resolver</b><br/>tsconfig, paths, module resolution"]:::ext
        MICHI["<b>michi-core</b><br/>TOON, sections, hints, NAPI support"]:::ext
    end

    PKG --> PLAT
    PLAT -. loads .-> NAPI
    NAPI --> LIB
    LIB --> OXC
    LIB --> RES
    LIB --> MICHI

    style JS fill:#fafafa,stroke:#cbd5e1,stroke-width:1.5px,stroke-dasharray: 4 4,rx:10px,ry:10px
    style RS fill:#fafafa,stroke:#cbd5e1,stroke-width:1.5px,stroke-dasharray: 4 4,rx:10px,ry:10px
    style EXT fill:#fafafa,stroke:#cbd5e1,stroke-width:1.5px,stroke-dasharray: 4 4,rx:10px,ry:10px
```

| Part | Purpose | Milestone |
| --- | --- | --- |
| `crates/firkin` | The library: scanner, analyzer, generator, writer, verify, config, tsconfig, diagnostics. With feature `cli`, the `firkin` and `frk` binaries and the output layer | M0 scaffold, M1 |
| `crates/firkin-napi` | The only crate allowed `unsafe` (FFI glue). Separate from the library so the library never depends on napi, and free of CLI deps (`clap`, terminal formatting) | M4 |
| `packages/firkin` | `@orin-dx/firkin`: types, a `defineConfig` helper, `./vite-plugin`, `./rolldown-plugin`, and a `firkin` bin launcher that execs the platform native binary | M4 |
| `packages/platform/*` | Generated platform packages holding the `.node` addon and the native `firkin` binary, installed as optional dependencies | M5 |

It is one library crate with a `cli` feature, not a core crate plus an agent crate, following monokl. The line between core (plumbing, no serde on result types) and the agent layer (michi, budgets, wire types) is enforced by a test, not by a crate split.

## Node surface

The addon exports `generate`, `verify` and `explain`. Each call is stateless from the caller's view, backed by the process-lifetime `Session` so repeated calls from a dev server stay cheap. The `firkin` bin in `@orin-dx/firkin` launches the native `firkin` binary shipped in `@orin-dx/firkin-<platform>` alongside the `.node` addon, eliminating Node startup overhead and keeping `crates/firkin-napi` free of CLI dependencies.

Options cross the boundary as a flat object of primitives, strings, string lists and maps of those, converted once. An unrecognized enum string is an error naming the value. This rule exists because the predecessor's worst regression was a rename in the JavaScript-to-Rust mapping that hard-coded per-entry configuration to `None`, so plugin users' depth and excluded-directory settings were silently ignored until the output diverged.

The loader resolves the platform package with `createRequire`, checks the exported functions exist, and throws an error naming the missing package and the fix. A conformance test calls the same lookup function production uses.

**Vite plugin** (`firkin`, `enforce: "pre"`). `config` normalizes `build.lib.entry` (string, array or record) into entries and computes their parent directories as territories. `buildStart` generates and invalidates changed barrels in the module graph. `handleHotUpdate` ignores changes outside every territory and otherwise regenerates, which is the incremental dev loop. Territory checks compare by path component.

**Rolldown plugin** (`firkin`). `buildStart` (order `pre`) normalizes `input` and returns early if nothing relevant changed. `watchChange` sets a pending flag only for ids under a territory. The flag starts true, so the first build always runs. If generate throws, the flag is restored so the next build retries; without that, one failure would suppress every later run.

## Monorepo

```mermaid
%%{init: {'theme': 'base', 'flowchart': {'curve': 'basis', 'nodeSpacing': 40, 'rankSpacing': 48}, 'themeVariables': {'fontFamily': 'Inter, ui-sans-serif, system-ui, sans-serif', 'fontSize': '14px', 'lineColor': '#94a3b8', 'edgeLabelBackground': '#ffffff'}}}%%
flowchart LR
    classDef input fill:#eef2ff,stroke:#6366f1,stroke-width:2px,color:#1e1b4b,rx:8px,ry:8px;
    classDef engine fill:#f5f3ff,stroke:#8b5cf6,stroke-width:2px,color:#4c1d95,rx:8px,ry:8px;
    classDef cache fill:#fffbeb,stroke:#f59e0b,stroke-width:2px,color:#78350f,rx:8px,ry:8px;
    classDef output fill:#ecfdf5,stroke:#10b981,stroke-width:2px,color:#064e3b,rx:8px,ry:8px;

    ROOT["<b>Workspace root</b><br/>.moon/workspace.yml, pnpm-workspace.yaml, or package.json workspaces"]:::input
    DISC["<b>Discovery</b><br/>ignore-crate walk; project = package.json + tsconfig.json; sorted by path"]:::engine
    subgraph PAR [" PROJECTS IN PARALLEL "]
        P1["<b>project a</b><br/>pipeline"]:::engine
        P2["<b>project b</b><br/>pipeline"]:::engine
        P3["<b>project c</b><br/>pipeline"]:::engine
    end
    SH[("<b>Session</b><br/>shared ParseCache + ResolverCache")]:::cache
    REP["<b>Report</b><br/>grouped per project, sorted path order, exit 1 if any is stale"]:::output

    ROOT --> DISC --> P1
    DISC --> P2
    DISC --> P3
    P1 <--> SH
    P2 <--> SH
    P3 <--> SH
    P1 --> REP
    P2 --> REP
    P3 --> REP

    style PAR fill:#fafafa,stroke:#cbd5e1,stroke-width:1.5px,stroke-dasharray: 4 4,rx:10px,ry:10px
```

Same model as Callisto's [ADR 0006](https://github.com/orin-dx/callisto): one native binary and no moon WASM extension. A WASM extension would duplicate the command surface, force moon-only seams into the core, add a second release artifact and pull wasmtime into the dependency tree. moon calls `firkin` as a task, and the only moon awareness is treating `.moon/` as a root marker and skipping it during discovery. Discovery walks the tree rather than reading moon's `projects` globs, so it works for pnpm and npm workspaces with no moon. Running `firkin` at a workspace root with no `src/` directory auto-enables `--workspace`.

A project's scan never enters a nested project's directory, and two projects writing the same output path is `workspace.output-collision`, detected before anything runs. Cross-package star re-exports emit `star.unresolved` (`follow = "never"`); `follow = "workspace"` is deferred past v0.1 because following another package's source makes this barrel stale whenever that one changes. Workspace discovery sits behind a small trait so a second provider is additive. Planned for M6.

## Testing and oracles

- **Fixtures.** Ten parity fixtures carried over from the predecessor and sixteen new tsconfig, specifier, cycle and monorepo fixtures, each with a golden barrel that must match byte for byte.
- **`tsc` as oracle.** `tsc --listFilesOnly` must equal the computed file set, `tsc --showConfig` must match the fields firkin reads, and `tsc --noEmit` on a generated barrel proves the specifiers resolve under the fixture's `moduleResolution`. This is what validates the specifier table.
- **Properties.** Sixteen invariants, including determinism across thread counts and walk orders, write-only-on-change, and a check that every option the binding accepts changes the output.
- **Benchmarks.** A warm full pipeline on a 235-file synthetic tree, targeted at or under 4 ms median, and `verify --workspace` on a 50-package fixture.

Details: [`docs/spec/09-testing.md`](docs/spec/09-testing.md).

## Open and planned

| Item | Status |
| --- | --- |
| Exact `oxc_resolver` `TsConfig` API exposure at the pinned version | Spike 0.1 verifies ([03](docs/spec/03-tsconfig.md#using-oxc_resolver)) |
| Exact OXC module-record field names and how `import type` is marked | Spike 0.2 |
| Panic containment and error flattening from `michi-core` | Spike 0.3 |
| `ignore` crate glob semantics against TypeScript's | Spike 0.4 |
| Specifier table confirmed against `tsc`/`tsgo` | M3 fixtures |
| `entries = "package-json"` | Spike 6.1, M6 |
| `follow = "workspace"` and `firkin.toml` `extends` | Deferred past v0.1 |

## Out of scope

Full list and reasons in [PRINCIPLES.md](PRINCIPLES.md#non-goals). In short: no per-directory `index.ts` mode, no nested star chains, no whole-package import graph, no script or `package.json` config, no formatting of generated files, no persistent index or daemon, no tree-sitter, and no Windows.

## Not covered here

- Rules for agents working in the repo: [AGENTS.md](AGENTS.md).
- Setup, commands and changesets: [CONTRIBUTING.md](CONTRIBUTING.md).
- The research behind the decisions, including competitors, config formats and naming: [`docs/spec/11-research-and-decisions.md`](docs/spec/11-research-and-decisions.md).
