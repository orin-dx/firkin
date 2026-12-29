---
"cargo/firkin": minor
---

**`omit` leaves named exports out of every barrel:** list export names in `omit = ["legacyHelper"]` in `firkin.toml` or under `[defaults]`, or pass `omit` in the plugin options.

- Each left-out export is counted as `omit` in the summary.
- A name no barrel entry exports warns `config.unmatched-omit`, so a typo never passes silently.
