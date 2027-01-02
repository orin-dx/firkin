# 11. Research and decisions

How this spec was reached, what was checked, and what was not. Read this to learn why, not what.

## Competitive landscape

Searched December 2026. Tool capabilities come from public docs and READMEs read through search results, not from running each tool.

| Tool | Notes |
| --- | --- |
| barrelsby | The original. Directory traversal, text-based export detection, flat and nested modes, delete option, multiple root directories. Effectively unmaintained |
| ctix | The most featureful alternative. TypeScript compiler API based. `create` mode (an index per directory) and `bundle` mode (one file); glob include; inline comment directives; `init` command; config in its own file or `tsconfig.json`; default-export handling options; slower than a native tool |
| create-index | Older and simpler |
| barrelbot, barrelize | Minimal |
| Editor extensions | VS Code and WebStorm |

Gaps in all of them, found in the search: no cycle detection at generation time, no verify mode for CI, no peer-aware multi-entry boundaries, no tsconfig-derived specifier style.

### Features considered

| Feature | Decision |
| --- | --- |
| `init` command | Adopt (M7) |
| Config embedded in `package.json` | Reject. [Config trend](#config-format-research) |
| `--watch` on the CLI | Adopt (M7) |
| Glob include | Adopt through tsconfig `include` |
| Default-export aliasing strategy | Defer. Needs demand and a design |
| Circular dependency detection | Adopt, narrowed to barrel-induced cycles ([04](04-cycles-and-diagnostics.md)) |
| Per-directory `create` mode | Reject |
| Hierarchical nested-chain mode | Reject |
| Inline directives (`@firkin-ignore`) | Consider after M3; the `@internal` mechanism is the model |
| Vue and Svelte | Reject for now |
| Bundle-size linting | Reject; oxlint covers the common case |
| Prettier or formatter passthrough | Reject; project formatter handles it |

### What firkin already does better than the field

Explicit named exports (enabling Rolldown and Rspack lazy barrel optimization to skip parsing unused submodules, unlike `export *` generators), boundary-aware `directory-modules`, peer-aware multi-entry, type-versus-value exports from the AST, `@internal` stripping, a verify mode, LF-normalized idempotent writes.

## Cycle detection research

- **oxlint** ships `import/no-cycle` and `oxc/no-barrel-file` as multi-file rules in Rust on the OXC module record, with `oxc_resolver` for tsconfig `paths`. The vendor reported the two rules completing on a repository of more than 126,000 files in about 7 seconds. That is a vendor figure from the Oxlint 1.0 announcement.
- `oxc/no-barrel-file` flags a file with `export *` when the pulled-in module count crosses a threshold (default 100).
- **Graph crates**: `petgraph` (has `tarjan_scc` and `is_cyclic_directed`), `graph-cycles` (lists all cycles in a petgraph graph; its page says it is essentially untested), and `michi-graph` (suite-owned, `no_std`, deterministic, one concrete loop per cycle). Level 1 and 1b need no graph. Level 2, if built, uses `michi-graph`.
- **`oxc_resolver`** is already used by Rolldown-adjacent tooling, `knip` and `monokl`. It handles Node ESM and CJS resolution, tsconfig `paths`, project references and Yarn PnP.

## Config format research

- Modern tools moved to a dedicated config file: ESLint to `eslint.config.js`, Biome to `biome.json`, Vite and Rolldown to `*.config.ts`.
- pnpm 11 stopped reading settings from the `pnpm` field of `package.json`; settings now live in `pnpm-workspace.yaml`.
- The Rust suite tools use TOML (`callisto.toml`). A Rust CLI cannot run a TypeScript config file without a JavaScript runtime. See [ADR 0002](../adr/0002-toml-config-and-no-script-config.md).

**Correction.** An earlier recommendation in the planning conversation was `firkin.config.ts` with `defineConfig`. This spec supersedes it: TOML is canonical, and the TypeScript surface is the plugin options object.

## Naming log

Process: anchor on a real word and mutate or reuse it, keep it short and etymologically grounded, and check conflicts before committing (the same method used for `monokl`).

| Candidate | Outcome |
| --- | --- |
| Cooper | Dropped. Ambarella markets a Cooper Developer Platform; the bare npm name is held by an old package |
| Barrox, Barrelx, Oxbarrel | Considered; barrel-plus-OXC compounds read as contrived |
| Ferrule, Stave, Hoop, Hoopir | Considered; Stave was the runner-up |
| Kilderkin | Clean everywhere checked, harder to spell and say |
| **Firkin** | Chosen |

Conflicts found for Firkin, all from web searches:

- **Web search of trademark aggregators, 2026-12-25** (Markinton and Justia mirrors of USPTO data; not the USPTO database itself):
  - FIRKIN, serial 75132178, filed 1996 by Ind Coope (Oxford & West) Limited for restaurant, hotel and catering services (listed under class 42). Dead: abandoned after an opposition in 1998. This replaces an earlier note in this file about a 1995 measurement-conversion software filing, which the search did not reproduce.
  - FIRKIN, serial 99003172, filed January 2025 for tote bags (class 18). Dead: abandoned in October 2025.
  - FIRKINS, serial 86512715 (2015) and Firkin Hospitality Group Inc. marks: hospitality. The FIRKINS page could not be fetched, so its status is **not verified**.
  - No software-class (9 or 42) firkin mark was found live. A search of the USPTO database itself is still pending.
- Pub and hospitality group marks (restaurant services, a different class).
- A 2000-era worm named Firkin in one antivirus vendor's catalog.
- **Registry check, 2026-12-25 (crates.io API, npm registry, from the cloud workspace):**
  - crates.io `firkin` is **taken**: a containerization library, versions 0.0.1-alpha to 0.0.3 (Apache-2.0, published May 2026, one owner), with sibling crates `firkin-core` and `firkin-hygiene`. Free: `firkin-cli`, `firkin-barrel`, `frk`.
  - npm unscoped `firkin` is taken ("Fault-tolerant state system", 0.0.1, last modified 2022). npm `frk` is taken (a `fork(2)` binding). Only matters for `npm i -g`, since the scoped package carries the `firkin` and `frk` bin names.
  - npm `@orin-dx/firkin` and the platform packages returned 404 (unpublished). A 404 does not prove the `@orin-dx` npm scope is owned; the owner must confirm.
  - GitHub `orin-dx/firkin` could not be checked (the unauthenticated API call returned 403).
  - Consequence: the crate is not published to crates.io (`publish = false`, `publish-to = ["github-release"]`). To publish later, rename the package and keep the binary name.
- **crates.io name, 2026-12-29.** The containerization project now publishes about 20 `firkin-*` crates, so `firkin-cli` would read as one of theirs. crates.io has no scopes (namespaces, RFC 3243, are still unimplemented), so the package is published as `orin-firkin` with the org prefix. The library and the `firkin`/`frk` binaries keep their names, and tags stay `firkin@<version>`. Supersedes the consequence above.
- `michi-core` is published on crates.io (0.10.0, FSL-1.1-MIT), so the workspace dependency resolves.
- USPTO and the pub/hospitality marks above are still **not verified**.

Barrel vocabulary retained for future tools or features: stave, hoop, bung (avoid, rude in British English), hogshead, puncheon, tun, kilderkin, tierce, rundlet, cooper.

## Carried-over known gaps

From the predecessor, with disposition.

| # | Gap | firkin |
| --- | --- | --- |
| 1 | TypeScript `VerifyResult` lacked `diagnostics` | Fixed by design: [08](08-napi-and-plugins.md#entry-points) |
| 2 | TypeScript `ResolvedEntry` lacked `peerOutputPaths` | Moot; wire types are generated from the Rust types |
| 3 | `include` declared and never wired | Removed. tsconfig `include` replaces it ([06](06-config.md#decisions-inside-the-schema)) |
| 4 | tsconfig resolver not wired | The headline feature: [03](03-tsconfig.md) |
| 5 | Peer `exclude_dirs` matched by name at any depth | Path-rooted exclusion for peers ([02](02-baseline-behavior.md#entries-and-peer-boundaries)) |
| 6 | Read-then-stat race in the cache | Resolved: BLAKE3 content hash + `(mtime, len)` fast-path ([02](02-baseline-behavior.md#parse-cache)) |
| 7 | Process-singleton cache, no manual flush | Add a clear function for tests and the NAPI addon |
| 8 | README and `package.json` disagreed on Node version | Single source: `package.json`; a drift check |
| 9 | Duplicate warning blames the later file | Report both paths ([04](04-cycles-and-diagnostics.md#silent-drops-to-fix)) |
| 10 | `/index` stripped everywhere, so `sub/index.ts` appears as `./sub` | Keep; matches resolution; document it |
| 11 | Peer boundaries removed nested entry exports from the main barrel | Document in a migration note |

## Architecture review decisions (2026-12-25)

Locked in with the owner before M1 implementation:

- **ADRs accepted.** [ADR 0001](../adr/0001-rust-core-reads-tsconfig-through-oxc-resolver.md), [ADR 0002](../adr/0002-toml-config-and-no-script-config.md), and [ADR 0003](../adr/0003-cycle-scope-is-barrel-induced-cycles.md) moved from Proposed to Accepted.
- **tsconfig split and TS 7.0/7.1 defaults.** `oxc_resolver` owns `extends` chain resolution (`extended_paths()`), `paths`, and module resolution; firkin's single Rust tsconfig loader reads and merges additional compiler/file-set fields (`include`, `exclude`, `files`, `outDir`, `declarationDir`, `rootDir`, `stripInternal`, `module`, `moduleResolution`, `allowImportingTsExtensions`, `rewriteRelativeImportExtensions`, `allowJs`, `contentMappers`) along that chain. TS 7.0/7.1 defaults apply (`module: esnext`, `rootDir` = tsconfig dir, `baseUrl`/`node10`/`classic` removed in TS 7.0, `contentMappers` emits an info diagnostic).
- **Unified `Session` and pure `ProjectPlan`.** Single-project, `--workspace`, `watch`, and NAPI share one `Session` (`ParseCache` + `ResolverCache`). `plan` computes config provenance, file decisions, expected barrel content, and diagnostics without side effects; `generate` writes, `verify` diffs, and `explain` prints from that plan.
- **Lazy barrel optimization.** Explicit named exports (`export { A } from "./a"`) allow Rolldown and Rspack lazy barrel optimization to skip unused submodules; `export *` generators defeat it.
- **`@internal` attachment and allocator reuse.** Replaced the 5-byte comment gap heuristic with a whitespace-only gap check (at most one blank line, CRLF- and indentation-safe). Parallel analysis reuses one OXC `Allocator` per Rayon worker thread via `map_init` and `Allocator::reset()`.
- **Safe overwrite guard.** Writer refuses to overwrite an existing target file containing hand-written non-export statements unless `--force` is passed.
- **Trimmed v0.1 config surface.** Dropped `exclude_regex`, deferred `firkin.toml` `extends` chains (root `[defaults]` covers sharing), and deferred `follow = "workspace"` (`follow = "never"` with `star.unresolved`).
- **Smart workspace auto-detection.** Running `firkin` at a workspace root with no `src/` auto-enables `--workspace`.
- **Minimal-question `firkin init`.** Detect first, prompt only for judgment calls, support `--yes` for non-interactive/agent runs, and write minimal overrides only.
- **Fast dev oracle.** TypeScript 7.1 (`tsgo`) adopted as the fast dev oracle alongside `tsc`.

## Export intent defaults (2026-12-29)

A corpus run (remeda `800d4e82`, es-toolkit `7b5a2957`, jose `58bb92ae`) showed barrels following sort order instead of what each package publishes. The spec was wrong in six places; each fix follows a signal the package already gives. Design: [ADR 0004](../adr/0004-barrels-follow-declared-export-intent.md) (Proposed).

| Was | Now | Why |
| --- | --- | --- |
| `package.json` entries opt-in ([05](05-monorepo.md#entries-from-packagejson)) | `exports` defines entries when nothing sets `entries`; subpaths mapping to implementation modules are published as written, not entries (`entries.module-target`); wildcard subpaths are `info` | `exports` is the package's public surface. es-toolkit needed `entries = "package-json"` and a hand `skip` to get it |
| `strip_internal` defaulted to tsconfig `stripInternal` ([03](03-tsconfig.md#stripinternal)) | Defaults to `true` | The tag states intent; `stripInternal` only controls `.d.ts` emit |
| `internal/` and `_` files scanned like any other ([02](02-baseline-behavior.md#scanner)) | `exclude` defaults to `["**/internal/**", "**/_*", "**/_*/**"]`, counted as its own reason | remeda exported `isDeepEqual` from `src/internal/`; es-toolkit lifted `src/compat/_internal/*` |
| A member file's `export default` was lifted ([02](02-baseline-behavior.md#analyzer)) | Never lifted; counted | `export { default } from "./_internal/copyArray"` is never the package's default; `export *` already drops it |
| Same name from two files always warned unless the paths looked like a chain ([02](02-baseline-behavior.md#generator)) | No warning when both resolve to one binding | 309 of es-toolkit's warnings were `compat.ts` re-exporting the functions it collided with |
| No way to drop one export | `omit = ["name"]`, with `config.unmatched-omit` for a name that matches nothing | Teams otherwise exclude a whole file or hand-edit the barrel |

Exports left out by `export default`, `@internal` or `omit` are counted per reason, so nothing leaves silently.

## Performance and model review (2026-12-30)

An architecture, performance and security review of `main` at `d52c543`. Every defect below was reproduced with a release build; the fixtures in [09](09-testing.md#new-fixtures) are those repros.

| # | Defect | Repro result | Planned fix |
| --- | --- | --- | --- |
| C2 | Cached exports keep entry policy | A shared `Session` gives `export { X, Y }` after `entries` changes; a fresh one gives `export { X }` | [M9.1](10-implementation-plan.md#m9-module-facts-with-binding-identity) |
| C3 | Watch relevance is by directory | Editing an `export *` target outside the entry directory does not rebuild; `verify` then exits 1. `territory.ts` has the same rule | M9.3, M10.1 |
| C4 | Peer barrels read from disk | After one `generate`, `verify` exits 1 on a barrel that re-exports a peer barrel; a second `generate` fixes it | M9.3 |
| C1 | Duplicates judged by path shape | `b.ts` re-exports `a.ts`'s type alias without `type`; the barrel takes it from `b.ts` with a false `export.duplicate` warning. The barrel fails `tsc` only where `b.ts` itself already fails `isolatedModules` | M9.2 |
| C5 | Unknown entry names ignored | `skip = ["nope"]` and `[entry.typo]` pass with no diagnostic | M8.4 |
| C12 | Case-only output collision | `src/a/index.ts` and `src/A/index.ts` both report written to one file on APFS; with different settings they rewrite each other on every run | M8.2 |
| S1 | Stack overflow from repo content | An `export *` chain aborts at 989 files (rayon worker, exit 134); an `extends` chain at 1,793 (main thread). `catch_unwind` cannot contain either, so a dev server dies too | M8.1 |
| S2 | Writes follow symlinks | `ln -s ../outside p1/src`; `generate --cwd p1` writes `outside/index.ts` | M8.2 |
| — | `files`-only tsconfig | `files: ["./src/index.ts"]` matches no scanned file (tsc's root set is the same; tsc adds imports, firkin does not follow imports); firkin then overwrites a hand-written re-export barrel with an empty one without `--force` | M8.2 empty-plan guard |

Spec corrections made with this review, and why:

- **Parse cache key (02).** The key included `strip_internal` and the value was policy-filtered, which made the cache a store of results, not facts. Adding fields per policy does not scale and misses the own barrel. The cache now holds facts; policy is a projection ([ADR 0005](../adr/0005-module-facts-with-binding-identity.md)).
- **Duplicates (02, 04).** The re-export-chain exception compared path shapes, which both hid real duplicates and reported false ones. Binding identity answers the question exactly.
- **Star semantics (02).** First-wins merging of star sources differed from ECMA-262, where a name from two star sources with different bindings is ambiguous and not exported. The spec now follows ECMA-262, as bundlers do.
- **Writer (02, 05, 07).** Entry paths were checked lexically only, and collisions only across projects and case-sensitively. Containment and collisions are now checked on canonical paths. An empty plan no longer overwrites a barrel that has exports.
- **List merging (06).** The spec said lists replace; the code unioned `skip`. The spec was right; it now names `skip` and `omit` so the rule is explicit.
- **Watch and plugins (05, 07, 08).** Territories were an approximation of what a plan reads. Plans now carry their inputs, and every consumer uses them.

Performance decisions:

**Measured fixes.** A throwaway spike on `d52c543` (`generate --force`, `hyperfine` medians, outside the sandbox, which inflates `open` and `stat`) applied each candidate alone and combined. Barrels and JSON output were byte-identical in every variant.

| Change | `single_10k` | `single_10k_builtins` | es-toolkit |
| --- | --- | --- | --- |
| Baseline | 112.8 ms | 415.8 ms | 34.9 ms |
| No resolver-cache clear on a bare or builtin miss | 0% | −72% | 0% |
| Lexical path normalization instead of `realpath` | −10% | −7% | −28% |
| One read per file | −3% | −1% | −1% |
| Batched cache inserts | +1% | 0% | +2% |
| No FS-cache clear on a cached tsconfig hit | +5% | 0% | +0.5% |
| First three combined | −15% | −76% | −28% |

M8.3 takes the first three. Batched inserts are dropped: the cache takes one insert per file and lookups hold only a read lock, so there was no contention to remove. Skipping the FS-cache clear on a tsconfig hit is dropped: with the first change it breaks `persistent_session_invalidates_parse_cache_on_tsconfig_paths_edit_and_new_aliased_target`, because one of the two clears is what lets a new file behind a `paths` alias be found. Capping the thread pool at 4 or 8 never improved wall time on 10,000 files; es-toolkit spends 3x the CPU at the default count for the same wall time, so a cap is a CPU saving, not a speed one, and is not planned.

- **The floor is the kernel.** After the combined fixes, `open` is 59% of CPU, `lstat` from the resolver 12%, `read` 9%; OXC parsing is about 1%, BLAKE3 0.2%. A custom export lexer in the style of `es-module-lexer` would save little and would have to re-implement type-only exports, namespaces and `@internal`. Rejected.
- **No query engine.** Salsa-style incrementality targets deep dependency chains; firkin has two levels. The early cutoff from *Build Systems à la Carte* (Mokhov, Mitchell, Peyton Jones, 2018) gives the useful part: unchanged facts stop downstream work.
- **No bounded cache.** A 4,096-entry bound forced 2,675 re-parses on an unchanged second pass over 5,000 files. Pruning entries the last plan did not read bounds growth without losing hits.
- **No persisted index, for now.** It would let cold CLI runs skip reading unchanged files. `PRINCIPLES.md` rules it out; an opt-in index needs its own ADR and a measured repo that needs it.

Not verified: the NAPI and Vite side of C3 was read in source, not run; the spike's workloads have no `paths` aliases or `node_modules` imports, so the resolver change is measured only for relative and builtin specifiers; syscall counts were not taken (`dtruss` needs root); the 20,000-parenthesis OXC overflow was reproduced once by the reviewer, not rerun; timings were taken on a shared, noisy machine.

## M8 implementation corrections (2026-12-31)

The M8 lanes found these spec errors and gaps.

- **M8.0 `file_io` split** ([10](10-implementation-plan.md)). Wrong: M8.0 split `file_io/{read,write}.rs` and gave every submodule its own `tests.rs`. Fix: M8.2 adds `write.rs` and M8.3 adds `read.rs`, since they edit those paths; one `tests.rs` per parent module. Splitting a file two lanes then rewrite only creates conflicts.
- **Planning-thread stack** ([10](10-implementation-plan.md) M8.1). Wrong: 8 MiB. Optimized OXC uses about 0.5 KiB per nesting level; 8 MiB overflowed at 20,000 nested parentheses and 16 MiB handled 24,000. Debug builds use about 4.5 KiB per level. Fix: 16 MiB.
- **Star-walk memo scope** ([02](02-baseline-behavior.md), [10](10-implementation-plan.md) M8.1). Wrong: one memo per run. The memo lives for one analyze pass (one entry barrel), so a workspace plan can parse a file once per project that reaches it. Fix: the spec states the real scope in [04](04-cycles-and-diagnostics.md#level-1-export-star-cycle), invariant 20 in [09](09-testing.md) and [ADR 0005](../adr/0005-module-facts-with-binding-identity.md).
- **`extends` depth pre-walk** ([03](03-tsconfig.md), [10](10-implementation-plan.md) M8.1). Gap: `oxc_resolver` recurses into `extends` with no depth hook, so the depth check reads the `extends` configs a second time outside `resolve_tsconfig`. That is a tension with [ADR 0001](../adr/0001-rust-core-reads-tsconfig-through-oxc-resolver.md); recorded so it is not mistaken for a second walker added by accident.
- **`references` depth** ([03](03-tsconfig.md)). Gap: `references` chain depth stays unbounded inside `oxc_resolver`. Listed as a known gap; bounding it needs a resolver hook.
- **Containment root** ([02](02-baseline-behavior.md#writer), [05](05-monorepo.md#project-boundaries)). Wrong: the workspace root in workspace mode. Fix: the project root in every mode, which matches [07](07-cli-and-output.md) ("inside `--cwd`") and is stricter.
- **Containment order** ([02](02-baseline-behavior.md#writer)). Wrong: create directories, then canonicalize the parent. Creating first can already write outside the root through a symlink. Fix: canonicalize the deepest existing ancestor before creating anything; the escape message names the resolved target.
- **Collision key** ([05](05-monorepo.md#project-boundaries), [09](09-testing.md) `case-collision`). Wrong: canonical parent plus case-folded file name, colliding only on case-insensitive file systems. Canonicalization cannot fold case for directories that do not exist yet, so the whole canonical path is case-folded, and `src/a/index.ts` and `src/A/index.ts` collide on Linux too. `OutputCollision` stays exit code 1.
- **`omit`** ([06](06-config.md#files-and-precedence)). Wrong: listed as an existing list key. The code had no `omit`; marked planned. [Export intent defaults](#export-intent-defaults-2026-12-29) adds it, so it is now a list key.
- **Workspace `--skip`** ([06](06-config.md#files-and-precedence), [04](04-cycles-and-diagnostics.md)). Gap: no rule for a CLI `skip` name across projects. Fix: in a `--workspace` run the name must exist in at least one project, a project without it skips nothing, and a name in no project is `firkin::config::unknown_entry` with a suggestion from the union of entry names. File `skip` lists and `[entry.<name>]` tables stay per project. Requiring the name in every project would make one CLI flag unusable across a workspace with different entries.
- **M8.3 measurement** ([10](10-implementation-plan.md) M8.3). Wrong: wall-clock medians, and `docs/benchmarks.md` did not say how the three workloads run. Wall clock is too noisy on a loaded machine; fix: measure CPU time or instructions, here and in the general speed-claim rule in [10](10-implementation-plan.md), and the M8.3 lane adds the workload section to `docs/benchmarks.md`. `just corpus` does not exist yet; marked so.
- **TOON errors** ([07](07-cli-and-output.md#errors)). Gap: the spec said only "structured `michi` error responses". Fix: TOON renders michi's `DomainError` block (`error: <class>`, `message: "[<firkin code>] <message>"`, `exit_code`, `help[1]`); `--format json` keeps firkin's `{error:{code,message,help}}` envelope. This is what the M8 lanes implement.

## Facts and policy, M9.1 (2026-12-31)

M9.1 builds the facts half of [ADR 0005](../adr/0005-module-facts-with-binding-identity.md) (Proposed). What the spec said and what changed:

- **Cache value** ([02](02-baseline-behavior.md#parse-cache)). Wrong: the value held "resolved export edges". Caching resolution needs directory stamps to notice a new shadowing file, and the project root and the pass's scanned files to classify and spell a target, which is policy again. Fix: the value is the file's facts with specifiers unresolved; each pass resolves them. Every plan already clears the resolver's file-system cache, and the barrel import check resolves the same specifiers in the same pass, so the resolver answers them from its cache. Measured on a loaded machine (`/usr/bin/time -l`, instructions retired, two runs each): 401 warm plans of the 235-file `full_pipeline` tree 19.2 to 19.7 G on `main`, 19.7 to 20.3 G here; 101 warm plans of the 500-link star chain 19.3 to 21.1 G on `main`, 16.0 to 19.2 G here.
- **Early cutoff** ([02](02-baseline-behavior.md#parse-cache)). With resolution and the walk per pass, nothing downstream of a file is cached across passes, so the cutoff keeps the cached facts when a re-parse yields equal ones, and the walk reads them as before. Reusing walk results across passes needs the plan inputs of M9.3.
- **Pruning scope** ([02](02-baseline-behavior.md#parse-cache)). Gap: "files the plan did not read" is too wide when one session plans several projects one at a time (the NAPI addon in a monorepo), since each plan would drop the others' files. Fix: a plan prunes only under the project roots it planned; a project that failed to plan prunes nothing.
- **Own barrel count** ([02](02-baseline-behavior.md#facts-and-policy)). Gap: the spec asked for a count for the own-barrel step but named none. Fix: an `export *` of the entry's own barrel counts once as `own barrel`, like a tagged `export *` counts once as `@internal`. The own barrel file itself was already counted as a skipped file (`SelfOutput`), and the convention excludes as `ConventionInternal`.
- **C2 on `main`.** M8.1 had already stopped the reproduction by refusing cached results walked under another entry barrel. That check is gone with the policy-free cache; the C2 tests now guard the new design.

## Bindings, M9.2 (2026-12-31)

M9.2 builds the binding half of [ADR 0005](../adr/0005-module-facts-with-binding-identity.md) (Proposed). What the spec said and what changed:

- **Emitting file** ([02](02-baseline-behavior.md#facts-and-policy)). Gap: with no scanned declaring file, the spec took the first file in sorted order, which can be an `export type { X }` re-export of a value and would erase it at runtime. Fix: the first file that exports the binding as a value, otherwise the first.
- **Named re-export targets** ([02](02-baseline-behavior.md#analyzer)). Gap: the spec said a named re-export binds to "the binding it names in the target" but not which targets are read. Resolving only through scanned files left a chain through an excluded `internal/` file with the wrong kind. Fix: the walk follows a named re-export's target by the rule `export *` uses (relative specifier, or a project file outside `node_modules`), reads it for resolution only, and reports nothing about it.
- **Named cycles** ([04](04-cycles-and-diagnostics.md)). Two files that re-export each other's names are legal, so a cut on a named edge is not `cycle.export-star`; the cut re-export keeps its target as origin, which for a root's own exports is the declaring file.
- **Ambiguity upstream** ([02](02-baseline-behavior.md#facts-and-policy)). ECMA-262 keeps a name ambiguous in every module that reaches it through `export *`. The diagnostic is raised once, on the file whose stars conflict; files above it leave the name out silently, as the same conflict would otherwise repeat once per level.
- **Duplicates by path shape.** Removed. The generator's re-export-chain heuristic (an `index` file and its sibling or descendant) suppressed real clashes between different declarations whose paths looked related. Binding equality replaces it; an export whose origin is unknown is its own binding and can warn.

## Inputs, peers and verify, M9.3 (2026-12-31)

M9.3 builds the plan half of [ADR 0005](../adr/0005-module-facts-with-binding-identity.md) (Proposed). What the spec said and what changed:

- **Input completeness** ([09](09-testing.md#property-invariants)). Gap: invariant 18 said adding or removing any file outside a plan's inputs leaves the plan unchanged, but a file added to a scanned directory changes the plan without being an input. Fix: inputs include the directories the scanner listed and the directory of each missing relative re-export target, and the invariant says the file's directory must not be an input either.
- **Peer barrels** ([ADR 0005](../adr/0005-module-facts-with-binding-identity.md)). Gap: "entries planned in dependency order" assumed the dependencies are known before planning, and barrels that re-export each other have no such order. Fix: the first plan of each entry reads every peer barrel as empty, which records the peers it reads; entries that read one are replanned in dependency order until a pass changes nothing, and a pass that brings back an earlier state, or the 64th pass, ends with `plan.peers-unsettled`: a fixed pass count warned on cycles that settle later. A name that comes back through a peer barrel, the own barrel or an `export *` cycle binds to nothing of its own; it had kept its next hop as origin and warned `export.duplicate` against its declaring file. It now yields to the member that binds the name for real, or is left out and counted as `own barrel`. This does not reproduce on M9.2 alone, where peer barrels are read from disk. A relative, `paths` or `baseUrl` specifier resolves to a planned peer even before its file exists, so the first `generate` needs no barrel on disk.
- **Watch fallback.** A content edit is relevant only when it touches an input. Creates, removes and renames keep the territory rule, because a bare or `paths` specifier that now resolves, or a newly nearer tsconfig, is not recorded as an input. A cycle still replans the whole target; replanning only the affected projects of a workspace is not built.

## NAPI and plugins, M10.1 (2026-12-31)

What [08](08-napi-and-plugins.md) said and what changed:

- **Input shape.** Gap: the result was to carry `inputs.files`, `inputs.dirs` and `inputs.configs`, but `EntryPlan.inputs` is one sorted list, and telling a directory from a file would take a `stat` per path. Fix: `inputs` is that flat list, the union over entries; a create or remove is matched by its ancestors, and a config create by the inputs below its directory. The result also gains `root`, because at a workspace root entry paths are relative to the workspace root and the plugin must resolve them to ignore its own writes and invalidate the right modules.
- **Workspace targets.** Resolving through the CLI's function means a plugin at a workspace root with no `src/` runs every member. Inputs alone never bring back a member that failed to plan or a package added later, since neither has inputs, so the result also lists the unplanned member roots, the member directories and the workspace marker files, the same sets `watch` uses. A bundler fallback entry counts as an explicit entry, so a Vite library at a workspace root stays one project. A member whose generate fails rejects the call; the CLI turns it into a `workspace.project-error` diagnostic. `explain` returns one project's explanation, so at such a root it is a usage error naming the fix.
- **Async panics.** `#[napi(catch_unwind)]` does not wrap an `AsyncTask`'s `compute`, which runs on a libuv thread, so a panic there would abort the host. Every entry point and the task's `compute` run inside one `contain_panic` helper.

## Hardening, 0.2.0 (2026-12-31)

- **Cycle-cut count** ([04](04-cycles-and-diagnostics.md#silent-drops-to-fix), [02](02-baseline-behavior.md)). Wrong: a named re-export whose name only an `export *` cycle could bring in was left out and counted as `own barrel`, though no `export *` of the own barrel was on its route. The binding to the own barrel stays, since a name that comes back around a peer-barrel cycle must agree with its declaring member. Fix: such a drop is counted as `export * cycle`; a route that passes the own barrel at any point still counts as `own barrel`. tsc rejects the source re-export (`TS2305`), so the name is bound nowhere and leaving it out loses nothing.

## API hygiene, M10.2 (2026-12-31)

- **Diagnostic catalog** ([04](04-cycles-and-diagnostics.md#implemented-diagnostic-catalog)). Gap: the catalog missed six codes the code already emitted (`config.ignored-defaults`, `project.disabled`, `workspace.invalid-glob`, `workspace.non-utf8-path`, `workspace.skip-unchecked`, `workspace.walk-error`). Fix: they are listed, with `plan.peers-unsettled` from M9.3, and a unit test fails when the catalog and the `DiagnosticCode` enum list different codes.
- **Tests of internals.** Narrowing the API to `pub(crate)` would cut off the integration tests and benches that drive pipeline stages directly. Fix: an unstable `internals` feature, enabled only by the crate's own dev-dependency on itself, makes those modules public again; release and NAPI builds do not enable it.

## Plugin events during a run (2027-01-01)

- **Self-writes before the first result** ([08](08-napi-and-plugins.md#vite-plugin)). Wrong: "before the first result, every change is relevant" also covered the first run's own writes, so the watcher's `add` events for its atomic-write temp files and new barrels queued a second generate at every dev server start, and an event during any later run was judged against the result before it. Fix: an event that arrives during a run waits for that run's result and is judged against it. The result lists every barrel the run wrote and every file it read, so an input edited mid-run still earns the follow-up run.

## michi-core 0.15 (2027-01-01)

- **TOON error blocks** ([07](07-cli-and-output.md#errors)). michi 0.14 dropped `exit_code` from error blocks and removed `DomainError::exit_code()`; 0.13 removed `AgentResponse::as_error()`, which marked JSON and MCP as an error while the text read as a success. Fix: firkin no longer rewrites an `exit_code` line into TOON errors, since the process exit status already says it, and a failing TOON report leads with a `DomainError` block so the text reads as a failure.

## `sideEffects` hint (2027-01-01)

- **`derived.lazy-barrel`** ([04](04-cycles-and-diagnostics.md#top-level-side-effects)). Gap: the hint suggested `"sideEffects": false` whenever `package.json` lacked it, without looking at the modules. Following it in a package with polyfills, CSS imports, registrations or global assignments lets bundlers drop that code. Fix: per-file facts record top-level side effects with a conservative syntactic rule, as certain (a statement that runs code) or possible (an initializer that calls code); the hint fires only when no module the barrels reach has either, and `"sideEffects": false` with a certain effect is the warning `package.side-effects-conflict`. Possible effects do not warn: the first corpus run warned on radash (`export const isArray = Array.isArray`), remeda (`const ceilImplementation = withPrecision(Math.ceil)`) and kysely (`freeze({...})`), where dropping the module with its unused exports is correct. It also warned on remeda for 147 `*.test-d.ts` and `*.test-prop.ts` members that call `test()`; the barrel re-exports nothing or only `export type` from them, so it never loads them, and such members are now left out. It is not a `derived.*` code because those are `info` and explain a choice firkin made; `true` and a glob array are the package's decision and get neither. OXC's `MayHaveSideEffects` (`oxc_ecmascript`) was not used: it needs a semantic pass to tell globals from locals, and the facts are parse-only.

## Open questions

1. **License. Resolved: MIT.** The owner first proposed "MIT-NC", which is not a defined license. FSL-1.1-MIT was the alternative, since the sibling repos use it. MIT was chosen on 2026-12-25 because firkin is consumed as a build dependency and bundler plugin, and the owner has no concern about competing use of firkin itself. `LICENSE` and `Cargo.toml` are MIT. `deny.toml` still allows FSL-1.1-MIT because `michi` is a dependency under it.
2. **Windows. Resolved: out of scope.** The predecessor shipped a Windows addon. The owner confirmed on 2026-12-25 that firkin is macOS and Linux only, like the sibling repos.
3. **Moon project discovery** by walking or by reading `projects` globs.
4. **`exclude_regex`. Resolved: dropped (2026-12-25).** Removed from v0.1; project-relative `exclude` globs cover exclusion without keeping a second pattern syntax.
5. **Cache validity. Resolved: BLAKE3 content hash + `(mtime, len)` fast-path (2026-12-25).** Fast-path hits when `(mtime, len)` matches; mismatches re-read and compare the BLAKE3 hash captured at read time, closing the read-then-stat race.
6. **npm bin. Resolved: native binary in platform packages (2026-12-25).** Ship the native `firkin` binary in each `@orin-dx/firkin-<platform>` package alongside the `.node` addon, removing `run(argv)` from `crates/firkin-napi`, eliminating Node startup overhead, and keeping CLI deps out of the NAPI crate.
7. **Header comment. Resolved: 1-line header on by default (2026-12-25).** Non-empty generated barrels start with `// Generated by firkin. Do not edit.` (`header = true`); opt out with `header = false`.
8. **`.js` and `.jsx`** support for `allowJs` projects.

## Not verified

- No code was built or run for this spec. The scaffold has no `Cargo.lock` yet and was not compiled.
- The specifier-extension table is from TypeScript documentation, unconfirmed by fixtures.
- `oxc_resolver`'s tsconfig merge behavior (spike 0.1) and OXC `ModuleRecord` field names at the pinned version (spike 0.2).
- Registry and trademark status of the name.
- The competitor feature table was read from search snippets, not from running the tools.
- The 7-second figure for oxlint is the vendor's.
