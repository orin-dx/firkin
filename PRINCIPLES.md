# Principles

What firkin believes, and why. See [ARCHITECTURE.md](ARCHITECTURE.md) for how these get built.

## Design tenets

**Parse once.** Each file is parsed once per run (or once per process in watch and NAPI use). Later stages read the owned analysis and never re-parse.

**The compiler config is the config.** If `tsconfig.json` already says it (file set, `stripInternal`, module resolution, `paths`), firkin reads it and does not ask again. Every derived value can be explained with `firkin explain`.

**Determinism.** Same input, same bytes, on any machine and any thread count. Files, exports and diagnostics are sorted before they are emitted. Serialized maps are `BTreeMap`.

**Never drop silently.** A skipped file, an unresolved star re-export, a cut list or an invalid pattern carries a count or a diagnostic. An unknown config value is an error, not a default.

**Write only on change.** Content is compared LF-normalized. Equal content means no write, so watchers do not loop.

**Verify is first class.** `firkin verify` is the CI gate. A stale barrel fails the build with a diff that says what is missing and what is extra.

**Thread-safe parallel analysis.** Each file's analysis produces self-contained owned data, so files parse in parallel across CPU cores and cached results stay reusable across watch rebuilds and bundler sessions.

**Graceful degradation.** A file with syntax errors reports the parse error and does not abort the run. One failing project in a workspace does not stop the others.

**Workflows, not primitives.** Commands finish a task in one call and print the next action. Output is bounded, counted and token-cheap by default.

## Non-goals

Deliberately not built, and why:

- **A per-directory `index.ts` mode.** Encourages the barrel chains the ecosystem is moving away from and fights peer boundaries.
- **Nested `export * from "./sub"` chains.** `directory-modules` stops at real module boundaries, which is the better model.
- **A whole-package import graph.** oxlint's `import/no-cycle` owns that. firkin reports only cycles a barrel causes ([ADR 0003](docs/adr/0003-cycle-scope-is-barrel-induced-cycles.md)).
- **Script config (`firkin.config.ts`).** A Rust CLI should not need a JavaScript runtime ([ADR 0002](docs/adr/0002-toml-config-and-no-script-config.md)).
- **Config in `package.json`.**
- **Formatting generated output.** The project's formatter owns formatting.
- **Bundle-size linting.** oxlint's `no-barrel-file` covers the common case.
- **Vue and Svelte single-file components.** Demand-gated.
- **A persistent index or daemon.** Runs are stateless. The parse cache lives for one process (watch mode, NAPI addon) and is not written to disk.
- **tree-sitter for TypeScript.** OXC is the native, arena-owned parser already chosen across the suite.

## Platform coverage

macOS and Linux, on `aarch64` and `x86_64`. Windows is out of scope.
