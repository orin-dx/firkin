//! `package.json` discovery and reading: module type, workspaces globs and `exports` metadata.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use camino::{Utf8Path, Utf8PathBuf};
use serde_json::Value as JsonValue;

use super::entries::{collect_exports_entries, map_target_to_source, relative_dir};
use crate::analyzer::declares_own_exports;
use crate::error::{FirkinError, Result};
use crate::file_io::FileIoError;

/// Extracted metadata and reverse-mapped entry points from a `package.json` manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageJsonInfo {
    /// Path to the `package.json` file.
    pub path: Utf8PathBuf,
    /// Package `name` field, if present.
    pub name: Option<String>,
    /// Package `type` field (`"module"` or `"commonjs"`), if present.
    pub module_type: Option<String>,
    /// Whether the manifest declares a non-null `exports` field.
    pub has_exports: bool,
    /// Whether the manifest declares a non-empty `workspaces` definition.
    pub has_workspaces: bool,
    /// Entry paths reverse-mapped back to source `.ts`/`.tsx` files.
    pub exports_entries: BTreeMap<String, Utf8PathBuf>,
    /// Mapped entry names whose source file declares its own exports, so it is a module rather than a barrel.
    pub module_entries: BTreeSet<String>,
    /// Export keys that could not be mapped unambiguously to a source file.
    pub unmapped_exports: Vec<String>,
    /// Wildcard subpath export keys (`./utils/*`), which expose files directly and have no barrel.
    pub wildcard_exports: Vec<String>,
    /// What the `sideEffects` field declares.
    pub side_effects: SideEffects,
}

/// The `sideEffects` declaration of a `package.json`, which bundlers read to decide what code they may drop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SideEffects {
    /// No `sideEffects` field, or a value that is neither a boolean nor an array.
    #[default]
    Unset,
    /// `"sideEffects": true`: every module may have side effects.
    True,
    /// `"sideEffects": false`: no module has side effects, so bundlers may drop any module whose exports go unused.
    False,
    /// `"sideEffects": [globs]`: the package lists the files with side effects itself.
    Patterns,
}

impl SideEffects {
    fn from_json(value: Option<&JsonValue>) -> Self {
        match value {
            Some(JsonValue::Bool(true)) => Self::True,
            Some(JsonValue::Bool(false)) => Self::False,
            Some(JsonValue::Array(_)) => Self::Patterns,
            Some(JsonValue::Null | JsonValue::Number(_) | JsonValue::String(_) | JsonValue::Object(_)) | None => {
                Self::Unset
            }
        }
    }
}

