---
"cargo/orin-firkin": minor
---

**Initial release of `firkin` (`frk`):** tsconfig-aware, monorepo-aware TypeScript barrel generator built in Rust on OXC, shipping as a standalone CLI, NAPI-RS Node addon, and Vite/Rolldown plugins.

- Reads `tsconfig.json` (including `extends`, `${configDir}`, `paths`, `moduleResolution`, and `stripInternal`) and emits explicit `export` and `export type` declarations compatible with `verbatimModuleSyntax` and `isolatedModules`, with the right specifier extensions for `NodeNext`, `Bundler`, and `CommonJS`.
- Detects monorepos (`pnpm-workspace.yaml`, npm/yarn/bun workspaces, `.moon/workspace.yml`) automatically and shares one parse cache and resolver across packages.
- Detects `export *` cycles and barrel self-imports with configurable severity (`--cycles warn|error|off`), and refuses to overwrite handwritten non-barrel files unless `--force` is passed.
- Ships `firkin` (and its short alias `frk` via npm and Cargo) with `generate`, `verify` (`--check`), `explain`, `watch`, `init`, and `schema` commands in `text`, `json`, and `toon` output formats, plus `@orin-dx/firkin` NAPI bindings and Vite/Rolldown plugins.
