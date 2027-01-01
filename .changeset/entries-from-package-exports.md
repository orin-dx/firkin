---
"cargo/orin-firkin": minor
---

**Barrels follow `package.json` `exports`:** with no `firkin.toml`, each `exports` subpath that maps to a barrel source becomes an entry.

- A subpath whose source declares its own exports (`./hash` mapping to `src/hash.ts`) is published as written: firkin never writes it, it stays in the barrel that contains it, and `entries.module-target` (info) names it.
- Wildcard subpaths (`./*`) report `entries.unmapped` at `info`, since they expose files directly.
- A subpath behind any condition maps: `types`, `import` and `default` first, then `require`, `node` or any other condition in key order.
- A `null` subpath, or one whose conditions are all `null`, is an exclusion and is skipped without a diagnostic.
- Two subpaths that map to the same source (`.` and `./index.js`) give one entry, named after the shorter key.
- Explicit entries (`--entry`, plugin `entries`) replace the entries `exports` implies, unless `entries = "package-json"` asks for both. `entries = "config"` (or `workspace: { entries: "config" }` in the plugin) ignores `exports`.
- `firkin init` writes no `[entries]` table for entries `exports` already defines.
