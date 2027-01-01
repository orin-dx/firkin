---
"cargo/orin-firkin": minor
---

**`export default` is counted, not lifted:** a member file's default export never enters a barrel, and the summary counts it under `exports left out` (`omittedExports` in JSON and TOON, and in `firkin explain`).
