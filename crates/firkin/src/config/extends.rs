//! `extends` chains: the `firkin.toml` files a project file inherits shared settings from, loaded base first.

use std::fs;

use camino::{Utf8Path, Utf8PathBuf};
use rustc_hash::FxHashSet;

use super::firkin_toml::{CommonSettingsToml, FirkinToml, parse_firkin_toml};
use crate::error::{FirkinError, Result};
use crate::file_io::{FileIoError, canonicalize_best_effort};

/// Most files one `extends` chain may hold, the project file included and a file reached twice counted twice.
pub(super) const MAX_EXTENDS_FILES: usize = 64;

/// Shared settings read from one file reached through `extends`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtendedToml {
    /// The file, canonicalized.
    pub path: Utf8PathBuf,
    /// The settings it sets.
    pub common: CommonSettingsToml,
}

/// Loads every file `config`, read from `path`, reaches through `extends`, base first: each listed file comes after
/// its own chain and after the files listed before it. A file reached twice keeps only its later place, which
/// resolves every key the same way because the later place already overrides the earlier one.
///
/// Each file the walk tries to read is pushed to `read` before it is read, so on failure `read` still names the
/// missing or broken file and every file before it.
pub(super) fn load_extends_chain(
    path: &Utf8Path,
    config: &FirkinToml,
    read: &mut Vec<Utf8PathBuf>,
) -> Result<Vec<ExtendedToml>> {
    let mut walk = Walk { root: path, stack: vec![canonicalize_best_effort(path)], files: 1, chain: Vec::new(), read };
    walk.follow(path, config)?;
    let mut seen = FxHashSet::default();
    let mut chain: Vec<ExtendedToml> =
        walk.chain.into_iter().rev().filter(|ext| seen.insert(ext.path.clone())).collect();
    chain.reverse();
    Ok(chain)
}

struct Walk<'a> {
    root: &'a Utf8Path,
    read: &'a mut Vec<Utf8PathBuf>,
    /// Canonical paths from the project file to the file being followed.
    stack: Vec<Utf8PathBuf>,
    /// Files reached so far, the project file included.
    files: usize,
    chain: Vec<ExtendedToml>,
}

impl Walk<'_> {
    fn follow(&mut self, path: &Utf8Path, config: &FirkinToml) -> Result<()> {
        let Some(extends) = &config.extends else {
            return Ok(());
        };
        let dir = path.parent().unwrap_or_else(|| Utf8Path::new(""));
        for spec in extends.paths() {
            if !(spec.starts_with("./") || spec.starts_with("../")) {
                return Err(FirkinError::InvalidConfig {
                    path: path.to_owned(),
                    detail: format!("`extends` path `{spec}` must start with `./` or `../`"),
                });
            }
            let target = canonicalize_best_effort(&dir.join(spec));
            if let Some(start) = self.stack.iter().position(|seen| *seen == target) {
                let mut chain = self.stack[start..].to_vec();
                chain.push(target);
                return Err(FirkinError::ConfigExtendsCycle { chain });
            }
            self.files += 1;
            if self.files > MAX_EXTENDS_FILES {
                return Err(FirkinError::ConfigExtendsDepth { path: self.root.to_owned(), limit: MAX_EXTENDS_FILES });
            }
            self.read.push(target.clone());
            let base = load_base(path, &target)?;
            self.stack.push(target.clone());
            self.follow(&target, &base)?;
            self.stack.pop();
            self.chain.push(ExtendedToml { path: target, common: base.common });
        }
        Ok(())
    }
}

/// Reads one file reached through `extends` from `from`. It may set only shared settings and `extends`, so a base
/// cannot declare entries or workspace settings that would apply to every project extending it.
fn load_base(from: &Utf8Path, target: &Utf8Path) -> Result<FirkinToml> {
    let content = match fs::read_to_string(target) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(FirkinError::ConfigExtendsMissing { path: from.to_owned(), target: target.to_owned() });
        }
        Err(err) => return Err(FileIoError::read(target, err).into()),
    };
    let base = parse_firkin_toml(target, &content)?;
    let project_only = [
        ("entries", base.entries.is_some()),
        ("entry", !base.entry.is_empty()),
        ("skip", base.skip.is_some()),
        ("enabled", base.enabled.is_some()),
        ("workspace", base.workspace.is_some()),
        ("defaults", base.defaults.is_some()),
    ];
    if let Some((key, _)) = project_only.into_iter().find(|(_, set)| *set) {
        return Err(FirkinError::InvalidConfig {
            path: target.to_owned(),
            detail: format!("`{key}` cannot be set in a file reached through `extends`; set it in the project file"),
        });
    }
    Ok(base)
}
