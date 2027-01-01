---
"cargo/orin-firkin": patch
---

**`firkin watch` no longer misses files written while it starts watching a directory:** a file saved at startup, or into a workspace package while `watch` is picking that package up, now lands in the barrel without a second edit.

- After it starts watching new directories, `watch` scans once more one debounce window later. That scan prints a report only when it changes a barrel or clears an error.
