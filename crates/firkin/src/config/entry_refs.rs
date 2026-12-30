//! Entry-name references: which `skip` list applies, and the check that every `skip` name and
//! `[entry.<name>]` table names a resolved entry.

use std::collections::BTreeMap;

use camino::Utf8Path;

use super::ProjectOverrides;
use super::firkin_toml::{FirkinToml, find_closest_key};
use crate::error::{EntryRefKey, FirkinError, Result};
use crate::types::{Provenanced, ValueSource};

/// Returns the `skip` list from the most specific layer that sets one. Lists replace across layers, so an
/// override list hides the project file's list instead of adding to it.
pub(super) fn effective_skip<'a>(
    project_toml: Option<(&'a Utf8Path, &'a FirkinToml)>,
    overrides: &'a ProjectOverrides,
) -> Provenanced<&'a [String]> {
    if let Some(list) = &overrides.skip {
        return Provenanced::new(list.as_slice(), overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(list) = &cfg.skip
    {
        return Provenanced::new(list.as_slice(), ValueSource::ProjectConfig(path.to_owned()));
    }
    Provenanced::new(&[], ValueSource::Default)
}

/// Fails on the first `skip` name or `[entry.<name>]` key that is not an entry name. Checks the applied
/// `skip` list in its written order, then project-file tables, then override tables, each in name order.
pub(super) fn check_entry_refs<V>(
    entries: &BTreeMap<String, V>,
    skip: &Provenanced<&[String]>,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    overrides: &ProjectOverrides,
) -> Result<()> {
    for name in skip.value {
        ensure_known(entries, EntryRefKey::Skip, name, &skip.source)?;
    }
    if let Some((path, cfg)) = project_toml {
        let origin = ValueSource::ProjectConfig(path.to_owned());
        for name in cfg.entry.keys() {
            ensure_known(entries, EntryRefKey::EntryTable, name, &origin)?;
        }
    }
    let origin = overrides.source.value_source();
    for name in overrides.entry.keys() {
        ensure_known(entries, EntryRefKey::EntryTable, name, &origin)?;
    }
    Ok(())
}

fn ensure_known<V>(entries: &BTreeMap<String, V>, key: EntryRefKey, name: &str, origin: &ValueSource) -> Result<()> {
    if entries.contains_key(name) {
        return Ok(());
    }
    let known: Vec<&str> = entries.keys().map(String::as_str).collect();
    Err(FirkinError::UnknownEntry {
        key,
        name: name.to_owned(),
        origin: origin.clone(),
        suggestion: find_closest_key(name, &known).map(str::to_owned),
        known: known.into_iter().map(str::to_owned).collect(),
    })
}
