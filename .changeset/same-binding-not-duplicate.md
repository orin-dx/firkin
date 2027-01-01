---
"cargo/orin-firkin": minor
---

**One declaration reached twice is not a duplicate:** when two member files re-export the same original declaration (`compat.ts` re-exporting `./array/chunk`), firkin keeps the first without `export.duplicate`. Two different declarations with one name still warn, and the first file in path order wins.
