# 01. Product and scope

## What firkin is

A Rust tool that scans TypeScript source directories and writes deterministic `index.ts` barrel files with explicit named exports. Explicit named re-exports (`export { A } from "./a"` instead of `export *`) let Rolldown and Rspack lazy barrel optimization skip parsing unused submodules. It reads exports with a real parser (OXC), so output is correct under `isolatedModules` and `verbatimModuleSyntax`. It reads `tsconfig.json` itself, so the file set, the import specifier style and `@internal` stripping follow the project's own compiler settings instead of being configured twice. It runs across a monorepo in one process.

Part of [Orin DX](https://orin-dx.com) (`github.com/orin-dx`). Agent-facing output goes through [michi](https://github.com/orin-dx/michi).

## Name

`firkin` is a small cask, a quarter of a barrel, nine imperial gallons. It sits next to `barrelsby` in search results and says what the tool is about.

| Item | Decision |
| --- | --- |
| Crate | `firkin` in the workspace, not published: the crates.io name is taken by an unrelated project (checked 2026-12-25). Distribution is GitHub Release binaries, like the callisto CLI, plus npm |
| Binaries | `firkin`, and `frk` as a short alias |
| npm | `@orin-dx/firkin`, platform packages `@orin-dx/firkin-<platform>` |
| Repo | `github.com/orin-dx/firkin` |
| License | MIT. The sibling tools use FSL-1.1-MIT; firkin is MIT because it is a plugin and bundler dependency where adoption matters more than a competing-use restriction (see open question 1 in [11](11-research-and-decisions.md#open-questions)) |

The naming log, including rejected names, is in [11-research-and-decisions.md](11-research-and-decisions.md#naming-log).

## Who it is for

| User | Needs |
| --- | --- |
| Library author on Vite, Rolldown or tsdown | Barrels regenerate on save and on build, without a second config of what to include |
| Monorepo team on moon | One command, or one inherited moon task, covers every package; CI fails when a barrel is stale |
| Coding agent | Compact, deterministic output; a diagnostic that says what to fix; one call instead of generate-then-verify-then-explain |

## Positioning

| Tool | Approach | Where firkin differs |
| --- | --- | --- |
| barrelsby | Directory walk, text-based export detection, `export *` output, unmaintained | AST-accurate type vs value exports; explicit named exports compatible with Rolldown/Rspack lazy barrel optimization; boundary-aware directory modules; verify mode |
| ctix | TypeScript compiler API, per-directory create mode, config in its own file, `package.json` or tsconfig | Native speed; no compiler dependency; peer-aware multi-entry; cycle diagnostics |
| create-index, barrelbot, barrelize | Simple generators | Same gaps as barrelsby |
| oxlint `oxc/no-barrel-file`, `import/no-cycle` | Lint rules that flag barrels and cycles | Complementary. firkin generates barrels and reports only the cycles barrels cause. It does not replace the lint rules |

Research behind this table is in [11](11-research-and-decisions.md#competitive-landscape).

## Goals

1. Byte-identical, deterministic barrels for the same input on any machine.
2. Derive the file set and specifier style from tsconfig. Nothing in `firkin.toml` repeats what `tsconfig.json` already says.
3. Say why. Every derived value and every omitted file can be explained (`firkin explain`).
4. Never drop silently. A skipped file, an unresolved star re-export or a cut list carries a count or a message.
5. Cover a monorepo in one process with a shared parse cache.
6. Be cheap for agents to call: one workflow per command, michi output, bounded and counted results.

## Non-goals

| Non-goal | Why |
| --- | --- |
| Vue and Svelte single-file components | Out of the OXC-first scope; demand-gated like the other suite tools |
| A mode that writes an `index.ts` in every directory (ctix `create`) | Encourages the barrel chains the ecosystem is moving away from, and fights peer boundaries |
| Hierarchical `export * from "./sub"` chain mode (barrelsby nested) | `directory-modules` stops at real module boundaries, which is the better model |
| Replacing `import/no-cycle` | oxlint owns general cycle linting. firkin reports only cycles a barrel creates or participates in |
| Bundle-size or tree-shaking linting | Different problem; oxlint `no-barrel-file` covers the common case |
| Formatting generated files | Output is already stable; run the project's formatter in the pre-commit hook if wanted |
| Executing JavaScript or TypeScript config in Rust | See [ADR 0002](../adr/0002-toml-config-and-no-script-config.md) |
| Windows | Out of scope. Matches the sibling repos (macOS and Linux only). The predecessor shipped a Windows binary; the owner confirmed dropping it on 2026-12-25 |
| `package.json` embedded config | The ecosystem is moving away from it (pnpm 11 stopped reading its `pnpm` field) |

## Success criteria

- Every fixture in [09-testing.md](09-testing.md#fixtures) produces byte-identical goldens.
- `tsc --noEmit` passes on every generated barrel in the fixture corpus and on a pinned set of public libraries.
- The tsconfig file-set computation matches `tsc --listFilesOnly` on the fixture set.
- Warm full pipeline on the 235-file synthetic tree stays at or under 4.0 ms median (the predecessor's measured baseline was 3.63 ms; same hardware class needed to compare).
- `firkin verify` on an unchanged 50-package moon workspace finishes in under one second on a warm cache. This number is a target, not a measurement.
