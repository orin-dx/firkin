# Architecture decision records

Short, dated records of architectural decisions: ones that shape system structure, boundaries, or contracts other code depends on. Not a changelog, not a design doc. Comments, `ARCHITECTURE.md` and `docs/architecture/` explain what the code does.

The spec's decision log, [`docs/spec/11-research-and-decisions.md`](../spec/11-research-and-decisions.md), records how the spec was reached. ADRs record decisions made since, including any that depart from the spec.

## Index

One line per ADR, with what it guards. Add a line when you add an ADR.

- [1. Rust core reads tsconfig through oxc_resolver](0001-rust-core-reads-tsconfig-through-oxc-resolver.md) (Accepted): one tsconfig walker, in Rust; JavaScript never passes derived tsconfig values; `tsc` is the oracle.
- [2. TOML config, and no script config](0002-toml-config-and-no-script-config.md) (Accepted): `firkin.toml` only; no `package.json` field, no `firkin.config.ts`; plugins take the same options as an object.
- [3. Cycle detection covers barrel-induced cycles only](0003-cycle-scope-is-barrel-induced-cycles.md) (Accepted): `export *` cycles and barrel self-imports; no whole-package graph; `michi-graph` if one is ever built.
- [4. Barrels follow the package's declared export intent](0004-barrels-follow-declared-export-intent.md) (Proposed): `package.json` `exports` entries, `@internal`, `internal/` and `_` paths, no lifted `export default`, origin-aware duplicates, `omit`.
- [5. Module facts with binding identity](0005-module-facts-with-binding-identity.md) (Proposed): the cache holds policy-free facts; exports are identified by declaration; entry policy is a filter with counts; plans carry their inputs. Export edges only, never an import graph.
- [7. Follow star re-exports into workspace packages](0007-follow-star-re-exports-into-workspace-packages.md) (Proposed): `follow = "workspace"` follows a bare `export *` to a workspace member's source; its files become inputs; another member's barrel comes from its plan in a `--workspace` run.

Changing any of these needs a new ADR. Proposed ADRs become Accepted when the owner confirms them.

## When to write one

Two gates, both required:

1. **Architectural.** It affects system structure (module or crate boundaries, how components interact), a dependency or technology choice that ripples across the codebase, a data format or contract other code depends on, or a cross-cutting constraint (performance model, correctness discipline, security model).
2. **Expensive to reverse and not obvious from the code.** If it gets reverted in a year, what breaks, and would anyone know why?

If either answer is no, it's not an ADR. A single function's algorithm is a code comment; a bug fix or refactor is a commit message; a naming or style convention belongs in `AGENTS.md` or a lint.

## Format

One file per decision: `docs/adr/NNNN-short-title.md`, numbered sequentially, never reused. Copy `0000-template.md` to start.

- **Never edit history.** If a decision changes, write a new ADR and mark the old one's status `Superseded by NNNN`.
- **Status** is one of `Proposed`, `Accepted`, `Superseded by NNNN`, `Deprecated`.
- Keep it to a screen. Put technical depth in `docs/architecture/` and link it.

## Writing it

Write it like you're explaining it to the next engineer over their shoulder. One line per paragraph, no hard wrapping. Sentence-case headers.

- Cut filler. If a sentence means the same without a word, delete the word.
- Banned by default: _leverage, utilize, robust, seamless, cutting-edge, essentially, basically, in order to, it's worth noting, it is important to note, at the end of the day._
- Concrete beats vague. Name the file, the number, the command.
- Active voice. "We chose X because Y."
- Show the trade-off. A decision with no downside is a fact, not a decision.
