---
"cargo/orin-firkin": minor
---

**`generate` no longer writes through symlinks, onto another entry's file, or over a barrel with an empty one:** three ways a run could silently damage files outside its job now stop with an error before anything is written.

- **Symlinked directories:** an entry whose directory resolves outside the project root, for example a `src` symlink pointing elsewhere, is `firkin::config::entry_escape` (exit code 2) in `generate`, `verify` and `explain`.
- **Case-only collisions:** two entries whose outputs differ only by case (`src/a/index.ts` and `src/A/index.ts`) or reach one directory through a symlink are `firkin::workspace::output_collision`, within one project as well as across workspace projects.
- **Empty barrels:** when an entry matches no exports and the existing barrel has exports, `generate` refuses with `firkin::write::empty_barrel` instead of emptying it. This usually means the tsconfig file set matched nothing, as with a `files`-only tsconfig. Pass `--force` to write the empty barrel.
- Writes are flushed to disk before the rename, and new barrels get mode `0o666` minus your umask instead of a fixed `0o644`.

**Library:** `FirkinError` gains an `EmptyBarrel` variant; `OutputCollision` gains `first_entry` and `second_entry` fields and names both entries in its message; `EntryPathEscapesRoot` gains a `resolved` field, so a symlink escape names where the path lands.
