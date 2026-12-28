---
"cargo/firkin": minor
---

**Initial release of `firkin` (`frk`):** tsconfig-aware, monorepo-aware TypeScript barrel generator built in Rust on OXC, shipping as a standalone CLI, NAPI-RS Node addon, and Vite/Rolldown plugins.

- Reads `tsconfig.json` (including `extends`, `${configDir}`, `paths`, `verbatimModuleSyntax`, `isolatedModules`, `moduleResolution`, and `stripInternal`) to emit exact `export` and `export type` declarations with the right specifier extensions for `NodeNext`, `Bundler`, and `CommonJS`.
- Detects monorepos (`pnpm-workspace.yaml`, npm/yarn/bun workspaces, `.moon/workspace.yml`) automatically and shares one parse cache and resolver across packages.
- Detects `export *` cycles and barrel self-imports with configurable severity (`--cycles warn|error|off`), and refuses to overwrite handwritten non-barrel files unless `--force` is passed.
- Ships `firkin generate`, `firkin verify` (`--check`), `firkin explain`, `firkin watch`, `firkin init`, and `firkin schema` with `text`, `json`, and `toon` output formats, plus `@orin-dx/firkin` NAPI bindings and Vite/Rolldown plugins.
