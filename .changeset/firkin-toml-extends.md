---
"cargo/orin-firkin": minor
---

**`firkin.toml` can `extends` shared settings files:** projects share `type_format`, `cycles`, `exclude` and the other shared keys from one file, with or without a workspace root.

- `extends = "../../firkin.base.toml"` or a list. Each path starts with `./` or `../` and is relative to the file that names it. A base can extend another, and a later list entry overrides an earlier one.
- Precedence: CLI or plugin options, then the project file, then the files it extends, then workspace `[defaults]`. Keys replace per key and lists replace, as with tsconfig.
- A base holds only the keys `[defaults]` accepts, other than `entries`, plus `extends`. Its `tsconfig` and `exclude` are relative to each project, as in `[defaults]`.
- `firkin explain` names the file that set each key as `extended config (<path>)`, and an invalid value in a base names that file.
- `firkin watch` replans when a base changes, including a base that is broken or missing and a member that has not planned yet. The plugin result's `inputs` lists each base, so the Vite and Rolldown plugins replan on a change event for one; they do not add bases to the bundler's watch list, so a base outside the directories the bundler watches raises no event.
- A missing base is `firkin::config::extends_missing`, a cycle is `firkin::config::extends_cycle`, and a chain of more than 64 files is `firkin::config::extends_depth`.
- Library: `ValueSource` gains `ExtendedConfig`, `FirkinError` gains `ConfigExtendsMissing`, `ConfigExtendsCycle` and `ConfigExtendsDepth`, `FirkinError::InvalidConfigValue` gains `path`, and `WorkspacePlanResult` gains `failed_inputs`.
