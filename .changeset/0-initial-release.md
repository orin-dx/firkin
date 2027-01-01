---
"cargo/orin-firkin": minor
---

**First release of `firkin` (`frk`):** a tsconfig-aware, monorepo-aware TypeScript barrel generator built in Rust on OXC, shipped as a CLI, a Node addon and Vite/Rolldown plugins.

- Reads `tsconfig.json` (`extends`, `${configDir}`, `paths`, `moduleResolution`) and writes explicit `export` and `export type` statements that work under `verbatimModuleSyntax` and `isolatedModules`, with the specifier extensions `NodeNext`, `Bundler` and `CommonJS` expect.
- `--workspace` runs every package of a moon, pnpm, npm, yarn or bun monorepo in one process.
- Reports `export *` cycles and barrel self-imports (`--cycles warn|error|off`), and refuses to overwrite a handwritten non-barrel file unless you pass `--force`.
- Commands: `generate` (`--check` to verify only), `verify`, `explain`, `watch`, `init` and `schema`, with `text`, `json` and `toon` output.
- Install with `cargo install orin-firkin` (crates.io has no scopes and `firkin` is taken; the binaries and library are still `firkin`) or `npm install -D @orin-dx/firkin`, which also ships `frk` and the plugins.
