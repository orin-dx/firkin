//! Entry-name references: which `skip` list applies, and the check that every `skip` name and
//! `[entry.<name>]` table names a resolved entry.

use std::collections::{BTreeMap, BTreeSet};

use camino::Utf8Path;

use super::firkin_toml::{FirkinToml, find_closest_key};
use super::{ProjectOverrides, SkipScope};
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
    skip_scope: SkipScope,
) -> Result<()> {
    let entries: Vec<&str> = entries.keys().map(String::as_str).collect();
    let entries = entries.as_slice();
    let checked_by_workspace = overrides.skip.is_some() && skip_scope == SkipScope::Workspace;
    if !checked_by_workspace {
        for name in skip.value {
            ensure_known(entries, EntryRefKey::Skip, name, &skip.source)?;
        }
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

/// Fails on the first override `skip` name that is an entry of none of the planned projects. The suggestion and
/// the listed entries come from the union of every project's entry names.
pub(crate) fn check_workspace_skip<'a>(
    overrides: &ProjectOverrides,
    entry_names: impl IntoIterator<Item = &'a str>,
) -> Result<()> {
    let Some(skip) = &overrides.skip else {
        return Ok(());
    };
    let union: BTreeSet<&str> = entry_names.into_iter().collect();
    let union: Vec<&str> = union.into_iter().collect();
    let origin = overrides.source.value_source();
    for name in skip {
        ensure_known(&union, EntryRefKey::Skip, name, &origin)?;
    }
    Ok(())
}

/// `known` is sorted and deduplicated, so the error lists entries in name order.
fn ensure_known(known: &[&str], key: EntryRefKey, name: &str, origin: &ValueSource) -> Result<()> {
    if known.binary_search(&name).is_ok() {
        return Ok(());
    }
    Err(FirkinError::UnknownEntry {
        key,
        name: name.to_owned(),
        origin: origin.clone(),
        suggestion: find_closest_key(name, known).map(str::to_owned),
        known: known.iter().map(|k| (*k).to_owned()).collect(),
    })
}
