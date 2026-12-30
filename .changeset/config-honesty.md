---
"cargo/firkin": minor
---

**Config mistakes in entry names now fail, and `skip` lists replace instead of adding up:** a typo in `skip` or `[entry.<name>]` stops the run with the closest entry name, and `explain` shows where the tsconfig path and `enabled` came from.

- A `skip` name or `[entry.<name>]` table that names no entry is `firkin::config::unknown_entry` (exit code `2`), with a "did you mean" hint and the list of entries.
- `explain` lists `tsconfig` and `enabled` as settings with their source (CLI flag, plugin option, `firkin.toml`, workspace `[defaults]`, or `default` for the nearest `tsconfig.json`), in text, JSON and TOON.

**Breaking:** `skip = ["nope"]` or `[entry.typo]` naming no entry was silently ignored; it is now an error. Fix or remove the name.

**Breaking:** `--skip` and the plugin `skip` option were added to the `firkin.toml` `skip` list; they now replace it, as `exclude` already did. To keep skipping a file-listed entry, pass it again (`--skip icons --skip server`). A plugin `skip: []` now clears the file's list.

**Breaking:** `explain` JSON and TOON `settings` gain `tsconfig` (first) and `enabled` (last) rows, and the text `tsconfig:` line ends with its source. In the library, `ProjectSettings::tsconfig_path` is `Provenanced<Option<Utf8PathBuf>>`, `ProjectSettings` has an `enabled` field, `ProjectOverrides::skip` is `Option<Vec<String>>`, and `FirkinError` has an `UnknownEntry` variant.
