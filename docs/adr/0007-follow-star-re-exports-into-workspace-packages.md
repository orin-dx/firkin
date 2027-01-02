# 7. Follow star re-exports into workspace packages

**Status:** Proposed **Date:** 2027-01-01

## Context

`export * from "@scope/ui"`, where `@scope/ui` is another member of the workspace, always behaves as `follow = "never"`: firkin warns `star.unresolved` and the names are missing from the barrel. Monorepos that compose one package's API from another's have to list every name by hand. The reason it was deferred is staleness coupling: a barrel built from another package's source goes stale whenever that package changes, and nothing tracked that. Since [ADR 0005](0005-module-facts-with-binding-identity.md), `EntryPlan.inputs` records every file a plan read, and watch, verify, the NAPI addon and the plugins decide relevance from it.

## Decision

A `follow` key, `"never"` (default) or `"workspace"`, in a project `firkin.toml` or workspace `[defaults]`. Any other value is an error naming the key and the accepted values. It is a file setting only: no CLI flag or plugin option, since plugins already read `firkin.toml`.

- **What is followed.** With `follow = "workspace"`, a bare `export *` specifier is followed when the project's resolver finds it, after symlinks, at a source file outside every `node_modules` directory. That is a workspace member, reached through the package manager's link and the member's `package.json` `exports`, or through a tsconfig `paths` alias. Packages installed from a registry stay in `node_modules` and are never followed.
- **Source, not build output.** A target that is a declaration file (`.d.ts`) is the member's build output, not its source; it is not followed, and `star.unresolved` says to point the member's `exports` `types` condition at its source or add a `paths` alias. firkin does not map `dist/` back to `src/` across packages.
- **Staleness is contained by inputs.** Every file of the other package the walk reads becomes an input of the entry. `firkin watch` and the plugins rebuild when one changes, and `firkin verify` fails when the barrel no longer matches.
- **Cycles.** The star walk is the same walk across packages, so an `export *` loop through two packages is cut and reported as `cycle.export-star` with its full chain, as inside one package.
- **The other package's barrel.** When the followed file is another member's barrel, a `--workspace` run reads it from that member's plan in the same run, not from disk: projects that follow workspace packages or read another project's barrel are replanned against the other members' plans until they settle, and take that barrel's inputs too. A relative `export *` into another member's barrel gets the same treatment, while a bare specifier under `follow = "never"` never reaches one. One `generate` then leaves every barrel in sync, with one exception: `oxc_resolver` cannot resolve an `exports` target that is not on disk, so a member barrel reached only through `exports` and not yet generated is followed from the next run, and `star.unresolved` says so. A `paths` alias finds it in the same run. A single-project run reads the other barrel from disk; that barrel's own `verify` guards it.

## Consequences

- Barrels may list names declared in another package, re-exported through the local file that holds the `export *`; the barrel's specifiers stay local.
- A change in the followed package makes this barrel stale. Inputs report it; nothing hides it.
- Files of the other package are resolved with this project's resolver, so this project's `paths` apply to them, not theirs.
- A member whose `exports` point only at `dist/` needs a `types` condition on source or a `paths` alias before it can be followed.
- A workspace run plans a project that follows workspace packages or reads another member's barrel at least twice. The parse cache makes the second plan cheap.
- Barrels that re-export each other across packages and never settle get the same `plan.peers-unsettled` warning as peer barrels in one project.

## Alternatives considered

- **Map the specifier to the member by `package.json` `name` and reverse-map its `exports` through its `outDir`.** Works with unbuilt `dist/` targets, but needs every member's tsconfig and package metadata inside the analyzer, and a second resolution rule beside `oxc_resolver`. Rejected for now; the declaration-file diagnostic says what to change instead.
- **Plan workspace members in dependency order.** The dependencies are only known after planning, so this needs the same replanning and costs an ordering pass besides.
- **Follow by default.** Rejected: the coupling is a real cost a project opts into.
