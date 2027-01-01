//! `compilerOptions` fields `oxc_resolver` does not expose, read from each config and merged along the `extends` chain.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use json_strip_comments::StripComments;
use oxc_resolver::{ExtendsField, ResolveOptions, Resolver, TsConfig};
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::{Map, Value};

use crate::error::{FirkinError, Result};
use crate::file_io::{canonicalize_best_effort, into_utf8_path, normalize_lexical};
use crate::types::{Diagnostic, DiagnosticCode, DiagnosticLevel};

#[derive(Debug, Clone)]
pub(super) enum FieldState<T> {
    Unset,
    Cleared,
    Set(T),
}

impl<T: Clone> FieldState<T> {
    pub(super) fn into_option(self) -> Option<T> {
        match self {
            Self::Set(value) => Some(value),
            Self::Unset | Self::Cleared => None,
        }
    }

    fn inherit_from(&mut self, base: &Self) {
        match self {
            Self::Unset => match base {
                Self::Unset => {}
                Self::Cleared => *self = Self::Cleared,
                Self::Set(value) => *self = Self::Set(value.clone()),
            },
            Self::Cleared | Self::Set(_) => {}
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct ExtraFields {
    pub(super) strip_internal: FieldState<bool>,
    pub(super) module_resolution: FieldState<String>,
    pub(super) allow_importing_ts_extensions: FieldState<bool>,
    pub(super) root_dir: FieldState<(String, Utf8PathBuf)>,
    pub(super) content_mappers: FieldState<Vec<String>>,
}

impl Default for ExtraFields {
    fn default() -> Self {
        Self {
            strip_internal: FieldState::Unset,
            module_resolution: FieldState::Unset,
            allow_importing_ts_extensions: FieldState::Unset,
            root_dir: FieldState::Unset,
            content_mappers: FieldState::Unset,
        }
    }
}

impl ExtraFields {
    fn inherit_from(&mut self, base: &Self) {
        self.strip_internal.inherit_from(&base.strip_internal);
        self.module_resolution.inherit_from(&base.module_resolution);
        self.allow_importing_ts_extensions.inherit_from(&base.allow_importing_ts_extensions);
        self.root_dir.inherit_from(&base.root_dir);
        self.content_mappers.inherit_from(&base.content_mappers);
    }
}

pub(super) struct ExtraFieldsLoader<'a> {
    resolver: &'a Resolver,
    root_path: &'a Utf8Path,
    diagnostics: &'a mut Vec<Diagnostic>,
    active: FxHashSet<PathBuf>,
    cache: FxHashMap<PathBuf, ExtraFields>,
}

impl<'a> ExtraFieldsLoader<'a> {
    fn new(resolver: &'a Resolver, root_path: &'a Utf8Path, diagnostics: &'a mut Vec<Diagnostic>) -> Self {
        Self { resolver, root_path, diagnostics, active: FxHashSet::default(), cache: FxHashMap::default() }
    }

    fn resolve(&mut self, tsconfig: &TsConfig, is_root: bool) -> Result<ExtraFields> {
        let key = tsconfig.path().to_path_buf();
        if let Some(cached) = self.cache.get(&key) {
            return Ok(cached.clone());
        }
        if !self.active.insert(key.clone()) {
            // Circular `extends` is already reported by `oxc_resolver`.
            return Ok(ExtraFields::default());
        }

        let utf8_path = into_utf8_path(key.clone())?;
        let mut merged = match parse_extra_fields_from_file(&utf8_path) {
            Ok(fields) => fields,
            Err(reason) if is_root => {
                self.active.remove(&key);
                return Err(FirkinError::TsconfigLoad { path: self.root_path.to_owned(), reason });
            }
            Err(reason) => {
                self.diagnostics.push(Diagnostic::new(
                    DiagnosticLevel::Warn,
                    DiagnosticCode::TsconfigDiagnostic,
                    format!("failed to parse extended tsconfig `{utf8_path}`: {reason}"),
                    Some(utf8_path),
                ));
                ExtraFields::default()
            }
        };

        // Later entries in an `extends` array override earlier ones.
        let bases = resolve_direct_bases(self.resolver, tsconfig);
        for base in bases.iter().rev() {
            let base_fields = self.resolve(base, false)?;
            merged.inherit_from(&base_fields);
        }

        self.active.remove(&key);
        self.cache.insert(key, merged.clone());
        Ok(merged)
    }
}

pub(super) fn load_extra_fields(
    resolver: &Resolver,
    root: &TsConfig,
    root_path: &Utf8Path,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<ExtraFields> {
    let mut loader = ExtraFieldsLoader::new(resolver, root_path, diagnostics);
    loader.resolve(root, true)
}

fn resolve_direct_bases(resolver: &Resolver, tsconfig: &TsConfig) -> Vec<Arc<TsConfig>> {
    let extended = tsconfig.extended_paths();
    if extended.is_empty() {
        return Vec::new();
    }

    match &tsconfig.extends {
        None => Vec::new(),
        Some(ExtendsField::Single(_)) => {
            let Some(first) = extended.first() else {
                return Vec::new();
            };
            resolver.resolve_tsconfig(first).ok().into_iter().collect()
        }
        Some(ExtendsField::Multiple(specs)) => {
            let mut bases = Vec::with_capacity(specs.len());
            let dir = tsconfig.directory();

            for spec in specs {
                let matched_path = if spec.starts_with('.') || spec.starts_with('/') {
                    find_relative_extends_match(dir, spec, extended)
                } else {
                    resolve_package_extends_match(dir, spec, extended)
                };
                let Some(base_path) = matched_path else {
                    continue;
                };
                if let Ok(base_ts) = resolver.resolve_tsconfig(&base_path) {
                    bases.push(base_ts);
                }
            }
            bases
        }
    }
}

fn resolve_package_extends_match(dir: &Path, spec: &str, extended: &[PathBuf]) -> Option<PathBuf> {
    let candidates = package_extends_candidates(dir, spec);
    let canon_candidates: Vec<Utf8PathBuf> = candidates.iter().map(|c| canonicalize_best_effort(c)).collect();
    for ext in extended {
        if let Some(ext_utf8) = Utf8Path::from_path(ext) {
            let ext_norm = normalize_lexical(ext_utf8);
            if candidates.iter().any(|candidate| candidate == &ext_norm) {
                return Some(ext.clone());
            }
            let ext_canon = canonicalize_best_effort(ext_utf8);
            if canon_candidates.iter().any(|candidate| candidate == &ext_canon) {
                return Some(ext.clone());
            }
        }
    }
    candidates.into_iter().next().map(Utf8PathBuf::into_std_path_buf)
}

/// Paths a package-style `extends` specifier may name, most likely first: the specifier as written, then with
/// `.json`, then as a directory holding `tsconfig.json`.
pub(super) fn package_extends_candidates(dir: &Path, spec: &str) -> Vec<Utf8PathBuf> {
    let options = ResolveOptions {
        extensions: vec![".json".to_owned()],
        main_files: vec!["tsconfig".to_owned()],
        condition_names: vec!["types".to_owned(), "import".to_owned(), "node".to_owned(), "default".to_owned()],
        ..ResolveOptions::default()
    };
    let pkg_resolver = Resolver::new(options);
    let mut candidates = Vec::new();
    let mut queries = vec![spec.to_owned()];
    if !Path::new(spec).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json")) {
        queries.push(format!("{spec}.json"));
        queries.push(format!("{spec}/tsconfig.json"));
    }
    for query in queries {
        if let Ok(res) = pkg_resolver.resolve(dir, &query)
            && let Some(utf8) = Utf8Path::from_path(res.path())
        {
            let norm = normalize_lexical(utf8);
            if !candidates.contains(&norm) {
                candidates.push(norm);
            }
        }
    }
    candidates
}

/// Paths a relative `extends` specifier may name, in the order they are tried.
pub(super) fn relative_extends_candidates(dir: &Utf8Path, spec: &str) -> Vec<Utf8PathBuf> {
    let base = normalize_lexical(&dir.join(spec));
    let mut candidates = vec![base.clone()];
    if !base.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json")) {
        candidates.push(Utf8PathBuf::from(format!("{base}.json")));
    }
    candidates.push(base.join("tsconfig.json"));
    candidates
}

fn find_relative_extends_match(dir: &Path, spec: &str, extended: &[PathBuf]) -> Option<PathBuf> {
    let utf8_dir = Utf8Path::from_path(dir)?;
    let candidates = relative_extends_candidates(utf8_dir, spec);
    let canon_candidates: Vec<Utf8PathBuf> = candidates.iter().map(|c| canonicalize_best_effort(c)).collect();

    for ext in extended {
        let Some(ext_utf8) = Utf8Path::from_path(ext) else {
            continue;
        };
        let ext_norm = normalize_lexical(ext_utf8);
        if candidates.iter().any(|candidate| candidate == &ext_norm) {
            return Some(ext.clone());
        }
        let ext_canon = canonicalize_best_effort(ext_utf8);
        if canon_candidates.iter().any(|candidate| candidate == &ext_canon) {
            return Some(ext.clone());
        }
    }
    None
}

/// Reads a JSONC config file into a JSON value; `None` for a file that is empty after comments are stripped.
pub(super) fn read_jsonc_value(path: &Utf8Path) -> std::result::Result<Option<Value>, String> {
    let raw = fs::read_to_string(path.as_std_path()).map_err(|err| err.to_string())?;
    let without_bom = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
    let mut stripped = String::with_capacity(without_bom.len().max(32) + 1);
    StripComments::new(without_bom.as_bytes()).read_to_string(&mut stripped).map_err(|err| err.to_string())?;

    if stripped.trim().is_empty() {
        return Ok(None);
    }
    serde_json::from_str(&stripped).map(Some).map_err(|err| err.to_string())
}

fn parse_extra_fields_from_file(path: &Utf8Path) -> std::result::Result<ExtraFields, String> {
    let Some(value) = read_jsonc_value(path)? else {
        return Ok(ExtraFields::default());
    };
    let compiler_options = value.get("compilerOptions").and_then(Value::as_object);
    let declaring_dir = path.parent().unwrap_or(Utf8Path::new("."));

    let root_dir = match extract_string(compiler_options, "rootDir") {
        FieldState::Unset => FieldState::Unset,
        FieldState::Cleared => FieldState::Cleared,
        FieldState::Set(raw_dir) => FieldState::Set((raw_dir, declaring_dir.to_owned())),
    };

    Ok(ExtraFields {
        strip_internal: extract_bool(compiler_options, "stripInternal"),
        module_resolution: extract_string(compiler_options, "moduleResolution"),
        allow_importing_ts_extensions: extract_bool(compiler_options, "allowImportingTsExtensions"),
        root_dir,
        content_mappers: extract_content_mappers(&value, compiler_options),
    })
}

fn extract_bool(compiler_options: Option<&Map<String, Value>>, key: &str) -> FieldState<bool> {
    match compiler_options.and_then(|co| co.get(key)) {
        Some(Value::Null) => FieldState::Cleared,
        Some(Value::Bool(flag)) => FieldState::Set(*flag),
        None | Some(Value::Number(_) | Value::String(_) | Value::Array(_) | Value::Object(_)) => FieldState::Unset,
    }
}

fn extract_string(compiler_options: Option<&Map<String, Value>>, key: &str) -> FieldState<String> {
    match compiler_options.and_then(|co| co.get(key)) {
        Some(Value::Null) => FieldState::Cleared,
        Some(Value::String(text)) => FieldState::Set(text.clone()),
        None | Some(Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_)) => FieldState::Unset,
    }
}

fn extract_content_mappers(root: &Value, compiler_options: Option<&Map<String, Value>>) -> FieldState<Vec<String>> {
    let raw = compiler_options.and_then(|co| co.get("contentMappers")).or_else(|| root.get("contentMappers"));
    let Some(val) = raw else {
        return FieldState::Unset;
    };
    match val {
        Value::Null => FieldState::Cleared,
        Value::Array(items) => {
            let mappers =
                items.iter().map(|item| item.as_str().map_or_else(|| item.to_string(), str::to_owned)).collect();
            FieldState::Set(mappers)
        }
        Value::Object(map) => FieldState::Set(map.keys().cloned().collect()),
        Value::String(single) => FieldState::Set(vec![single.clone()]),
        Value::Bool(_) | Value::Number(_) => FieldState::Unset,
    }
}
