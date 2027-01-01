//! Entry resolution: validated entry paths and `package.json` `exports` mapped back to source files.

use std::collections::BTreeMap;

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use rustc_hash::FxHashSet;
use serde_json::Value as JsonValue;

use super::entry_refs::{check_entry_refs, effective_skip};
use super::firkin_toml::{DefaultsToml, EntriesToml, FirkinToml};
use super::package_json::PackageJsonInfo;
use super::{ProjectOverrides, SkipScope};
use crate::error::{FirkinError, Result};
use crate::file_io::{ensure_output_contained, normalize_lexical};
use crate::scanner::compute_peer_boundaries;
use crate::types::{DepthMode, EntriesMode, Provenanced, ResolvedEntry, ValueSource};

/// Validates and normalizes an entry output path, rejecting any path that escapes `project_root`.
///
/// The path must stay inside the root lexically (no leading `..`, no absolute path elsewhere) and after symlinks
/// are resolved: an entry under a symlinked `src` that points outside the project is refused too.
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::config::validate_entry_path;
/// let resolved = validate_entry_path(Utf8Path::new("/repo/pkg"), "index", "src/index.ts")?;
/// assert_eq!(resolved, "/repo/pkg/src/index.ts");
/// # Ok::<(), firkin::FirkinError>(())
/// ```
pub fn validate_entry_path(project_root: &Utf8Path, entry_name: &str, raw_path: &str) -> Result<Utf8PathBuf> {
    if raw_path.trim().is_empty() {
        return Err(FirkinError::EntryPathEscapesRoot {
            entry: entry_name.to_owned(),
            path: Utf8PathBuf::from(raw_path),
            resolved: None,
            root: project_root.to_owned(),
        });
    }

    let candidate = Utf8Path::new(raw_path);
    let norm_root = normalize_lexical(project_root);

    if candidate.is_absolute() {
        let norm_candidate = normalize_lexical(candidate);
        let Ok(rel) = norm_candidate.strip_prefix(&norm_root) else {
            return Err(FirkinError::EntryPathEscapesRoot {
                entry: entry_name.to_owned(),
                path: Utf8PathBuf::from(raw_path),
                resolved: None,
                root: project_root.to_owned(),
            });
        };
        if rel.as_str().is_empty() {
            return Err(FirkinError::EntryPathEscapesRoot {
                entry: entry_name.to_owned(),
                path: Utf8PathBuf::from(raw_path),
                resolved: None,
                root: project_root.to_owned(),
            });
        }
        ensure_output_contained(project_root, entry_name, &norm_candidate)?;
        return Ok(norm_candidate);
    }

    let mut depth_segments: Vec<&str> = Vec::new();
    for component in candidate.components() {
        match component {
            Utf8Component::CurDir => {}
            Utf8Component::Normal(seg) => depth_segments.push(seg),
            Utf8Component::ParentDir => {
                if depth_segments.pop().is_none() {
                    return Err(FirkinError::EntryPathEscapesRoot {
                        entry: entry_name.to_owned(),
                        path: Utf8PathBuf::from(raw_path),
                        resolved: None,
                        root: project_root.to_owned(),
                    });
                }
            }
            Utf8Component::RootDir | Utf8Component::Prefix(_) => {
                return Err(FirkinError::EntryPathEscapesRoot {
                    entry: entry_name.to_owned(),
                    path: Utf8PathBuf::from(raw_path),
                    resolved: None,
                    root: project_root.to_owned(),
                });
            }
        }
    }

    if depth_segments.is_empty() {
        return Err(FirkinError::EntryPathEscapesRoot {
            entry: entry_name.to_owned(),
            path: Utf8PathBuf::from(raw_path),
            resolved: None,
            root: project_root.to_owned(),
        });
    }

    let mut resolved = norm_root;
    for seg in depth_segments {
        resolved.push(seg);
    }
    ensure_output_contained(project_root, entry_name, &resolved)?;
    Ok(resolved)
}

