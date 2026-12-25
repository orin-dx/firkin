# CLAUDE.md

@AGENTS.md

This file adds only what's specific to Claude Code.

## Skills

- **`/wisp:fix`** before proposing a fix for a test failure or unexpected behavior. It starts from a test that fails on the original bug.
- **`/wisp:build`** before writing implementation code for a module. The spec's fixtures (`fixtures/`) drive its tests.
- **`/wisp:explore`** before any design change not already covered by `docs/adr/` or `docs/spec/11-research-and-decisions.md`.

## Verification

Before claiming a command or module works, run it against the fixtures in `docs/spec/02-baseline-behavior.md` and `docs/spec/09-testing.md`, not just `cargo check`. For tsconfig and specifier behavior, run the `tsc` oracle.

<!-- entire-agent:begin -->
<!-- Entire agent instructions are inherited through AGENTS.md. -->
<!-- entire-agent:end -->
