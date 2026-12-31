---
"cargo/orin-firkin": minor
---

**Entry names in config are checked, and `explain` shows where every setting came from:** a typo in `skip` or `[entry.<name>]` stops the run with the closest entry name, and the tsconfig path and `enabled` are listed with their source.

- A `skip` name or `[entry.<name>]` table that names no entry is `firkin::config::unknown_entry` (exit code `2`), with a "did you mean" hint and the list of entries.
- In a `--workspace` run, a `--skip` name only has to be an entry of one project; a project without it skips nothing. A name that no project has is still `firkin::config::unknown_entry`. When a project fails to plan, the names are not checked and a `workspace.skip-unchecked` warning lists them.
- `--skip` and plugin `skip` replace the file's `skip` list; `skip: []` clears it.
- `explain` lists `tsconfig` and `enabled` as settings with their source (CLI flag, plugin option, `firkin.toml`, workspace `[defaults]`, or `default` for the nearest `tsconfig.json`), in text and JSON, and in TOON for a single project; the workspace TOON summary lists projects without settings.
