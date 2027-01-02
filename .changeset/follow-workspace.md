---
"cargo/orin-firkin": minor
---

**`follow = "workspace"` lists another workspace package's names in a barrel that `export *`s it:** `export * from "@acme/types"` no longer drops those names with `star.unresolved` when you opt in.

- Set `follow = "workspace"` in a project `firkin.toml` or in workspace `[defaults]`. The default stays `"never"`, and its `star.unresolved` warning now says `follow = "workspace"` would follow a workspace package.
- A specifier is followed when it resolves, through the package manager's link and the member's `exports` or a tsconfig `paths` alias, to a source file outside `node_modules`. Registry packages are never followed.
- The other package's files become the barrel's inputs: `firkin watch` and the plugins rebuild when one changes, and `firkin verify` fails when the barrel falls behind. An `export *` loop through two packages is `cycle.export-star`.
- In a `--workspace` run, another package's barrel is read from its plan, so one `generate --workspace` leaves every barrel in sync. A single-project run reads it from disk. A barrel reached through `exports` must already exist on disk; a `paths` alias finds it before it does.
- Limit: a member whose `exports` point only at a `.d.ts` build output is not followed; point its `types` condition at source or add a `paths` alias. `follow` has no CLI flag or plugin option.
- `firkin explain` shows `follow` with its source.
- Library: `ProjectSettings` gains `follow`, `AnalyzeContext` gains `follow`, `CommonSettingsToml` gains `follow`, and `FollowPolicy` is new.
