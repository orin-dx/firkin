# 07. CLI and output

One CLI, in Rust (`clap` derive). Each npm platform package ships the native `firkin` binary alongside the `.node` addon ([08](08-napi-and-plugins.md#npm-packages)), so there is one implementation of flags, exit codes and output with no Node startup overhead.

Design rule from the suite: commands are workflows, not library calls. An agent should finish a task in one call.

## Commands

| Command | Does |
| --- | --- |
| `firkin generate [--check]` (default) | Regenerate barrels, write what changed, report diagnostics (`--check` aliases `verify`) |
| `firkin verify` | Same pipeline, writes nothing, exits 1 if any barrel is stale |
| `firkin explain [PATH]` | Why a file is in or out of a barrel, which tsconfig and settings applied (`depth`, `exclude`, provenance), and any file diagnostics |
| `firkin watch [--debounce-ms <ms>]` | Regenerate when a changed path is an input of the last plan (default debounce `75` ms) |
| `firkin init [--yes]` | Detect project layout first, confirm only judgment calls interactively (`--yes` skips prompts), and write minimal `firkin.toml` overrides only |
| `firkin schema` | Print the JSON Schema for `firkin.toml` |

Every command takes the common flags below. `frk` is the same binary under a short name.

## Common flags

| Flag | Meaning |
| --- | --- |
| `--cwd <dir>` | Project directory (default: current) |
| `--workspace` / `--all` | Every project under the workspace root ([05](05-monorepo.md)); auto-enabled at a workspace root with no `src/` |
| `--root <dir>` | Workspace root override |
| `--config <path>` | Use this `firkin.toml` |
| `--tsconfig <path>` | Use this `tsconfig.json` |
| `--entry <name=path>` | Add or override an entry, repeatable |
| `--skip <name>` | Skip an entry, repeatable |
| `--type-format <declaration\|modifier>` | |
| `--strip-internal` / `--no-strip-internal` | Override the derived default |
| `--specifier-extension <auto\|none\|js\|ts>` | |
| `--cycles <warn\|error\|off>` | |
| `--header` / `--no-header` | Include or omit the generated header comment |
| `--force` | Overwrite an existing target file even if it contains hand-written non-export statements (overrides the non-barrel overwrite guard) |
| `--check` | Verify without writing (`generate` subcommand; alias for `firkin verify`) |
| `--debounce-ms <ms>` | Debounce window after the last change (`watch` subcommand, default `75`) |
| `--yes` / `-y` | Accept detected defaults without prompting (`init`, for non-interactive shells and coding agents) |
| `--format <text\|json\|toon>` | Output format (default `text`; `toon` for agents) |
| `--limit <n>` | Maximum list rows shown before truncating with a counted hint (default `50`) |
| `--verbose` | Include `derived.*` info diagnostics and session telemetry |
| `--quiet` | Errors only |

Unknown flags are errors. A typo such as `--tyype-format` must not be accepted.

`--entries <json>` from the predecessor's npm CLI is dropped in favor of repeatable `--entry`. Entry paths must stay inside `--cwd`; a path that escapes it, lexically or through a symlinked directory, is a usage error.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Success, or nothing changed in `verify` |
| 1 | `verify` found a stale barrel, or any error-level diagnostic, or `cycles = "error"` fired |
| 2 | Usage or config error |

## Output

Output is built from michi `Section`s and rendered through `AgentResponse`. Do not hand-roll TOON lists, structured errors or hints; `michi-core` provides them.

Text format, `generate`, one barrel changed:

```
wrote src/index.ts (42 exports)
unchanged src/server.ts (9 exports)
warn src/components/Button.tsx: imports its own barrel src/index.ts
help: firkin explain src/components/Button.tsx
```

`verify`, one stale:

```
stale src/index.ts
  + Tooltip
  - OldThing
help: firkin generate to update
```

Rules:

- Bounded. Lists longer than a cap (default 50 rows) are cut with a counted help line (`items_returned`/`items_total` in core; the output layer renders the marker and names the flag that brings the rest back).
- Counts, never silence. The summary line always states totals: barrels written, unchanged, skipped files by reason.
- Help lines are actions: the next command to run, not a description.
- JSON is the stable machine format. It contains the same data as the text and TOON renderings. Field names are camelCase and permanent after 1.0.
- TOON is lossy by design and for agents only.
- Core result types are not `Serialize`. The output layer maps them to wire types.

## `explain`

`firkin explain` with no path prints the resolved configuration (including `exclude` and per-entry `depth`) with the source of each value, plus any relevant diagnostics:

```
tsconfig: tsconfig.build.json (extends @org/tsconfig/library.json)
type_format: declaration (default)
strip_internal: true (default)
specifier_extension: js (moduleResolution nodenext, package type module)
cycles: warn (default)
header: true (default)
exclude: **/__fixtures__/** (firkin.toml)
entries: index=src/index.ts [depth=recursive] (firkin.toml)
files: 214 matched, 31 excluded (default-floor 21, tsconfig 10)
```

`firkin explain <path>` answers one file: included or excluded, which rule decided, which barrel exports it, and any diagnostics affecting that file.

## `init`

`firkin init` follows a minimal-question flow:

1. **Detect first.** Inspect `tsconfig.json`, `package.json`, build config, workspace markers, and existing entry files before asking anything.
2. **Confirm only judgment calls.** In an interactive TTY, prompt only where detection cannot decide unambiguously (such as multiple candidate entries or workspace root `[defaults]` versus a single project). Print what `tsconfig.json` already supplies without asking.
3. **Non-interactive mode.** Pass `--yes` (`-y`) for scripts, CI, and coding agents to accept the detected defaults with zero prompts.
4. **Write minimal overrides only.** Emit only keys that differ from built-in defaults or cannot be derived from `tsconfig.json`. Do not repeat `specifier_extension` or `exclude` values that tsconfig already provides, or `[entries]` that `package.json` `exports` already defines.

## Errors

User-facing errors derive `miette::Diagnostic` with a code and a fix, as in `callisto`. In `--format json` and `--format toon`, CLI errors are structured so scripts and coding agents parse failures without scraping terminal text:

- `--format toon` renders michi's `DomainError` block: `error: <class>` (`invalid_input`, `conflict` or `external_failure`), `message: "[<firkin code>] <message>"` and `help[1]: …`. The process exit status carries the exit code; the block does not repeat it.
- A `--format toon` report from `generate`, `verify` or a workspace `explain` that fails leads with the same block, then the report. An error diagnostic gives `invalid_input` with the first error's code and message and a hint pointing at the `diagnostics` section; a `verify` with stale barrels and no error diagnostic gives `conflict` and `<n> of <total> barrels are stale`.
- `--format json` keeps firkin's own `{error:{code,message,help}}` envelope.

Library errors use one `thiserror` enum `FirkinError` composed with `#[from]` and `#[source]`. File I/O failures are a structured `FileIoError` variant, not a string.
