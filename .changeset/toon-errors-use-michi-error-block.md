---
"cargo/firkin": minor
---

**`--format toon` errors use michi's standard error block.** Agents parse firkin's errors the same way as every other michi tool's: class, firkin code, message and fix.

**Breaking:** a TOON error was `code: firkin::usage` and `message: …` under the `error` type. It is now `error: invalid_input`, then `message: "[firkin::usage] …"`, `exit_code: 1` and `help[1]: …`. Read the firkin code from the bracketed prefix of `message`, which is the same form NAPI errors use. The class is `invalid_input` for usage, config, tsconfig, `package.json` and path errors, `conflict` for `firkin::write::non_barrel_target` and `firkin::workspace::output_collision`, and `external_failure` for I/O. `--format json` and text errors are unchanged.

- TOON table cells over 200 characters are now cut with `…`, which keeps agent output small. A `truncated[N]{row,field,removed}` table lists each cut cell and how many characters it lost; `--format json` keeps full values.
