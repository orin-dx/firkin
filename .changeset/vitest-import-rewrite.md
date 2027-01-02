---
"@orin-dx/firkin": minor
"cargo/firkin-napi": minor
"cargo/orin-firkin": minor
---

**Vitest tests now load only the modules they import from a barrel:** add `firkinVitestPlugin()` from `@orin-dx/firkin/vitest` to `vitest.config.ts`, and under Vitest `import { a } from "../src/index"` imports `a` from the file the barrel re-exports it from.

- On a 500-module package, summed collect time fell by about 96% and coverage lists 51 files instead of 501.
- It rewrites only when the barrel's `package.json` declares `"sideEffects": false`; otherwise it warns once and leaves imports alone.
- Only the files Vitest runs as tests (its `include`/`exclude`) are rewritten, so code under test still sees a `vi.mock` of the barrel.
- Namespace, default and bare imports, type-only names, and imports of a barrel the file (under any alias of `vi`) or any setup file passes to `vi.mock` keep the barrel, and each file logs how many it kept and why.
- With Vitest's `fsModuleCache` on, a test file's cached rewrite is keyed by the barrels' export maps, `sideEffects` gates and setup files, so the next run picks up a moved export or an edited `package.json`.
- Native addon: each `generate` entry result gains `exports`, every name the barrel emits with its `kind` and the absolute `file` it is re-exported from.
- Library: `EntryPlan`, `EntryGenerateResult` and `report::GenerateEntryReport` gain `exports`, a `Vec` of the new `types::BarrelExport` (`name`, `kind`, `file`).
