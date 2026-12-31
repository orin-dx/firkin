---
"cargo/orin-firkin": minor
---

**Files under `internal/` and `_`-prefixed files or directories are left out of barrels:** the built-in `exclude` is now `["**/internal/**", "**/_*", "**/_*/**"]`, counted as `internal/ or _-prefixed path` in the summary and in `firkin explain`. The default is matched below each entry's source directory, so an entry rooted inside `internal/` or a `_` directory keeps its files.

**Breaking:** these files used to be exported. To include them, set `exclude = []` (or your own list, which replaces the default) in `firkin.toml`, or `exclude: []` in the plugin options.
