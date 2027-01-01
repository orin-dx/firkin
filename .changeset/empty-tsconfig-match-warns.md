---
"cargo/orin-firkin": minor
---

**`scan.empty-tsconfig-match` warns when `tsconfig.json` leaves an entry with no files:** an empty barrel written over a public index does not go unnoticed.

- The message names the fields that selected nothing: `files` when the config lists only `files`, `include`/`exclude` when it has no `files`, and all three when it has both.