/// Extracts workspace member glob patterns from a parsed `package.json` JSON value.
///
/// Accepts either a non-empty array of strings (`"workspaces": ["packages/*"]`) or a Yarn-style
/// object (`"workspaces": { "packages": ["packages/*"] }`). Rejects `false`, `[]`, `{}`, and `null`.
pub(crate) fn package_json_workspaces_globs(value: &JsonValue) -> Option<Vec<String>> {
    let workspaces = value.as_object()?.get("workspaces")?;
    let array = match workspaces {
        JsonValue::Array(items) => items,
        JsonValue::Object(map) => map.get("packages")?.as_array()?,
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => return None,
    };
    let patterns: Vec<String> = array
        .iter()
        .filter_map(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    (!patterns.is_empty()).then_some(patterns)
}

/// Walks `start_dir` and its ancestors to find the nearest existing `package.json` and returns its
/// `"type"` field (`"module"` or `"commonjs"`), stopping at the first `package.json` encountered
/// even when `"type"` is omitted (matching Node.js and `tsc` ESM boundary semantics).
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::config::read_nearest_package_type;
/// assert_eq!(read_nearest_package_type(Utf8Path::new("/nonexistent/dir")), None);
/// ```
#[must_use]
pub fn read_nearest_package_type(start_dir: &Utf8Path) -> Option<String> {
    find_nearest_package_json_path(start_dir).and_then(|path| {
        let content = fs::read_to_string(&path).ok()?;
        let value: JsonValue = serde_json::from_str(&content).ok()?;
        value
            .as_object()?
            .get("type")
            .and_then(JsonValue::as_str)
            .filter(|t| *t == "module" || *t == "commonjs")
            .map(ToOwned::to_owned)
    })
}

/// Finds the nearest existing `package.json` walking upward from `start_dir`.
pub(crate) fn find_nearest_package_json_path(start_dir: &Utf8Path) -> Option<Utf8PathBuf> {
    for dir in start_dir.ancestors() {
        let candidate = dir.join("package.json");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Reads `<project_root>/package.json` when present and reverse-maps built export paths to source files.
pub fn read_package_json(
    project_root: &Utf8Path,
    out_dir: Option<&Utf8Path>,
    root_dir: Option<&Utf8Path>,
) -> Result<Option<PackageJsonInfo>> {
    let path = project_root.join("package.json");
    let content = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(FileIoError::read(&path, err).into()),
    };

    let value: JsonValue = serde_json::from_str(&content)
        .map_err(|err| FirkinError::PackageJsonParse { path: path.clone(), reason: err.to_string() })?;

    let Some(obj) = value.as_object() else {
        return Err(FirkinError::PackageJsonParse { path, reason: "expected top-level JSON object".to_owned() });
    };

    let name = obj.get("name").and_then(JsonValue::as_str).map(ToOwned::to_owned);
    let module_type = obj
        .get("type")
        .and_then(JsonValue::as_str)
        .filter(|t| *t == "module" || *t == "commonjs")
        .map(ToOwned::to_owned);
    let has_workspaces = package_json_workspaces_globs(&value).is_some();
    let side_effects = SideEffects::from_json(obj.get("sideEffects"));

    let rel_out_dir = out_dir.and_then(|dir| relative_dir(project_root, dir));
    let rel_root_dir = root_dir.and_then(|dir| relative_dir(project_root, dir));

    let mut exports_entries = BTreeMap::new();
    let mut unmapped_exports = Vec::new();
    let exports = obj.get("exports").filter(|v| !v.is_null());

    if let Some(exports) = exports {
        collect_exports_entries(
            project_root,
            exports,
            rel_out_dir.as_deref(),
            rel_root_dir.as_deref(),
            &mut exports_entries,
            &mut unmapped_exports,
        );
    } else if let Some((field, target)) = obj
        .get("module")
        .and_then(JsonValue::as_str)
        .map(|s| ("module", s))
        .or_else(|| obj.get("main").and_then(JsonValue::as_str).map(|s| ("main", s)))
        .or_else(|| obj.get("types").and_then(JsonValue::as_str).map(|s| ("types", s)))
        .or_else(|| obj.get("typings").and_then(JsonValue::as_str).map(|s| ("typings", s)))
    {
        if let Some(mapped) =
            map_target_to_source(project_root, target, rel_out_dir.as_deref(), rel_root_dir.as_deref())
        {
            exports_entries.insert("index".to_owned(), mapped);
        } else {
            unmapped_exports.push(field.to_owned());
        }
    }

    // A wildcard subpath exposes files directly, so it is reported apart from targets that failed to map.
    let (mut wildcard_exports, mut unmapped_exports): (Vec<String>, Vec<String>) =
        unmapped_exports.into_iter().partition(|key| key.contains('*'));
    unmapped_exports.sort();
    unmapped_exports.dedup();
    wildcard_exports.sort();
    wildcard_exports.dedup();

    let mut module_entries = BTreeSet::new();
    for (name, source) in &exports_entries {
        match fs::read_to_string(source) {
            Ok(content) => {
                if declares_own_exports(&content, source) {
                    module_entries.insert(name.clone());
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(FileIoError::read(source, err).into()),
        }
    }

    Ok(Some(PackageJsonInfo {
        path,
        name,
        module_type,
        has_exports: exports.is_some(),
        has_workspaces,
        exports_entries,
        module_entries,
        unmapped_exports,
        wildcard_exports,
        side_effects,
    }))
}
