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

Boundary-aware `directory-modules`, peer-aware multi-entry, type-versus-value exports from the AST, `@internal` stripping, a verify mode, LF-normalized idempotent writes.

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
| 6 | Read-then-stat race in the cache | Open question 5 |
| 7 | Process-singleton cache, no manual flush | Add a clear function for tests and the NAPI addon |
| 8 | README and `package.json` disagreed on Node version | Single source: `package.json`; a drift check |
| 9 | Duplicate warning blames the later file | Report both paths ([04](04-cycles-and-diagnostics.md#silent-drops-to-fix)) |
| 10 | `/index` stripped everywhere, so `sub/index.ts` appears as `./sub` | Keep; matches resolution; document it |
| 11 | Peer boundaries removed nested entry exports from the main barrel | Document in a migration note |

## Open questions

1. **License. Resolved: MIT.** The owner first proposed "MIT-NC", which is not a defined license. FSL-1.1-MIT was the alternative, since the sibling repos use it. MIT was chosen on 2026-12-25 because firkin is consumed as a build dependency and bundler plugin, and the owner has no concern about competing use of firkin itself. `LICENSE` and `Cargo.toml` are MIT. `deny.toml` still allows FSL-1.1-MIT because `michi` is a dependency under it.
2. **Windows. Resolved: out of scope.** The predecessor shipped a Windows addon. The owner confirmed on 2026-12-25 that firkin is macOS and Linux only, like the sibling repos.
3. **Moon project discovery** by walking or by reading `projects` globs.
4. **`exclude_regex`** keep or drop after one release.
5. **Cache validity.** mtime only, or mtime plus size plus content hash.
6. **npm bin.** A Node shim into NAPI `run(argv)` (this spec's default), or a downloaded native binary.
7. **Header comment** on generated files.
8. **`.js` and `.jsx`** support for `allowJs` projects.

## Not verified

- No code was built or run for this spec. The scaffold has no `Cargo.lock` yet and was not compiled.
- The specifier-extension table is from TypeScript documentation, unconfirmed by fixtures.
- `oxc_resolver`'s tsconfig merge behavior (spike 0.1) and OXC `ModuleRecord` field names at the pinned version (spike 0.2).
- Registry and trademark status of the name.
- The competitor feature table was read from search snippets, not from running the tools.
- The 7-second figure for oxlint is the vendor's.
