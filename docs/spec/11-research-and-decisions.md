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
