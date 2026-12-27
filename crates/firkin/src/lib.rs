//! tsconfig-aware, monorepo-aware TypeScript barrel file generator.

pub mod analyzer;
pub mod config;
pub mod error;
pub mod file_io;
pub mod generator;
pub mod scanner;
pub mod session;
pub mod tsconfig;
pub mod types;
pub mod verify;
pub mod workspace;

pub use error::{FirkinError, Result};
pub use session::Session;
