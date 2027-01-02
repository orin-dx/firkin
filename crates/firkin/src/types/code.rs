//! Diagnostic codes and their dotted wire form.

use std::fmt;
use std::str::FromStr;

use crate::error::FirkinError;

/// Declares [`DiagnosticCode`], its wire strings and [`DiagnosticCode::ALL`] from one table, so the list of codes
/// cannot drift from the enum.
macro_rules! diagnostic_codes {
    ($($(#[doc = $doc:literal])+ $variant:ident => $wire:literal,)+) => {
        /// Stable diagnostic code. The dotted lowercase wire form (for example `cycle.export-star`) is what reports,
        /// JSON, TOON and the NAPI binding carry.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum DiagnosticCode {
            $($(#[doc = $doc])+ $variant,)+
        }

        impl DiagnosticCode {
            /// Every code, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            /// Returns the dotted wire form.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)+
                }
            }
        }
    };
}

diagnostic_codes! {
    /// `[defaults]` appears in a `firkin.toml` that is not the workspace root's.
    ConfigIgnoredDefaults => "config.ignored-defaults",
    /// A configured `omit` name matches no export in any entry.
    ConfigUnmatchedOmit => "config.unmatched-omit",
    /// A file imports its own entry barrel.
    CycleBarrelSelfImport => "cycle.barrel-self-import",
    /// A recursive `export *` loop.
    CycleExportStar => "cycle.export-star",
    /// A file imports a peer entry's barrel.
    CyclePeerBarrelImport => "cycle.peer-barrel-import",
    /// `package.json` sets no `sideEffects` field, while no module the barrels reach has top-level side effects.
    DerivedLazyBarrel => "derived.lazy-barrel",
    /// How `specifier_extension = "auto"` resolved.
    DerivedSpecifierExtension => "derived.specifier-extension",
    /// A `package.json` subpath maps to a module that declares its own exports.
    EntriesModuleTarget => "entries.module-target",
    /// A `package.json` `exports` key maps to no single source file.
    EntriesUnmapped => "entries.unmapped",
    /// Two files export different bindings under one name.
    ExportDuplicate => "export.duplicate",
    /// Two files resolve to the same module specifier.
    ExportSpecifierCollision => "export.specifier-collision",
    /// A `CommonJS` `export =` assignment.
    ExportUnsupportedAssignment => "export.unsupported-assignment",
    /// A source file could not be read.
    IoReadError => "io.read-error",
    /// `package.json` sets `"sideEffects": false`, while a module the barrels reach has top-level side effects.
    PackageSideEffectsConflict => "package.side-effects-conflict",
    /// The parser reported syntax errors.
    ParseSyntaxError => "parse.syntax-error",
    /// Entries that re-export each other's barrels did not settle.
    PlanPeersUnsettled => "plan.peers-unsettled",
    /// The project sets `enabled = false`.
    ProjectDisabled => "project.disabled",
    /// `tsconfig.json` `include`/`files` matched no file in the source directory.
    ScanEmptyTsconfigMatch => "scan.empty-tsconfig-match",
    /// An `exclude` glob failed to compile.
    ScanInvalidPattern => "scan.invalid-pattern",
    /// The entry's source directory does not exist.
    ScanMissingSourceDir => "scan.missing-source-dir",
    /// The scanner skipped a nested project.
    ScanNestedProject => "scan.nested-project",
    /// The scanner skipped a path that is not UTF-8.
    ScanNonUtf8Path => "scan.non-utf8-path",
    /// The scanner's directory walk reported an error.
    ScanWalkError => "scan.walk-error",
    /// A relative or alias `export *` target does not exist.
    StarMissingTarget => "star.missing-target",
    /// A bare or external `export *` cannot be enumerated.
    StarUnresolved => "star.unresolved",
    /// `tsconfig.json` enables `allowJs`.
    TsconfigAllowJs => "tsconfig.allow-js",
    /// `tsconfig.json` defines `contentMappers`.
    TsconfigContentMappers => "tsconfig.content-mappers",
    /// A warning or invalid glob from loading `tsconfig.json`.
    TsconfigDiagnostic => "tsconfig.diagnostic",
    /// A watch rebuild failed.
    WatchCycleError => "watch.cycle-error",
    /// The file watcher reported an error event.
    WatchNotifyError => "watch.notify-error",
    /// A workspace member glob failed to compile.
    WorkspaceInvalidGlob => "workspace.invalid-glob",
    /// Workspace discovery skipped a directory that is not UTF-8.
    WorkspaceNonUtf8Path => "workspace.non-utf8-path",
    /// One workspace project failed; its siblings continue.
    WorkspaceProjectError => "workspace.project-error",
    /// `--skip` names were not checked because a project failed to plan.
    WorkspaceSkipUnchecked => "workspace.skip-unchecked",
    /// How many projects workspace discovery skipped.
    WorkspaceSkippedProjects => "workspace.skipped-projects",
    /// Workspace discovery's directory walk reported an error.
    WorkspaceWalkError => "workspace.walk-error",
}

impl fmt::Display for DiagnosticCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DiagnosticCode {
    type Err = FirkinError;

    /// Parses the dotted wire form; anything else is an error naming the rejected value.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL.iter().copied().find(|code| code.as_str() == s).ok_or_else(|| FirkinError::InvalidConfigValue {
            key: "diagnostic code".to_owned(),
            value: s.to_owned(),
            expected: "the dotted codes in the diagnostic catalog",
        })
    }
}

/// Compares with the dotted wire form, so callers can match a code against a string they read from a report.
impl PartialEq<str> for DiagnosticCode {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for DiagnosticCode {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}
