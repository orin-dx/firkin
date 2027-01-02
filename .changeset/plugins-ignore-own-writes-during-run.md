---
"@orin-dx/firkin": patch
---

**The Vite dev server no longer runs generate twice at startup:** the first run's own barrel writes no longer count as a change, in Vite or in a Rolldown watch build.

- A file event that arrives while a generate runs is judged against that run's result. An edit to a file the run read still triggers one follow-up run.
