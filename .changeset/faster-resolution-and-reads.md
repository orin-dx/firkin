---
"cargo/orin-firkin": patch
---

**Faster `generate` on large packages, most of all when files import Node builtins:** a 10,000-file package whose files import `node:fs` and `path` now costs about a quarter of the CPU it did, the same as one without those imports.

- An unresolvable builtin or package import no longer throws away every cached module lookup.
- Resolved paths and file reads take fewer system calls: about 25% less CPU on 10,000 plain files and 37% fewer instructions on es-toolkit.
- Generated barrels do not change.
