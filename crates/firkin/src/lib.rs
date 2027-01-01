//! tsconfig-aware, monorepo-aware TypeScript barrel file generator.
//!
//! The consumer API is [`Session`] and the items re-exported here, plus the [`types`], [`report`] and [`error`]
//! modules and, with the `cli` feature, [`run_cli`].

/// Declares implementation modules: crate-private by default, public under the unstable `internals` feature so
/// this crate's own integration tests and benches can reach pipeline stages directly. Without the `cli` feature the
/// code only the CLI reaches is unused, so dead-code checks apply to builds with it.
macro_rules! internal_modules {
    ($($(#[$attr:meta])* $name:ident),+ $(,)?) => {
        $(
            $(#[$attr])*
            #[cfg(feature = "internals")]
            #[doc(hidden)]
            pub mod $name;
            $(#[$attr])*
            #[cfg(not(feature = "internals"))]
            #[cfg_attr(not(feature = "cli"), allow(dead_code, unused_imports))]
            pub(crate) mod $name;
        )+
    };
}

internal_modules!(
    analyzer,
    #[cfg(feature = "cli")]
    cli,
    config,
    file_io,
    generator,
    output,
    scanner,
    session,
    tsconfig,
    verify,
    watch,
    workspace,
);

pub mod error;
pub mod report;
pub mod types;

#[cfg(feature = "cli")]
pub use cli::run as run_cli;
pub use config::{CommonSettingsToml, DefaultsToml, EntryOverride, ProjectOverrides, load_workspace_defaults};
pub use error::{FirkinError, Result};
pub use file_io::{FileIoError, FileIoOp, canonicalize_best_effort, into_utf8_path, resolve_path};
pub use session::{Session, WorkspacePlanResult};
pub use workspace::{WorkspaceKind, WorkspaceRoot, find_workspace_root};
