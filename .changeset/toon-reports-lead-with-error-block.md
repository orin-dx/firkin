---
"cargo/orin-firkin": patch
---

**A failing `--format toon` report now starts with an `error:` block, and TOON errors no longer print `exit_code:`:** an agent reading the text sees the failure without checking the exit status.

- `generate`, `verify` and a workspace `explain` with an error diagnostic lead with `error: invalid_input` and the first error's `[code] message`. A `verify` with stale barrels leads with `error: conflict` and `message: <n> of <total> barrels are stale`. The report follows unchanged.
- Fatal TOON errors drop the `exit_code:` line. The process exit status still carries it: `1`, or `2` for usage and config errors.
