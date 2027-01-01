---
"cargo/orin-firkin": patch
---

**A re-export that only an `export *` cycle could satisfy is now counted as `export * cycle`, not `own barrel`:** `omittedExports`, the generate summary and `firkin explain` now name the real reason.

- The name is declared nowhere, so it stays out of the barrel as before; the `cycle.export-star` warning names the cycle.
- A route that passes an `export *` of the entry's own barrel is still counted as `own barrel`.
