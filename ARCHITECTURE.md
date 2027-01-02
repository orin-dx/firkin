<h1 align="center">Firkin Architecture</h1>

<p align="center">Pipeline, crate map and the invariants every change must preserve.</p>

---

Core Rust engine (`crates/firkin`), NAPI-RS bindings (`crates/firkin-napi`), and `@orin-dx/firkin` plugins and CLI launcher (`packages/firkin`) are implemented. Behavioral details live in [`docs/spec/`](docs/spec/README.md); architectural decisions live in [`docs/adr/`](docs/adr/README.md).

## Invariants

1. **Safe Rust only.** `unsafe_code = "deny"` workspace-wide. Only `crates/firkin-napi` may `#[allow]` it, at the FFI edge, because `napi-derive` injects it. That is why the lint is `deny` and not `forbid`.
2. **Parse once, own everything.** Each file is parsed at most once per analyze pass, one pass per entry barrel, so a workspace plan parses a file at most once per project that reaches it (and `watch` and the Node addon reuse an unchanged file's parse across runs). An analysis result is owned data. No AST node or reference into the parser's arena escapes the per-file analysis, so results cross threads and outlive the parse.
3. **One tsconfig walker.** tsconfig is read in one function, in `crates/firkin`, through `oxc_resolver` ([ADR 0001](docs/adr/0001-rust-core-reads-tsconfig-through-oxc-resolver.md)). `tsc` is the test oracle and never a runtime dependency. The JavaScript side never reads tsconfig.
4. **Determinism.** The same input gives the same bytes on any machine and any thread count. Files, exports, diagnostics and projects are sorted before they are emitted, and serialized maps are `BTreeMap`. Walk order and thread scheduling never reach the output.
5. **Never drop silently.** Every skipped file, unresolved star re-export, cut list or ignored pattern carries a count or a diagnostic. An unknown config key, enum value or entry name is an error that names it. Nothing falls back to a default without saying so.
6. **One write primitive.** A barrel is written only when its LF-normalized content differs from the file on disk, through a temp file in the same directory, flushed with `sync_all`, then a rename. A new file gets mode `0o666` minus the umask; an overwritten one keeps its mode. A CRLF-versus-LF difference never causes a write, since a spurious write re-triggers file watchers. Every output's canonical parent directory must be inside the canonical project root, so a symlinked `src` cannot carry a write outside it (`firkin::config::entry_escape`).
7. **Core types are not wire types.** Result types in the core do not derive `Serialize`. The output layer maps them to camelCase wire types, and the CLI's JSON, the plugins' logs and the Node addon all render from those.
8. **Agent output goes through michi.** Sections, `AgentResponse`, TOON lists, structured errors and hints come from `michi-core`. They are never hand-rolled.
9. **User-facing errors are diagnosable.** They derive `miette::Diagnostic` with a code and a fix. Library errors are one `thiserror` enum, `FirkinError`, composed with `#[from]` and `#[source]`, and file I/O failures are a structured `FileIoError`.
10. **The NAPI edge is contained.** Every entry point runs inside the panic-containment helper (`contain_panic`, which also wraps the async task's work on the libuv pool), converts options once through a single `TryFrom`, and returns either a value or a real `Error`. Every option the binding accepts is read, and tests show each one changes output.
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
        PL["<b>ProjectPlan</b><br/>config provenance, file decisions, expected barrels and export names, inputs, diagnostics"]:::config
        S --> A
        A <--> SES
        A --> G
        S --> PL
        G --> PL
        G -. "peer barrels from their plans, dependency order" .-> A
    end

    subgraph P3 [" PHASE 3: CONSUME PLAN "]
        W["<b>Generate (write)</b><br/>overwrite guard, atomic write on change"]:::output
        V["<b>Verify</b><br/>parse existing barrel with OXC, diff against planned export names"]:::output
        E["<b>Explain</b><br/>print provenance and file decisions from plan"]:::output
        WA["<b>Watch</b><br/>rebuild when a plan input changes"]:::output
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
    PL --> WA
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

| Stage | Behavior | Spec |
| --- | --- | --- |
| Settings | Precedence: flag/plugin options, project `firkin.toml`, workspace `[defaults]`, tsconfig, built-in default. Lists (`exclude`, `skip`) replace, they do not merge: the most specific layer that sets a list wins whole. A `skip` name or `[entry.<name>]` table that names no entry is `firkin::config::unknown_entry`. In a workspace run a `--skip` name only has to be an entry of one project. `explain` prints the source of every setting, including the tsconfig path and `enabled`. `firkin.toml` `extends` is deferred past v0.1 | [06](docs/spec/06-config.md) |
| tsconfig | `oxc_resolver` owns `extends` (`extended_paths()`), `paths`, and module resolution; firkin's single Rust loader reads additional compiler/file-set fields along that chain with TypeScript rules, `globset` matchers, and TS 7.0/7.1 defaults. Before the resolver loads a chain (it follows `extends` by recursion), an iterative walk measures it and the chain of every config reached through `references`: more than 64 configs on one chain is `firkin::tsconfig::extends_depth`, naming the first config. Circular `extends` counts every config of the cycle | [03](docs/spec/03-tsconfig.md) |
| Scanner | `.ts`, `.tsx`, `.mts`, and `.cts` under the entry's source directory, intersected with the tsconfig set, then the default floor (tests, stories, specs, `.d.ts`, `.d.mts`, `.d.cts`) and a fixed deny list. Output sorted by relative path | [02](docs/spec/02-baseline-behavior.md#scanner) |
| Analyzer | Classifies exports from OXC's module record using per-thread `Allocator::reset()` via `rayon` `map_init`: type versus value, declaration-merging upgrade, overloads, destructuring, aliases, `default` never through a star. Follows `export *` iteratively: an explicit stack holds the current path, so chain depth is bounded by memory; a target still on the path is a cycle and is cut there. A per-pass memo parses each file at most once (one parse per file even when threads race for it) and shares each finished file's star result whenever no cut below it reached a file above it. Planning, generate and verify run on a dedicated `rayon` pool with 16 MiB thread stacks, so a source nested about 20,000 parentheses deep does not overflow OXC's recursive parser; a library caller already on its own `rayon` pool keeps that pool, its thread count and its stack size | [02](docs/spec/02-baseline-behavior.md#analyzer) |
| Generator | Relative-path specifiers, `/index` stripped, dedupe by binding (each binding once, from its declaring file when scanned; a name with two bindings keeps the first, a value before a type, and warns), 1-line generated header (`header = true` default), `declaration` or `modifier` lines, case-insensitive name sort. Specifier extension follows `moduleResolution` | [02](docs/spec/02-baseline-behavior.md#generator), [03](docs/spec/03-tsconfig.md#specifier-extensions) |
| Plan consumers | `plan` computes a pure `ProjectPlan` (config provenance, file decisions, expected barrel content, diagnostics). `generate` checks containment and two overwrite guards (non-barrel target, and an empty plan replacing a barrel that has exports; `--force` overrides both; `export {};` counts as pure and empty) and writes atomically on change; `verify` parses the existing barrel with OXC and diffs; `explain` prints provenance, `depth`, `exclude`, file decisions, and diagnostics | [02](docs/spec/02-baseline-behavior.md#writer), [07](docs/spec/07-cli-and-output.md) |

### Unified `Session` and pure `ProjectPlan`

Every execution mode — single-project CLI, `--workspace`, `watch`, and NAPI — runs through one `Session` holding two process-lifetime caches:

- **`ParseCache`**: keyed by `(canonical_path, Option<tsconfig_path>)`. Each entry is one file's facts, with no entry policy in them: every export's name, kind, origin and `@internal` flag, its `export *` specifiers (each with its own `@internal` flag), its imports, and the `(mtime, len)` and BLAKE3 hash of the bytes they were parsed from. Lookups clone a reference-counted entry under a read lock and release the lock before touching the file system. A matching `(mtime, len)` takes the fast path; a mismatch re-reads and checks the BLAKE3 hash, closing the read-then-stat race and avoiding re-parsing on touch-only edits. A re-parse whose facts equal the cached ones (a function body or comment edit) keeps the cached facts. After each successful plan, entries under the planned project roots that the plan did not read are dropped, so renames and deletes do not grow the cache; files under other projects' roots are kept for those projects' plans. A peer barrel planned in the same run is read from its plan and never enters the cache, whose entries always match the bytes on disk.
- **Policy per pass.** Each analysis pass (one entry) resolves the facts' specifiers and walks export edges afresh, memoized across that pass's roots and threads: `export *` targets, and the files named re-exports name, so every export resolves to its binding (declaring file, local name) with ECMA-262 star semantics. A local or named export shadows a star name; a name two stars bind differently is left out as ambiguous and reported on that file. The walk applies the entry's policy: with `strip_internal` it drops tagged exports and does not follow tagged `export *` declarations, and it never follows an `export *` into the entry's own barrel. Both are counted on the entry (`@internal`, `own barrel`), next to the generator's `export default` and `omit` counts. One entry's settings can therefore never answer for another's, which is what let a shared session keep a barrel's own exports after `entries` changed.
- **`ResolverCache`**: one `oxc_resolver` instance per tsconfig path, shared across entries and workspace projects. A plan that reuses a cached resolver clears its file-system cache first. Within a plan, a miss on a relative, `paths`, `baseUrl`, package `imports` (`#...`) or self-referencing specifier clears it and retries, since a file created since the last lookup can satisfy it; a miss on a builtin or another package's specifier does not. A resolved path that matches a scanned file is normalized lexically, because `oxc_resolver` already returns symlink-resolved paths and the scanner spells names as on disk; any other path goes through `realpath`, which also corrects a specifier written in a different case on a case-insensitive file system.

Within a `Session`, `plan(project)` is pure with respect to the workspace on disk: it resolves settings with provenance, records why each scanned file was included or excluded, computes the expected barrel content for every entry, and collects diagnostics into a `ProjectPlan`. The commands are thin consumers of that plan:

- `generate` re-checks that every output's canonical parent is inside the project root, then applies the overwrite guards unless `--force` is set: it refuses to overwrite a file with hand-written non-export statements (`firkin::write::non_barrel_target`) and to replace a barrel that has exports with an empty one (`firkin::write::empty_barrel`, usually a tsconfig file set that matched nothing). All entries are checked before any is written; changed barrels are then written atomically.
- `verify` parses each existing barrel with OXC and diffs its export names against the plan's `export_names`; it never parses the planned text.
- `explain` prints the plan's config provenance, per-file decisions, and diagnostics directly.

Because `generate`, `verify`, and `explain` share one `ProjectPlan`, they cannot drift on file selection, specifier style, or diagnostics.

### Peer entries

A package can have several entries. For each peer, directories are compared by path component, never by string prefix (`src/foo` does not match `src/foobar`). A peer strictly inside this entry's directory adds an exclusion to `peer_excluded_subtrees`, a peer in the same directory adds its output file to `peer_output_paths`, and a disjoint peer has no effect. Exclusions are path-rooted, not name-matched at any depth, so a peer at `src/hooks/` no longer hides `src/utils/hooks/legacy.ts`. A skipped entry is not written, but its territory still blocks the live ones.

A name that comes back to an entry through a peer barrel, its own barrel or an `export *` cycle has no binding of its own: the barrel takes it from the member that binds it for real, or leaves it out and counts it: as `own barrel`, or as `export * cycle` when only a cycle cut, with no `export *` of the own barrel on the way, hid the name. A source that re-exports a peer barrel takes the peer's exports from the peer's plan in the same run, never from the file on disk, so one `generate` leaves `verify` in sync. The first plan of each entry reads every peer barrel as empty, which records which peers it reads even when their files do not exist yet (a relative specifier, or a tsconfig `paths` or `baseUrl` one, resolves to a planned peer before the file is written). Entries that read a peer are then replanned in dependency order against the peers' current plans until a pass changes no plan. Passes that bring back an earlier state would cycle forever, so they stop there with `plan.peers-unsettled`, as they do after 64 passes; the plan is still deterministic, so `verify` agrees with `generate`. A skipped entry's barrel is read from disk, since another tool owns it.

### Plan inputs and watch

Each `EntryPlan` lists its `inputs`: every file the analysis read or reached through an export edge (a read that failed included), each peer barrel it took from a plan together with that peer's inputs, the directories the scanner listed, the project's `firkin.toml`, `package.json`, tsconfig and `extends` chain, and each path a relative re-export named without finding a file, with its directory. A change to any other path leaves the plan unchanged (invariant 18), except a newly nearer tsconfig or a file a bare or aliased specifier would now resolve to.

`watch` decides relevance from the inputs. A content or metadata change to an input triggers a cycle wherever the file is, including an `export *` target outside the entry directory or outside the project; an input outside every recursive watch is watched through its directory. A content change to any other file does not, so editing a test file beside the sources is quiet. Creates, removes and renames keep the directory rule (a source under an entry territory), because a new file may become an input; tsconfig, `firkin.toml` and `package.json` changes keep their own rules. Writes to barrel outputs never trigger a cycle. A cycle replans the whole target; unchanged files come from the parse cache.

### Cycles

Barrel-induced only ([ADR 0003](docs/adr/0003-cycle-scope-is-barrel-induced-cycles.md)). Level 1 is an `export *` loop, found for free from the analyzer's visited set plus a call stack, with one diagnostic per distinct cycle. Level 1b is a file that imports its own barrel or a peer barrel, found by resolving each import specifier with `oxc_resolver` and checking it against the package's barrel output paths. A whole-package import graph is not built. If one ever is, it uses `michi-graph`, not `petgraph`.

## Crate and package map

```mermaid
%%{init: {'theme': 'base', 'flowchart': {'curve': 'basis', 'nodeSpacing': 40, 'rankSpacing': 56}, 'themeVariables': {'fontFamily': 'Inter, ui-sans-serif, system-ui, sans-serif', 'fontSize': '14px', 'lineColor': '#94a3b8', 'edgeLabelBackground': '#ffffff'}}}%%
flowchart TD
    classDef rust fill:#f5f3ff,stroke:#8b5cf6,stroke-width:2px,color:#4c1d95,rx:8px,ry:8px;
    classDef node fill:#ecfdf5,stroke:#10b981,stroke-width:2px,color:#064e3b,rx:8px,ry:8px;
    classDef ext fill:#eef2ff,stroke:#6366f1,stroke-width:2px,color:#1e1b4b,rx:8px,ry:8px;

    subgraph JS [" NODE SURFACE "]
        PKG["<b>@orin-dx/firkin</b><br/>Vite and Rolldown plugins, loader, native bin launcher"]:::node
        PLAT["<b>Platform packages</b><br/>packages/firkin/npm/* (@orin-dx/firkin-&lt;os&gt;-&lt;arch&gt;), .node addon + native firkin bin"]:::node
    end

    subgraph RS [" RUST "]
        NAPI["<b>crates/firkin-napi</b><br/>cdylib, panic-contained entry points (no CLI deps)"]:::rust
        LIB["<b>crates/firkin</b><br/>library, and the CLI behind feature <code>cli</code>"]:::rust
    end

    subgraph EXT [" EXTERNAL "]
        OXC["<b>OXC</b><br/>parser, ast, span, allocator"]:::ext
        RES["<b>oxc_resolver</b><br/>tsconfig, paths, module resolution"]:::ext
        MICHI["<b>michi-core</b><br/>TOON, sections, hints, structured errors"]:::ext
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

| Part | Purpose |
| --- | --- |
| `crates/firkin` | The library: `scanner`, `analyzer`, `generator`, `file_io`, `verify`, `config`, `tsconfig`, `types`, `error`, `session`, `watch`, `workspace`, `report`, and `output`. With feature `cli`, the `firkin` and `frk` binaries |
| `crates/firkin-napi` | The only crate allowed `unsafe` (macro-generated FFI glue). Separate from the library so the library never depends on napi, and free of CLI deps (`clap`, terminal formatting) |
| `packages/firkin` | `@orin-dx/firkin`: types, `defineConfig`, `./vite-plugin`, `./rolldown-plugin`, shared `controller.ts` (coalesced runs) and `relevance.ts` (input matching), and `firkin` / `frk` bin launcher (`FIRKIN_BIN` override supported) |
| `packages/firkin/npm/*` | Platform package manifests (`darwin-arm64`, `darwin-x64`, `linux-arm64-gnu`, `linux-x64-gnu`) holding the `.node` addon and native `firkin` binary as optional dependencies |

It is one library crate with a `cli` feature, not a core crate plus an agent crate, following monokl. The line between core (plumbing, no serde on result types) and the agent layer (michi, budgets, wire types) is enforced by a test, not by a crate split.

## Node surface

The addon exports `generate`, `generateAsync`, `verify`, `explain`, and `clearCache`. Each call is stateless from the caller's view, backed by the process-lifetime `Session` so repeated calls from a dev server stay cheap. Each resolves its target with `resolve_execution_target`, the CLI's function, as the CLI does without `--workspace` or `--root`: a workspace root with no `src/` and no `[entries]` runs every member, anything else is one project. A bundler fallback entry (`defaultEntries`) counts as an explicit entry, so a Vite library at a workspace root stays one project. `explain` at a workspace root is a usage error naming the fix. A member whose generate fails rejects the call. `generateAsync` runs on the libuv thread pool and returns a `Promise` of the same result. Every entry point runs inside `contain_panic`, because `#[napi(catch_unwind)]` does not cover the pool thread, where an unwinding panic would abort the host. A generate result carries `root` (the directory entry paths are relative to) and `inputs`: the sorted union of every entry plan's `inputs`. The `firkin` / `frk` bin launcher in `@orin-dx/firkin` launches the native `firkin` binary shipped in `@orin-dx/firkin-<platform>` alongside the `.node` addon (or `FIRKIN_BIN` when set), eliminating Node startup overhead and keeping `crates/firkin-napi` free of CLI dependencies.

Options cross the boundary as a flat object of primitives, strings, string lists and maps of those, converted once through `TryFrom<&NapiOptions>`. An unrecognized enum string is an error naming the value.

The loader resolves the platform package with `createRequire`, checks the exported functions exist, and throws an error naming the missing package and the fix. A conformance test calls the same lookup function production uses.

Both plugins call `generateAsync` and decide relevance from the last result's `inputs`, as `watch` does for content edits. Before the first result every event is relevant. A content change is relevant only when the path is an input. A create or remove is relevant when it is a TypeScript source under an input directory, or a config file (`tsconfig*.json`, `firkin.toml`, `package.json`) in a directory at or above an input, since either may become an input. A create under a directory the scanner never enters (`node_modules`, `dist` and the like) is not. Barrels the last run wrote are ignored unless removed. At a workspace root the result also lists `unplannedRoots`, `memberParentDirs` and `workspaceMarkers`: a source or config event under a member that failed to plan is relevant, so fixing its config retries it; so is any event on a marker file, and a config file created or removed in a package directory under a member directory. Events are matched as spelled and canonicalized. No JavaScript code reads tsconfig or resolves a target.

Runs are coalesced: at most one `generateAsync` is in flight, and any request during it marks one follow-up run, so a burst of events costs at most two generates. In build mode a thrown error or an error diagnostic rejects; in serve mode it is logged.

**Vite plugin** (`firkin`, `enforce: "pre"`). `config` and `configResolved` normalize `build.lib.entry` (string, array or record) into low-precedence fallback entries. `buildStart` generates and fails the build on error-level diagnostics. Each run invalidates its changed barrels in the module graph, under the result's `root` and under the root as Vite spells it. `configureServer` subscribes to `add` and `unlink` watcher events; `handleHotUpdate` handles content changes and waits for the run.

**Rolldown plugin** (`firkin`). `buildStart` (order `pre`) normalizes `input` and returns early if nothing relevant changed. `watchChange` sets a pending flag when the id is relevant, reading `create`, `update` and `delete` from its second argument (an absent event is judged as a create). The flag starts true, so the first build always runs. If generate rejects, the flag is restored so the next build retries.

## Monorepo

```mermaid
%%{init: {'theme': 'base', 'flowchart': {'curve': 'basis', 'nodeSpacing': 40, 'rankSpacing': 48}, 'themeVariables': {'fontFamily': 'Inter, ui-sans-serif, system-ui, sans-serif', 'fontSize': '14px', 'lineColor': '#94a3b8', 'edgeLabelBackground': '#ffffff'}}}%%
flowchart LR
    classDef input fill:#eef2ff,stroke:#6366f1,stroke-width:2px,color:#1e1b4b,rx:8px,ry:8px;
    classDef engine fill:#f5f3ff,stroke:#8b5cf6,stroke-width:2px,color:#4c1d95,rx:8px,ry:8px;
    classDef cache fill:#fffbeb,stroke:#f59e0b,stroke-width:2px,color:#78350f,rx:8px,ry:8px;
    classDef output fill:#ecfdf5,stroke:#10b981,stroke-width:2px,color:#064e3b,rx:8px,ry:8px;

    ROOT["<b>Workspace root</b><br/>.moon/workspace.yml, pnpm-workspace.yaml, or package.json workspaces"]:::input
    DISC["<b>Discovery</b><br/>manifest globs or ignore-crate walk; project = package.json + tsconfig.json; sorted by path"]:::engine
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

Same model as Callisto's [ADR 0006](https://github.com/orin-dx/callisto): one native binary and no moon WASM extension. moon calls `firkin` as a task, and the only moon awareness is treating `.moon/` as a root marker and skipping it during discovery. When `.moon/workspace.yml`, `pnpm-workspace.yaml`, or `package.json#workspaces` defines member globs, discovery uses those globs (including negations); otherwise it walks the tree with the `ignore` crate. Running `firkin` at a workspace root with no `src/` directory or `[entries]` auto-enables `--workspace`.

A project's scan never enters a nested project's directory, and two entries writing the same file, in one project or across projects, raise fatal `FirkinError::OutputCollision` (`firkin::workspace::output_collision`) before anything is written. Outputs are compared by canonical parent directory and file name, case-folded, so `src/a/index.ts` and `src/A/index.ts` collide, as they do on APFS. Cross-package star re-exports emit `star.unresolved` (`follow = "never"`); `follow = "workspace"` is deferred past v0.1 because following another package's source makes this barrel stale whenever that one changes.

## Testing and oracles

- **Fixtures and integration tests.** Parity fixtures plus tsconfig, specifier, cycle, CLI, NAPI, and monorepo integration tests, verified byte for byte.
- **`tsc` as oracle.** `tsc --listFilesOnly` matches the computed file set, `tsc --showConfig` matches the fields firkin reads, and `tsc --noEmit` on generated barrels proves specifiers resolve under the fixture's `moduleResolution`.
- **Properties.** Property invariants covering determinism across thread counts and walk orders, write-only-on-change, verify-after-generate sync, and path-component peer boundaries.
- **Bundler E2E and packaging.** Real Vite and Rolldown end-to-end builds, NAPI binding boundary tests, and clean tarball installation checks.
- **Benchmarks.** Warm full pipeline on a 235-file synthetic tree (2.17 ms median) and `workspace_verify_50_projects` on a 50-package fixture (3.99 ms median).

Details: [`docs/spec/09-testing.md`](docs/spec/09-testing.md).

## Status and deferred items

| Item | Status |
| --- | --- |
| `oxc_resolver` `TsConfig` loading, `extends` chain, and `${configDir}` | Shipped ([03](docs/spec/03-tsconfig.md#using-oxc_resolver)) |
| OXC module-record export classification and `@internal` stripping | Shipped ([02](docs/spec/02-baseline-behavior.md#analyzer)) |
| NAPI panic containment (`contain_panic`, including `generateAsync` on the libuv pool) and `michi-core` structured output | Shipped ([08](docs/spec/08-napi-and-plugins.md#napi-boundary-rules)) |
| `globset`-based TypeScript `include`/`exclude` matching verified against `tsc` | Shipped ([03](docs/spec/03-tsconfig.md#file-set)) |
| Specifier extension auto-detection verified against TS 7.1.2 `tsc --noEmit` | Shipped ([03](docs/spec/03-tsconfig.md#specifier-extensions)) |
| `package.json` `exports` reverse mapping (default when `exports` exists) | Shipped ([05](docs/spec/05-monorepo.md#entries-from-packagejson)) |
| `firkin.toml` `extends` (settings-only bases, [ADR 0006](docs/adr/0006-firkin-toml-extends-shares-settings-like-defaults.md)) | Shipped ([06](docs/spec/06-config.md#files-and-precedence)) |
| `follow = "workspace"` | Deferred past v0.1 |

## Out of scope

Full list and reasons in [PRINCIPLES.md](PRINCIPLES.md#non-goals). In short: no per-directory `index.ts` mode, no nested star chains, no whole-package import graph, no script or `package.json` config, no formatting of generated files, no persistent index or daemon, no tree-sitter, and no Windows.

## Not covered here

- Rules for agents working in the repo: [AGENTS.md](AGENTS.md).
- Setup, commands and changesets: [CONTRIBUTING.md](CONTRIBUTING.md).
- The research behind the decisions, including competitors, config formats and naming: [`docs/spec/11-research-and-decisions.md`](docs/spec/11-research-and-decisions.md).
