---
"cargo/orin-firkin": minor
---

**`@internal` exports are left out by default:** barrels never publish exports marked `/** @internal */`, whatever `compilerOptions.stripInternal` says, and the summary counts them.

- To keep them, set `strip_internal = false`, pass `--no-strip-internal`, or set `stripInternal: false` in the plugin options.
