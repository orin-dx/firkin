# 08. NAPI and plugins

## Crates and packages

```
crates/firkin          library and CLI (feature `cli`)
crates/firkin-napi     cdylib, the only crate allowed `unsafe` at the FFI edge (no CLI deps)
packages/firkin        npm: plugins, NAPI loader, thin launcher for the native `firkin` bin
packages/platform/*    generated platform packages (`.node` addon + native `firkin` binary)
```

`unsafe_code` is `deny` workspace-wide. `napi-derive` injects `#[allow(unsafe_code)]` in its glue, which is why the workspace uses `deny` and not `forbid`.

The NAPI crate is separate from the library, as in `caliper` (`crates/binding`), so the library never depends on napi.

## NAPI boundary rules

1. Flat options object: primitives, strings, string lists, and maps of those. No JSON-string options.
2. One `TryFrom<NapiOptions>` for the library options. Every entry point uses it, so validation applies everywhere. An unrecognized enum string is an error naming the value. It is never mapped to a default (the predecessor mapped any unknown `typeFormat` to the default).
3. Every entry point runs inside the panic-containment helper. A panic across the FFI edge in a long-lived dev server takes down the host process, so containment is load-bearing. Use the suite's shared helper; do not write a second mechanism. See `caliper` ADR 0005 and the `michi-core` NAPI support. Spike 0.3 confirms the API.
4. Errors reach JavaScript only as a resolved value or a proper `Error`. No opaque crash, no native panic message.
5. Every option the library reads has a test showing it changes output, and every option the binding accepts is read. This is the lesson of the predecessor's worst regression: a rename in the JS-to-Rust mapping hard-coded per-entry configuration to `None`, and plugin users' per-entry depth and excluded directories were silently ignored until output diverged. A property test over every option, asserting the output changes, is the guard.
6. Output crosses as JSON text or a plain object produced from wire types, never by serializing core types.

## Entry points

| Function | Returns |
| --- | --- |
| `generate(options)` | Results per project, per entry |
| `verify(options)` | Verify results with diagnostics (the predecessor's TypeScript type omitted `diagnostics` from verify results; model them) |
| `explain(options, path?)` | The explain data |

Stateless per call. A process-lifetime `Session` (`ParseCache` + `ResolverCache`) makes repeated calls from a dev server cheap. The CLI is not exposed through NAPI (`run(argv)` is omitted), keeping `crates/firkin-napi` free of CLI dependencies (`clap`, terminal formatting) and smaller to build and ship.

## npm packages

| Package | Contents |
| --- | --- |
| `@orin-dx/firkin` | `.` (types, `defineConfig` helper for plugin options), `./vite-plugin`, `./rolldown-plugin`, `firkin` / `frk` bin launcher |
| `@orin-dx/firkin-darwin-arm64`, `-darwin-x64`, `-linux-arm64-gnu`, `-linux-x64-gnu` | Both the `.node` addon (for plugins) and the native `firkin` binary (for the CLI), as optional dependencies |

Shipping the native `firkin` binary in each `@orin-dx/firkin-<platform>` package alongside the `.node` addon eliminates Node startup overhead for CLI invocations and keeps `crates/firkin-napi` free of CLI dependencies (resolves [open question 6](11-research-and-decisions.md#open-questions)).

Targets match the sibling repos' macOS and Linux four-target set. The loader resolves the platform package with `createRequire`, checks the exported functions exist, and throws an error that names the missing package and the fix. A conformance test uses the same lookup function as production (the predecessor's two lookups drifted and the regression escaped CI).

Build with `tsdown`. `engines.node` follows the sibling repos' minimum; the predecessor required Node 24. Releases go through Callisto (`.github/workflows/callisto-release.yml` is already in the scaffold), which coordinates the platform packages.

Peer dependencies: `vite >=5` and `rolldown` (both optional).

## Plugin options

The options object has the same keys as `firkin.toml`, camelCased ([06](06-config.md#plugin-options-shape)). It overrides the file per key.

## Vite plugin

Name `firkin`, `enforce: "pre"`.

- `config`: read `build.lib.entry`. Normalize: a string becomes `{ index }`; an array becomes `{ index, entry1, entry2, ... }`; a record passes through. Compute the unique parent directories of the entries (entry territories).
- `configureServer`: keep the dev server reference.
- `buildStart`: run generate, log results, invalidate changed barrels in the module graph. No-op invalidation when there is no server (build mode).
- `handleHotUpdate`: refresh the server reference (some hosts skip `configureServer`), return early if the changed file is outside every territory, otherwise run generate and invalidate. This is the incremental dev-loop hook.
- Territory check compares by path component with `path.sep`, so `src/foo` never matches `src/foobar`.
- `invalidateChangedBarrels` invalidates the modules of each result with `changed: true`, so the next import serves fresh content without waiting on the file watcher.

## Rolldown plugin

Name `firkin`.

- `buildStart` (`order: "pre"`): normalize `input` the same way, recompute territories. If nothing relevant changed since the last run, return.
- `watchChange`: set a pending flag only when the changed id is under a territory. Vite config edits, README changes and downstream consumers never set it.
- The pending flag starts true, so the first build always runs.
- Snapshot the flag, clear it, run generate. If generate throws, restore the snapshot so the next `buildStart` retries. Without the restore, one failure silently suppresses every later run until another relevant change.

Territory helpers are duplicated between the two plugins on purpose: a bundler would copy a shared internal module into both outputs anyway.

## Plugin tests

Mock the native loader. Cover: plugin shape; entry normalization for string, array, record and absent input; options forwarded verbatim; logging; the territory boundary; hot-update gating; build mode with no server; the throw-restore behavior; multi-entry territory triggers.

## Logging

`firkin: updated src/index.ts (42 exports)` for changed barrels, then diagnostics by level (`error` and `warn` to stderr, `info` to stdout). The plugin renders from the same wire types as the CLI's JSON output.
