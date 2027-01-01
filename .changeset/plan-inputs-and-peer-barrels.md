---
"cargo/orin-firkin": minor
---

**One `generate` now leaves `verify` in sync when entries re-export each other's barrels, and `watch` rebuilds when any file a barrel read changes:** a peer barrel's exports come from its plan in the same run, not from the file on disk.

- A source that re-exports a peer entry's barrel (`export * from "../ui"`) sees what that barrel is about to contain, even before the file exists. A second `generate` is no longer needed.
- Barrels that would keep changing each other forever warn `plan.peers-unsettled`, naming the entries in `entries`.
- A name that comes back to an entry around a cycle of peer barrels is re-exported from the member that declares it, with no `export.duplicate`.
- `firkin watch` rebuilds when an `export *` target outside the entry directory changes, including one outside the project. Editing a file no barrel reads, such as a test file beside the sources, no longer triggers a rebuild. Adding, removing or renaming a source under an entry still does.
- `verify` compares the existing barrel's export names with the names the plan emits.
- Library: `EntryPlan` gains `inputs`, every path the plan read, and `export_names`; `AnalyzeContext` gains `peer_plans`, `AnalyzeOutput` gains `inputs` and `ScanResult` gains `directories`.
