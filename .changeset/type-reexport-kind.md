---
"cargo/orin-firkin": patch
---

**Types re-exported through another file stay type-only in the barrel.** When `facade.ts` has `export { Shape } from "./shapes"` and `Shape` is a type, the barrel now writes `export type { Shape }`, so `tsc --isolatedModules` no longer rejects the barrel with TS1205.

- The kind follows the re-export chain to the declaration: named and `as`-aliased re-exports, names a file gets through `export *`, `import` then `export { X }`, and an intermediate `export type` or `import type`.
- The chain is followed through the files the barrel analyzes. A type declared in a file the barrel does not analyze, such as one outside the entry's directory or in `node_modules`, keeps the kind its re-export is written with.
