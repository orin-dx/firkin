---
"cargo/orin-firkin": patch
---

**`firkin watch` replans when a missing tsconfig `extends` base is created:** a member whose tsconfig extends a file that does not exist yet picks up that file once it appears, and a member whose tsconfig chain fails to load keeps that chain watched.

- The plugin result's `inputs` lists the missing base too, so the Vite and Rolldown plugins replan on a change event for it.
