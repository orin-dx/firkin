---
"cargo/orin-firkin": patch
---

**A long-lived session (watch, the NAPI addon, the Vite and Rolldown plugins) now gives the same barrels as a fresh run after you change `entries`, `strip_internal` or files:** the parse cache holds only what each file declares, and every entry's own barrel and `@internal` setting are applied on each run.

- Moving an entry's barrel onto a file another module re-exports with `export *` no longer leaves that file's exports in the new barrel.
- Switching `strip_internal` or planning several entries reuses one parse per file instead of parsing once per setting.
- An `export *` of the entry's own barrel, which is never followed, is now counted as `own barrel` in `omittedExports`, the generate summary and `firkin explain`.
- Renamed and deleted files no longer stay in the cache of a long-running watch or dev server.
