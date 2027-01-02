# Contributing

By participating in this project, you agree to abide by the [Code of Conduct](./CODE_OF_CONDUCT.md). Found a security issue? See [SECURITY.md](./SECURITY.md) instead of opening a public issue.

## Setup

[proto](https://titon.dev/proto) pins the toolchain in `.prototools`; [just](https://just.systems) runs every task.

```bash
just setup          # install the .prototools toolchain (Rust, Node, pnpm, moon), JS deps and git hooks
just install-tools  # nextest, llvm-cov, machete, mutants, deny, typos, zizmor
```

## Recipes

| Recipe | What it does |
| --- | --- |
| `just ci` | Everything CI runs |
| `just test` | nextest plus doctests, with the lockfile-pinned `tsc` as the oracle |
| `just test-ts` | npm package packaging checks, then typecheck, build and plugin tests through moon |
| `just test-napi` | Native addon NAPI and bundler E2E, then a clean tarball install |
| `just msrv` | `cargo check` on the `rust-version` in `Cargo.toml` |
| `just lint` | `cargo fmt --check` and clippy with `-D warnings`, all features and no default features |
| `just doc-check` | `cargo doc` with warnings as errors |
| `just coverage` | Line coverage, failing below the justfile's threshold |
| `just check-drift` | Fails when a duplicated fact (the Callisto pin) disagrees with its owner |
| `just deny` | Licenses, advisories, bans and sources |
| `just machete` | Unused dependencies |
| `just mutants` | Mutation testing, on demand only |
| `just corpus [library...]` | Barrels and `tsc --noEmit` on pinned public libraries, on demand only (needs network) |
| `just changeset <bump> "<summary>"` | Record a pending change for the next release (Callisto) |
| `just changesets` | Check Callisto config and pending changesets, and print the file edits the next release would make |
| `just verify-release <version>` | Check a published release: tag, assets, npm packages, attestation, binary |

## Where things stand

See [AGENTS.md](AGENTS.md#current-state).

## Proposing a change

- A spec correction: fix the spec file and add a dated entry to `docs/spec/11-research-and-decisions.md`.
- A decision with a credible alternative that is expensive to reverse: write an ADR (`docs/adr/0000-template.md`).
- Everything else: a PR with a Conventional Commits title.

Conventions are in [AGENTS.md](AGENTS.md). Highlights: no `unwrap()`/`expect()`/`panic!()` outside tests, one `thiserror` error enum, owned data out of every parse, `camino` paths, 120-column formatting, and no spec IDs in code.

## Pull requests

- CI's aggregate `CI` check must pass: lint, tests on Linux and macOS, MSRV, line coverage, audit, changesets, and node. The same checks run on the merge queue's combined commit and again on every push to main; a red main opens or updates a `ci-red` issue.
- Keep a PR to one topic.
- A change users can see needs a changeset. Internal changes (tests, CI, docs, refactors) do not.

## Writing a changeset

Each changeset becomes one bullet in the changelog. Each version lists its bullets under `Major Changes`, `Minor Changes` and `Patch Changes` headings, below the release date and a compare link. The release PR titles each change by its first line and collapses the rest.

- **One topic per file** in `.changeset/`, with `"cargo/orin-firkin": minor` for a new capability or `"cargo/orin-firkin": patch` for a fix (or run `just changeset minor "..."`).
- **Entries appear in filename order within their bump heading.** Prefix a filename with `0-` (then `1-`) to make an entry lead its heading.
- **Put identifiers, flags and syntax in backticks.**
- **CI checks the bump against the public API.** `just check-api` fails when the library API changes more than the pending bump allows: pre-1.0, a breaking change needs `minor` and an addition needs `patch`.
- `just changesets` validates them and prints the changelog and manifest edits the next release would make, so read the rendered text there before merging.

Changesets become the project's changelog, so write them for the people who use it, not for the implementer.

- Open with a bold lead-in naming the change as the user sees it, then one line on its value: what they can now do or what changed for them.
- When there is more to say, add short bullets in this order: why it matters, how to adopt it (commands, configuration, migration), and limits they will hit. Use sub-bullets for detail.
- Group a longer entry under bold labels such as **Upgrading** or **Scripting**. Do not use `#` headings; the changelog supplies those.
- Put a breaking change in its own paragraph starting `**Breaking:**` (old behavior, new behavior, what to do), and a step users must take in one starting `**Action:**`. Never inside a bullet: the release PR lists them under "Read before merging" only as paragraphs. A removed or renamed flag, a removed or non-public library item, a changed output shape or value and a library signature change are breaking.
- One idea per bullet. Leave out internals unless the user must know them.

## Filing an issue

Say what you expected, what happened, and, if it's a spec-vs-reality mismatch, which file in `docs/spec/` you were reading.
