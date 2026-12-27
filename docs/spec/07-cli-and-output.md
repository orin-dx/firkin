# 07. CLI and output

One CLI, in Rust (`clap` derive). Each npm platform package ships the native `firkin` binary alongside the `.node` addon ([08](08-napi-and-plugins.md#npm-packages)), so there is one implementation of flags, exit codes and output with no Node startup overhead.

Design rule from the suite: commands are workflows, not library calls. An agent should finish a task in one call.

## Commands

| Command | Does |
| --- | --- |
| `firkin generate` (default) | Regenerate barrels, write what changed, report diagnostics |
| `firkin verify` | Same pipeline, writes nothing, exits 1 if any barrel is stale. `generate --check` is an alias |
| `firkin explain [PATH]` | Why a file is in or out of a barrel, which tsconfig and settings applied and where each value came from |
| `firkin watch` | Regenerate on change under entry territories |
| `firkin init` | Detect project layout first, confirm only judgment calls interactively (`--yes` skips prompts), and write minimal `firkin.toml` overrides only |
| `firkin schema` | Print the JSON Schema for `firkin.toml` |

Every command takes the common flags below. `frk` is the same binary under a short name.

## Common flags

| Flag | Meaning |
| --- | --- |
| `--cwd <dir>` | Project directory (default: current) |
| `--workspace` / `--all` | Every project under the workspace root ([05](05-monorepo.md)); auto-enabled at a workspace root with no `src/` |
| `--root <dir>` | Workspace root override |
| `--config <path>` | Use this `firkin.toml` |
| `--entry <name=path>` | Add or override an entry, repeatable |
| `--skip <name>` | Skip an entry, repeatable |
| `--type-format <declaration\|modifier>` | |
| `--strip-internal` / `--no-strip-internal` | Override the derived default |
| `--specifier-extension <auto\|none\|js\|ts>` | |
| `--cycles <warn\|error\|off>` | |
| `--force` | Overwrite an existing target file even if it contains hand-written non-export statements (overrides the non-barrel overwrite guard) |
| `--yes` / `-y` | Accept detected defaults without prompting (`init`, for non-interactive shells and coding agents) |
| `--format <text\|json\|toon>` | Output format (default `text`; `toon` for agents) |
| `--verbose` | Include `derived.*` info diagnostics and stack traces on error |
| `--quiet` | Errors only |

Unknown flags are errors. A typo such as `--tyype-format` must not be accepted.

`--entries <json>` from the predecessor's npm CLI is dropped in favor of repeatable `--entry`. Entry paths must stay inside `--cwd`; a path that escapes it is a usage error.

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

`firkin explain` with no path prints the resolved configuration with the source of each value:

```
tsconfig: tsconfig.build.json (extends @org/tsconfig/library.json)
type_format: declaration (default)
strip_internal: true (tsconfig stripInternal)
specifier_extension: js (moduleResolution nodenext, package type module)
entries: index=src/index.ts (firkin.toml)
files: 214 matched, 31 excluded (tests 12, stories 9, tsconfig exclude 10)
```

`firkin explain <path>` answers one file: included or excluded, which rule decided, and which barrel exports it.

## `init`

`firkin init` follows a minimal-question flow:

1. **Detect first.** Inspect `tsconfig.json`, `package.json`, build config, workspace markers, and existing entry files before asking anything.
2. **Confirm only judgment calls.** In an interactive TTY, prompt only where detection cannot decide unambiguously (such as multiple candidate entries or workspace root `[defaults]` versus a single project). Print what `tsconfig.json` already supplies without asking.
3. **Non-interactive mode.** Pass `--yes` (`-y`) for scripts, CI, and coding agents to accept the detected defaults with zero prompts.
4. **Write minimal overrides only.** Emit only keys that differ from built-in defaults or cannot be derived from `tsconfig.json`. Do not repeat `strip_internal`, `specifier_extension`, or `exclude` values that tsconfig already provides.

## Errors

User-facing errors derive `miette::Diagnostic` with a code and a fix, as in `callisto`. Library errors use one `thiserror` enum `FirkinError` composed with `#[from]` and `#[source]`. File I/O failures are a structured `FileIoError` variant, not a string.
