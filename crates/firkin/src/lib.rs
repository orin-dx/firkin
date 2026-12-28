//! tsconfig-aware, monorepo-aware TypeScript barrel file generator.

pub mod analyzer;
#[cfg(feature = "cli")]
pub mod cli;
pub mod config;
pub mod error;
pub mod file_io;
pub mod generator;
pub mod output;
pub mod report;
pub mod scanner;
pub mod session;
pub mod tsconfig;
pub mod types;
pub mod verify;
pub mod watch;
pub mod workspace;

pub use error::{FirkinError, Result};
pub use session::Session;
