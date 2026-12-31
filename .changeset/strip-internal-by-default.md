---
"cargo/orin-firkin": minor
---

**`@internal` exports are left out by default:** barrels no longer publish exports marked `/** @internal */`, whatever `compilerOptions.stripInternal` says, and the summary counts them.

**Breaking:** `strip_internal` used to follow `tsconfig.json` `stripInternal` (default `false`); it now defaults to `true` and no longer reads tsconfig. To keep `@internal` exports, set `strip_internal = false`, pass `--no-strip-internal`, or set `stripInternal: false` in the plugin options.
