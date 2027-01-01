---
"cargo/orin-firkin": patch
---

**Deep `export *` chains, deep `extends` chains and deeply nested sources no longer crash `firkin`:** repository content can no longer abort the CLI, `watch`, the Node addon or a dev server with a stack overflow.

- An `export *` chain of any length is followed to its end. Before, a chain of about 1,000 files aborted the process.
- Each file is parsed once per run, so a long chain whose files are all scanned plans in milliseconds instead of seconds.
- A source nested about 20,000 parentheses deep parses instead of aborting.
- A tsconfig `extends` chain of more than 64 configs is now the error `firkin::tsconfig::extends_depth`, naming the config that starts the chain. Referenced projects' chains are checked too. Before, a chain of about 1,800 configs aborted the process.
