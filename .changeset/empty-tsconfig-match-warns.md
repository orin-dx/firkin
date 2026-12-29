---
"cargo/firkin": patch
---

**`scan.empty-tsconfig-match` is now a warning:** when `tsconfig.json` leaves an entry with no files to export, `firkin` warns instead of logging an `info` line, so an empty barrel written over a public index no longer goes unnoticed.

- The message names the fields that selected nothing: `files` when the config lists only `files`, `include`/`exclude` when it has no `files`, and all three when it has both.