/// Returns `true` when entries are derived from `package.json`: an explicit `package-json` mode, or no mode at all
/// for a manifest with an `exports` field.
///
/// Explicit `[entries]` maps in `firkin.toml` always take precedence over `entries_mode` so setting
/// `workspace.entries = "package-json"` never overwrites an explicit `[entries]` table.
#[must_use]
pub fn uses_package_json_entries(
    project_toml: Option<&FirkinToml>,
    workspace_defaults: Option<&DefaultsToml>,
    override_entries_mode: Option<EntriesMode>,
    pkg_json: Option<&PackageJsonInfo>,
) -> bool {
    if let Some(EntriesToml::Map(entries)) = project_toml.and_then(|cfg| cfg.entries.as_ref())
        && !entries.is_empty()
    {
        return false;
    }
    if let Some(mode) = override_entries_mode {
        return mode == EntriesMode::PackageJson;
    }
    if let Some(EntriesToml::Mode(mode)) = project_toml.and_then(|cfg| cfg.entries.as_ref()) {
        return *mode == EntriesMode::PackageJson;
    }
    if let Some(mode) = project_toml.and_then(|cfg| cfg.workspace.as_ref()).and_then(|ws| ws.entries) {
        return mode == EntriesMode::PackageJson;
    }
    if let Some(mode) = workspace_defaults.and_then(|defaults| defaults.entries) {
        return mode == EntriesMode::PackageJson;
    }
    pkg_json.is_some_and(|pkg| pkg.has_exports)
}

pub(super) fn resolve_entries(
    project_root: &Utf8Path,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
    pkg_json: Option<&PackageJsonInfo>,
    overrides: &ProjectOverrides,
    skip_scope: SkipScope,
) -> Result<Provenanced<Vec<ResolvedEntry>>> {
    let project_cfg = project_toml.map(|(_, cfg)| cfg);
    let defaults_cfg = workspace_defaults.map(|(_, d)| d);
    // Explicit override entries replace the entries a manifest's `exports` would imply, unless package.json entries
    // were asked for by mode, in which case the overrides are added on top.
    let use_package_json = uses_package_json_entries(project_cfg, defaults_cfg, overrides.entries_mode, pkg_json)
        && (overrides.entries.is_empty()
            || uses_package_json_entries(project_cfg, defaults_cfg, overrides.entries_mode, None));

    let mut only_modules = false;
    let (mut raw_entries, mut source): (BTreeMap<String, String>, ValueSource) = if let Some((path, cfg)) = project_toml
        && let Some(EntriesToml::Map(entries)) = cfg.entries.as_ref()
        && !entries.is_empty()
    {
        (entries.clone(), ValueSource::ProjectConfig(path.to_owned()))
    } else if use_package_json && let Some(pkg) = pkg_json.filter(|p| !p.exports_entries.is_empty()) {
        // A subpath that maps to an implementation module is published as written: it is not a barrel and has no
        // territory, so it stays an ordinary member file of whichever barrel contains it.
        let map: BTreeMap<String, String> = pkg
            .exports_entries
            .iter()
            .filter(|(name, _)| !pkg.module_entries.contains(*name))
            .map(|(k, v)| (k.clone(), v.as_str().to_owned()))
            .collect();
        only_modules = map.is_empty();
        (map, ValueSource::PackageJson(pkg.path.clone()))
    } else {
        (BTreeMap::new(), ValueSource::Default)
    };

    if !overrides.entries.is_empty() {
        for (name, path) in &overrides.entries {
            raw_entries.insert(name.clone(), path.clone());
        }
        source = overrides.source.value_source();
    }

    if raw_entries.is_empty() && !overrides.fallback_entries.is_empty() && !only_modules {
        raw_entries = overrides.fallback_entries.clone();
        source = ValueSource::Default;
    }

    if raw_entries.is_empty() && !only_modules {
        raw_entries.insert("index".to_owned(), "src/index.ts".to_owned());
        source = ValueSource::Default;
    }

    let skip = effective_skip(project_toml, overrides);
    check_entry_refs(&raw_entries, &skip, project_toml, overrides, skip_scope)?;
    let skip_set: FxHashSet<&str> = skip.value.iter().map(String::as_str).collect();

    let mut resolved = Vec::with_capacity(raw_entries.len());
    for (name, raw_path) in raw_entries {
        let output_path = validate_entry_path(project_root, &name, &raw_path)?;
        let source_dir = output_path
            .parent()
            .filter(|p| !p.as_str().is_empty())
            .map_or_else(|| project_root.to_owned(), Utf8Path::to_owned);

        let toml_override = project_toml.and_then(|(_, cfg)| cfg.entry.get(&name));
        let mem_override = overrides.entry.get(&name);
        let depth = mem_override
            .and_then(|o| o.depth)
            .or_else(|| toml_override.and_then(|o| o.depth))
            .unwrap_or(DepthMode::Recursive);
        let exclude_dirs = mem_override
            .and_then(|o| o.exclude_dirs.clone())
            .or_else(|| toml_override.and_then(|o| o.exclude_dirs.clone()))
            .unwrap_or_default();
        let skipped = skip_set.contains(name.as_str());

        resolved.push(ResolvedEntry {
            name,
            output_path,
            source_dir,
            depth,
            exclude_dirs,
            peer_excluded_subtrees: Vec::new(),
            peer_output_paths: Vec::new(),
            skipped,
        });
    }

    compute_peer_boundaries(&mut resolved);

    Ok(Provenanced::new(resolved, source))
}

