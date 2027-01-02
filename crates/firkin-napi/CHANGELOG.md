# firkin-napi

## 0.2.0

_2027-01-02_

### Minor Changes

- **The Vite and Rolldown plugins no longer block the build thread, and rebuild only when a change can alter a barrel:** `generate` now runs off the main thread through the new `generateAsync`, and editing a test file or README stays quiet. ([#43](https://github.com/orin-dx/firkin/pull/43))

  - Native addon: `generateAsync(options)` returns the same result as `generate` as a Promise, computed on the libuv thread pool. A panic rejects the promise instead of aborting the process.
  - Generate results gain `root`, the directory that entry `file` paths are relative to, and `inputs`, the sorted absolute paths the plans read: sources, scanned directories, configs (including ones probed and found absent) and peer barrels. Read `root` and `inputs` instead of assuming the working directory.
  - Targets resolve as the CLI does. At a workspace root with no `src/` and no `[entries]`, `generate` and `verify` run every member, and the result lists `unplannedRoots`, `memberParentDirs` and `workspaceMarkers`. `explain` there is a usage error that names the fix. A `build.lib.entry` or Rolldown `input` keeps the root a single project.
  - At a workspace root, the plugins retry a member after you fix the config that made it fail, and pick up a package you add, without a restart.
  - The plugins rebuild on three kinds of change: an edit to an input, a TypeScript source created or removed under an input directory, and a config file created or removed at or above an input. Barrel writes by firkin itself are ignored unless a barrel is removed.
  - Runs coalesce: one in flight and at most one queued, so a burst of 500 file events runs at most two generates.
  - Rolldown `watchChange` reads `{ event: "create" | "update" | "delete" }`.
  - Vite `buildStart` and `handleHotUpdate` now return promises, and failures in serve mode are logged.
- Joined the `firkin` group at this version.

### Patch Changes

- Dependency updates
  - `orin-firkin` → `0.2.0`

## 0.1.0

_2027-01-01_

### Minor Changes

- Released together with the `firkin` fixed group.
- Joined the `firkin` group at this version.

### Patch Changes

- Dependency updates
  - `orin-firkin` → `0.1.0`

