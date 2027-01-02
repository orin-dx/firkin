---
"cargo/orin-firkin": minor
---

**firkin suggests `"sideEffects": false` only when it is safe, and warns when the flag is set on code that has side effects:** following the hint no longer lets bundlers drop polyfills, CSS imports, registrations or global assignments.

- The `derived.lazy-barrel` hint appears only when `package.json` has no `sideEffects` field and no module the barrels reach runs code at load time.
- The new warning `package.side-effects-conflict` fires when `package.json` sets `"sideEffects": false` and a reached module runs code by design: a bare `import "./x"`, a top-level call or assignment, a decorator or a static block. `count` says how many and `files` lists them; list those files in a `sideEffects` array instead.
- A binding such as `export const x = create()` withholds the hint but does not warn, since dropping it with its unused exports is what `false` asks for.
- `"sideEffects": true` and a glob array are left alone: no hint, no warning.
- The check is syntactic: any top-level statement other than an import with bindings, an export, a declaration, or a binding to a literal, function or `/* @__PURE__ */` call counts. Modules outside the project root are left to their own package.
- **Library:** `EntryPlan::side_effect_modules` maps each reached module that may run code at load to a `LoadEffect` (`Possible` or `Certain`).
