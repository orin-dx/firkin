# 2. TOML config, and no script config

**Status:** Accepted **Date:** 2026-12-25

## Context

The ecosystem has moved from config embedded in `package.json` to dedicated files, and modern JavaScript tools use `*.config.ts`. firkin is a Rust CLI first. It cannot execute a TypeScript or JavaScript config file without starting a JavaScript runtime, which would make the monorepo mode and CI verify depend on Node. The sibling tools (`callisto.toml`) use TOML.

## Decision

`firkin.toml` is the only config file. There is no `package.json` field and no `firkin.config.ts`. A JSON Schema generated from the Rust types (`firkin schema`) gives editors completion. Vite and Rolldown plugin users pass the same options as an object, and the object overrides the file per key.

## Consequences

- One loader, one schema, one precedence order across CLI, NAPI, plugins and moon tasks.
- Users who want programmatic config build the plugin options object in their `vite.config.ts`. They get type safety from the exported option types.
- No dynamic config, no imports of shared TypeScript config packages. Shared settings use `[defaults]` in a workspace root file (`extends` is deferred past v0.1).
- Supersedes an earlier planning suggestion of `firkin.config.ts`.

## Alternatives considered

- **`firkin.config.ts` with `defineConfig`.** Best editor experience for JavaScript users. Rejected: forces a JavaScript runtime into the Rust CLI path.
- **`package.json` `"firkin"` key.** Rejected: against the ecosystem direction (pnpm 11 stopped reading its `pnpm` field) and grows `package.json`.
- **JSON.** Viable, no comments. TOML gives comments and matches the suite.
