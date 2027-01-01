---
"cargo/orin-firkin": minor
---

**The `firkin` library exports only its consumer API, and diagnostic codes are a typed `DiagnosticCode` enum:** a misspelled code no longer compiles, and the public surface is what embedders such as the NAPI addon use.

- The public items are `Session`, the `types`, `report` and `error` modules, and these root re-exports: `EntryOverride`, `ProjectOverrides`, `DefaultsToml`, `CommonSettingsToml`, `load_workspace_defaults`, `FileIoError`, `FileIoOp`, `canonicalize_best_effort`, `into_utf8_path`, `resolve_path`, `find_workspace_root`, `WorkspaceRoot`, `WorkspaceKind`, `WorkspacePlanResult`, `resolve_execution_target`, `TargetRequest`, `ExecutionTarget`, `LoadedWorkspaceDefaults`, `FirkinError`, `Result` and, with the `cli` feature, `run_cli`.
- The `analyzer`, `cli`, `config`, `file_io`, `generator`, `output`, `scanner`, `session`, `tsconfig`, `verify`, `watch` and `workspace` modules are no longer public; import the items above from the crate root. `firkin::cli::run` is now `firkin::run_cli`.
- `Diagnostic::code` is a `DiagnosticCode`. `as_str`, `Display` and `FromStr` give and read the dotted form, and `DiagnosticCode::ALL` lists every code. `Diagnostic::new` takes a `DiagnosticCode` instead of a string.
- JSON, TOON, text and NAPI output are unchanged: codes stay dotted strings such as `cycle.export-star`.
