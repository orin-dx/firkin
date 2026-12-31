---
"cargo/orin-firkin": patch
---

**No `export.duplicate` for one declaration reached twice:** when two member files re-export the same original declaration (`compat.ts` re-exporting `./array/chunk`), firkin keeps the first and reports nothing. Two different declarations with one name still warn, and the first file in path order still wins.
