---
"cargo/orin-firkin": minor
---

**Barrels follow `package.json` `exports`:** with no `firkin.toml`, each `exports` subpath that maps to a barrel source becomes an entry.

- A subpath whose source declares its own exports (`./hash` mapping to `src/hash.ts`) is published as written: firkin never writes it, it stays in the barrel that contains it, and `entries.module-target` (info) names it.
- Wildcard subpaths (`./*`) report `entries.unmapped` at `info`, since they expose files directly.
- A subpath behind any condition maps: `types`, `import` and `default` first, then `require`, `node` or any other condition in key order.
- A `null` subpath, or one whose conditions are all `null`, is an exclusion and is skipped without a diagnostic.
- Two subpaths that map to the same source (`.` and `./index.js`) give one entry, named after the shorter key.
- Explicit entries (`--entry`, plugin `entries`) replace the entries `exports` implies, unless `entries = "package-json"` asks for both.
- `firkin init` no longer writes an `[entries]` table for entries `exports` already defines, and the workspace root config it writes no longer sets `[workspace] entries = "config"`.

**Breaking:** a package with `exports` used to get only `src/index.ts`; it now gets one barrel per mapped barrel subpath. To keep the old behavior, set `entries = "config"` in `firkin.toml` (or under `[workspace]` or `[defaults]`), or `workspace: { entries: "config" }` in the plugin options.