pub(super) fn relative_dir(project_root: &Utf8Path, dir: &Utf8Path) -> Option<Utf8PathBuf> {
    let norm_root = normalize_lexical(project_root);
    let norm_dir = normalize_lexical(dir);
    if norm_dir.is_absolute() { norm_dir.strip_prefix(&norm_root).ok().map(Utf8Path::to_owned) } else { Some(norm_dir) }
}

pub(super) fn collect_exports_entries(
    project_root: &Utf8Path,
    exports: &JsonValue,
    rel_out_dir: Option<&Utf8Path>,
    rel_root_dir: Option<&Utf8Path>,
    entries: &mut BTreeMap<String, Utf8PathBuf>,
    unmapped: &mut Vec<String>,
) {
    match exports {
        JsonValue::String(target) => {
            if let Some(mapped) = map_target_to_source(project_root, target, rel_out_dir, rel_root_dir) {
                entries.insert("index".to_owned(), mapped);
            } else {
                unmapped.push(".".to_owned());
            }
        }
        JsonValue::Object(map) => {
            let is_subpath_map = map.keys().any(|k| k.starts_with('.'));
            if is_subpath_map {
                for (key, val) in map {
                    // `./package.json` is metadata, and a `null` target is an exclusion: neither is a subpath to map.
                    if key == "./package.json" || is_excluded_export(val) {
                        continue;
                    }
                    if key.contains('*') {
                        unmapped.push(key.clone());
                        continue;
                    }
                    if let Some(mapped) = map_export_value_to_source(project_root, val, rel_out_dir, rel_root_dir) {
                        insert_export_entry(entries, export_key_to_entry_name(key), mapped);
                    } else {
                        unmapped.push(key.clone());
                    }
                }
            } else if let Some(mapped) = map_export_value_to_source(project_root, exports, rel_out_dir, rel_root_dir) {
                entries.insert("index".to_owned(), mapped);
            } else {
                unmapped.push(".".to_owned());
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::Array(_) => {
            unmapped.push(".".to_owned());
        }
    }
}

/// Adds a derived entry unless another subpath already maps to the same source, as `"."` and `"./index.js"` aliases
/// do: one barrel is written once, under the shorter entry name.
fn insert_export_entry(entries: &mut BTreeMap<String, Utf8PathBuf>, name: String, source: Utf8PathBuf) {
    let existing = entries.iter().find(|(_, path)| **path == source).map(|(existing, _)| existing.clone());
    match existing {
        Some(existing) if (existing.len(), existing.as_str()) <= (name.len(), name.as_str()) => {}
        Some(existing) => {
            entries.remove(&existing);
            entries.insert(name, source);
        }
        None => {
            entries.insert(name, source);
        }
    }
}

/// Whether an `exports` value hides its subpath: `null`, or conditions that are all `null`, as Node and tsc read it.
fn is_excluded_export(value: &JsonValue) -> bool {
    match value {
        JsonValue::Null => true,
        JsonValue::Object(map) => !map.is_empty() && map.values().all(is_excluded_export),
        JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) | JsonValue::Array(_) => false,
    }
}

fn export_key_to_entry_name(key: &str) -> String {
    if key == "." { "index".to_owned() } else { key.strip_prefix("./").unwrap_or(key).to_owned() }
}

fn map_export_value_to_source(
    project_root: &Utf8Path,
    value: &JsonValue,
    rel_out_dir: Option<&Utf8Path>,
    rel_root_dir: Option<&Utf8Path>,
) -> Option<Utf8PathBuf> {
    match value {
        JsonValue::String(target) => map_target_to_source(project_root, target, rel_out_dir, rel_root_dir),
        JsonValue::Object(map) => {
            // `types`, `import` and `default` point closest to the source; any other condition (`require`, `node`,
            // a custom one) still names a file Node resolves, so it is tried next, in key order.
            let preferred = ["types", "import", "default"];
            let others = map.iter().filter(|(condition, _)| !preferred.contains(&condition.as_str()));
            preferred
                .iter()
                .filter_map(|condition| map.get(*condition))
                .chain(others.map(|(_, nested)| nested))
                .find_map(|nested| map_export_value_to_source(project_root, nested, rel_out_dir, rel_root_dir))
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::Array(_) => None,
    }
}

fn strip_built_extension(path: &str) -> Option<(&str, bool)> {
    for ext in [".d.mts", ".d.cts", ".d.ts", ".mjs", ".cjs", ".js"] {
        if let Some(stem) = path.strip_suffix(ext) {
            return Some((stem, false));
        }
    }
    for ext in [".tsx", ".ts"] {
        if let Some(stem) = path.strip_suffix(ext) {
            return Some((stem, true));
        }
    }
    None
}

pub(super) fn map_target_to_source(
    project_root: &Utf8Path,
    target: &str,
    rel_out_dir: Option<&Utf8Path>,
    rel_root_dir: Option<&Utf8Path>,
) -> Option<Utf8PathBuf> {
    if target.contains('*') {
        return None;
    }

    let target_path = Utf8Path::new(target);
    if target_path.is_absolute() {
        return None;
    }

    let clean = normalize_lexical(target_path);
    if clean.as_str().is_empty() || clean.components().any(|c| c == Utf8Component::ParentDir) {
        return None;
    }

    let (stem, is_ts_source) = strip_built_extension(clean.as_str())?;
    if is_ts_source {
        let full = project_root.join(&clean);
        return (full.is_file() || full.parent().is_some_and(Utf8Path::is_dir)).then_some(full);
    }

    let stem_path = Utf8Path::new(stem);
    let remainder = match rel_out_dir {
        Some(out_dir) if !out_dir.as_str().is_empty() => stem_path.strip_prefix(out_dir).ok()?,
        Some(_) => stem_path,
        None => {
            stem_path.strip_prefix("dist").ok().or_else(|| stem_path.strip_prefix("build").ok()).unwrap_or(stem_path)
        }
    };

    let src_stem = match rel_root_dir {
        Some(root_dir) if !root_dir.as_str().is_empty() => {
            if remainder.starts_with(root_dir) {
                remainder.to_owned()
            } else {
                root_dir.join(remainder)
            }
        }
        Some(_) | None => {
            if remainder.starts_with("src") {
                remainder.to_owned()
            } else {
                Utf8Path::new("src").join(remainder)
            }
        }
    };

    resolve_source_stem(project_root, &src_stem)
}

fn resolve_source_stem(project_root: &Utf8Path, src_stem: &Utf8Path) -> Option<Utf8PathBuf> {
    let script_file = project_root.join(format!("{src_stem}.ts"));
    let component_file = project_root.join(format!("{src_stem}.tsx"));

    match (script_file.is_file(), component_file.is_file()) {
        (true, true) => None,
        (true, false) => Some(script_file),
        (false, true) => Some(component_file),
        (false, false) => {
            let dir_path = project_root.join(src_stem);
            if dir_path.is_dir() {
                let index_script = dir_path.join("index.ts");
                let index_component = dir_path.join("index.tsx");
                match (index_script.is_file(), index_component.is_file()) {
                    (true, true) => None,
                    (true | false, false) => Some(index_script),
                    (false, true) => Some(index_component),
                }
            } else if script_file.parent().is_some_and(Utf8Path::is_dir) {
                Some(script_file)
            } else {
                None
            }
        }
    }
}
