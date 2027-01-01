---
"cargo/orin-firkin": minor
---

**Deep `export *` chains, `extends` chains and nested sources cannot crash `firkin`:** repository content never aborts the CLI, `watch`, the Node addon or a dev server with a stack overflow.

- An `export *` chain of any length is followed to its end, and each file is parsed once per run.
- A tsconfig `extends` chain of more than 64 configs, including a referenced project's, is the error `firkin::tsconfig::extends_depth`, naming the config that starts the chain.
