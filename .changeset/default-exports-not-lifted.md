---
"cargo/orin-firkin": minor
---

**`export default` is counted, not silently dropped:** a member file's default export is never lifted into a barrel, and each one now shows as `export default` in the summary's `exports left out` count.

**Breaking:** the generate summary has a new `omittedExports` field in JSON and TOON output, `firkin explain` adds an `omit` setting row and an `omittedExports` count, and the text summary appends `N exports left out (...)` when any were. Scripts that match the exact old output need updating.
