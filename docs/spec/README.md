# firkin spec

Implementation spec for `firkin`, a tsconfig-aware, monorepo-aware TypeScript barrel file generator written in Rust. Split by concern so an agent loads one file, not all of them.

Everything here is a plan unless the code has it. `README.md` at the repo root describes what works today.

| File | Covers |
| --- | --- |
| [01-product-and-scope.md](01-product-and-scope.md) | What firkin is, who it is for, name, goals, non-goals, success criteria |
| [02-baseline-behavior.md](02-baseline-behavior.md) | The behavior contract carried over from the predecessor tool: scanner, analyzer, generator, verify, writer, multi-entry boundaries, fixtures |
| [03-tsconfig.md](03-tsconfig.md) | What firkin derives from tsconfig, how, and the new behaviors that needs (file set, specifier extensions, `stripInternal`, `paths`) |
| [04-cycles-and-diagnostics.md](04-cycles-and-diagnostics.md) | Cycle detection scope, the diagnostic model, silent-drop fixes |
| [05-monorepo.md](05-monorepo.md) | Workspace discovery, moon integration, cross-package rules |
| [06-config.md](06-config.md) | `firkin.toml`, precedence, per-project overrides, the plugin options shape |
| [07-cli-and-output.md](07-cli-and-output.md) | Commands, flags, exit codes, michi output formats |
| [08-napi-and-plugins.md](08-napi-and-plugins.md) | The NAPI boundary, npm packages, Vite and Rolldown plugin contracts |
| [09-testing.md](09-testing.md) | Fixtures, property invariants, oracles, benchmarks, gates |
| [10-implementation-plan.md](10-implementation-plan.md) | Milestones, file ownership per lane, acceptance criteria, brief template for sister agents |
| [11-research-and-decisions.md](11-research-and-decisions.md) | Competitive and ecosystem research, naming log, carried-over known gaps, open questions, what is unverified |

Decisions that are expensive to reverse are in [`docs/adr/`](../adr/README.md). Read the ADRs before the files they touch.

## Before you build from this

- **Start at [10-implementation-plan.md](10-implementation-plan.md).** It orders the work and names the spikes that must finish before the code they gate.
- **Check [11-research-and-decisions.md](11-research-and-decisions.md) when two files look inconsistent.** It records corrections and the reasons behind choices.
- **The predecessor's code is not a source.** Behavior is specified here in prose and fixtures. Write the implementation from this spec.
- **Versions named here are the ones researched in December 2026.** OXC field names in particular change between releases. Spike 0.2 pins them against the version in `Cargo.toml`.

## Conventions this spec follows

Same as the sibling repos (`monokl`, `callisto`, `caliper`): short sentences, no hard wrapping, no emojis, tables for comparisons. Banned words are listed in [`docs/adr/README.md`](../adr/README.md).
