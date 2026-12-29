//! TypeScript configuration loading, inheritance resolution, and file-set matching.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use json_strip_comments::StripComments;
use oxc_resolver::{
    ExtendsField, ResolveOptions, Resolver, TsConfig, TsconfigDiscovery, TsconfigOptions, TsconfigReferences,
};
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::{Map, Value};

use crate::error::{FirkinError, Result};
use crate::file_io::{canonicalize_best_effort, into_utf8_path, normalize_lexical};
use crate::types::{Diagnostic, DiagnosticLevel, ResolvedExtension};

const CONFIG_DIR_VAR: &str = "${configDir}";

const KNOWN_TS_JS_EXTENSIONS: &[&str] =
    &[".d.ts", ".d.mts", ".d.cts", ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"];

/// Resolved TypeScript configuration and compiled file-set matchers for a project.
#[derive(Debug, Clone)]
pub struct LoadedTsconfig {
    /// Absolute path to the loaded `tsconfig.json` file.
    pub path: Utf8PathBuf,
    /// Directory containing the loaded `tsconfig.json` file.
    pub directory: Utf8PathBuf,
    /// Transitive `extends` targets resolved by `oxc_resolver`.
    pub extended_paths: Vec<Utf8PathBuf>,
    /// Transitive project `references` tsconfig paths resolved by `oxc_resolver`.
    pub referenced_paths: Vec<Utf8PathBuf>,
    /// Effective `compilerOptions.stripInternal` setting.
    pub strip_internal: Option<bool>,
    /// Effective `compilerOptions.moduleResolution` setting.
    pub module_resolution: Option<String>,
    /// Effective `compilerOptions.module` setting.
    pub module: Option<String>,
    /// Effective `compilerOptions.allowImportingTsExtensions` setting.
    pub allow_importing_ts_extensions: Option<bool>,
    /// Effective `compilerOptions.rewriteRelativeImportExtensions` setting.
    pub rewrite_relative_import_extensions: Option<bool>,
    /// Effective `compilerOptions.allowJs` setting.
    pub allow_js: Option<bool>,
    /// Effective `compilerOptions.outDir` directory, resolved to an absolute path.
    pub out_dir: Option<Utf8PathBuf>,
    /// Effective `compilerOptions.declarationDir` directory, resolved to an absolute path.
    pub declaration_dir: Option<Utf8PathBuf>,
    /// Effective `compilerOptions.rootDir` directory, defaulting to [`Self::directory`].
    pub root_dir: Option<Utf8PathBuf>,
    /// Configured `contentMappers` entries, if any.
    pub content_mappers: Vec<String>,
    /// Whether the config (or its `extends` chain) sets `files` or `include`.
    pub has_files_or_include: bool,
    /// Diagnostics produced while loading and inspecting the configuration.
    pub diagnostics: Vec<Diagnostic>,

    files: Option<Vec<Utf8PathBuf>>,
    include_globs: Option<GlobSet>,
    exclude_globs: Option<GlobSet>,
    default_exclude_dirs: Vec<Utf8PathBuf>,
    symlink_remap: Option<SymlinkRemap>,
    case_insensitive: bool,
}

#[derive(Debug, Clone)]
struct SymlinkRemap {
    canonical_prefix: Utf8PathBuf,
    logical_prefix: Utf8PathBuf,
}

/// Builds an `oxc_resolver` [`Resolver`] configured for TypeScript module resolution.
///
/// # Examples
/// ```
/// # use firkin::tsconfig::build_resolver;
/// let _resolver = build_resolver(None);
/// ```
pub fn build_resolver(tsconfig_path: Option<&Utf8Path>) -> Resolver {
    let options = ResolveOptions {
        extensions: vec![
            ".ts".to_owned(),
            ".tsx".to_owned(),
            ".mts".to_owned(),
            ".cts".to_owned(),
            ".d.ts".to_owned(),
            ".js".to_owned(),
            ".jsx".to_owned(),
            ".mjs".to_owned(),
            ".cjs".to_owned(),
        ],
        extension_alias: vec![
            (".js".to_owned(), vec![".ts".to_owned(), ".tsx".to_owned(), ".d.ts".to_owned(), ".js".to_owned()]),
            (".jsx".to_owned(), vec![".tsx".to_owned(), ".d.ts".to_owned(), ".jsx".to_owned()]),
            (".mjs".to_owned(), vec![".mts".to_owned(), ".d.mts".to_owned(), ".mjs".to_owned()]),
            (".cjs".to_owned(), vec![".cts".to_owned(), ".d.cts".to_owned(), ".cjs".to_owned()]),
        ],
        condition_names: vec!["types".to_owned(), "import".to_owned(), "node".to_owned(), "default".to_owned()],
        tsconfig: tsconfig_path.map(|p| {
            TsconfigDiscovery::Manual(TsconfigOptions {
                config_file: p.as_std_path().to_path_buf(),
                references: TsconfigReferences::Auto,
            })
        }),
        ..ResolveOptions::default()
    };
    Resolver::new(options)
}

/// Walks ancestor directories from `start_dir` and returns the nearest `tsconfig.json`.
///
/// # Examples
/// ```
/// # use camino::Utf8Path;
/// # use firkin::tsconfig::find_nearest_tsconfig;
/// let _found = find_nearest_tsconfig(Utf8Path::new("/nonexistent/project/src"));
/// ```
pub fn find_nearest_tsconfig(start_dir: &Utf8Path) -> Option<Utf8PathBuf> {
    for dir in start_dir.ancestors() {
        let candidate = dir.join("tsconfig.json");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Loads a `tsconfig.json` and its `extends` chain through `oxc_resolver`.
///
/// Returns the resolved [`LoadedTsconfig`] alongside the shared [`Resolver`] bound to that config.
///
/// # Examples
/// ```no_run
/// # use camino::Utf8Path;
/// # use firkin::tsconfig::load_tsconfig;
/// let (_config, _resolver) = load_tsconfig(Utf8Path::new("/path/to/tsconfig.json"))?;
/// # Ok::<(), firkin::FirkinError>(())
/// ```
pub fn load_tsconfig(path: &Utf8Path) -> Result<(LoadedTsconfig, Arc<Resolver>)> {
    let abs_path = absolutize_path(path)?;
    let resolver = Arc::new(build_resolver(Some(&abs_path)));
    let tsconfig = resolver
        .resolve_tsconfig(abs_path.as_std_path())
        .map_err(|err| FirkinError::TsconfigLoad { path: abs_path.clone(), reason: err.to_string() })?;

    let resolved_path = normalize_lexical(&into_utf8_path(tsconfig.path().to_path_buf())?);
    let directory = normalize_lexical(&into_utf8_path(tsconfig.directory().to_path_buf())?);
    let symlink_remap = compute_symlink_remap(&directory);
    let case_insensitive = detect_case_insensitive(&resolved_path);

    let extended_paths = tsconfig
        .extended_paths()
        .iter()
        .map(|p| Ok(normalize_lexical(&into_utf8_path(p.clone())?)))
        .collect::<Result<Vec<_>>>()?;

    let referenced_paths = collect_referenced_paths(&tsconfig)?;

    let mut diagnostics = Vec::new();
    for diag in tsconfig.diagnostics() {
        let diag_path = into_utf8_path(diag.path.clone())?;
        diagnostics.push(Diagnostic::new(
            DiagnosticLevel::Warn,
            "tsconfig.diagnostic",
            diag.error.to_string(),
            Some(diag_path),
        ));
    }

    let extra = load_extra_fields(&resolver, &tsconfig, &resolved_path, &mut diagnostics)?;
    let root_dir = Some(match extra.root_dir.into_option() {
        Some((raw, declaring_dir)) => {
            let root_path = resolve_tsconfig_path(&raw, &declaring_dir, &directory);
            remap_canonical_to_logical(&root_path, symlink_remap.as_ref())
        }
        None => directory.clone(),
    });

    let out_dir = tsconfig
        .compiler_options
        .out_dir
        .as_ref()
        .map(|p| -> Result<Utf8PathBuf> {
            let utf8 = normalize_lexical(&into_utf8_path(p.clone())?);
            Ok(remap_canonical_to_logical(&utf8, symlink_remap.as_ref()))
        })
        .transpose()?;
    let declaration_dir = tsconfig
        .compiler_options
        .declaration_dir
        .as_ref()
        .map(|p| -> Result<Utf8PathBuf> {
            let utf8 = normalize_lexical(&into_utf8_path(p.clone())?);
            Ok(remap_canonical_to_logical(&utf8, symlink_remap.as_ref()))
        })
        .transpose()?;

    let allow_js = tsconfig.compiler_options.allow_js;
    if allow_js == Some(true) {
        diagnostics.push(Diagnostic::new(
            DiagnosticLevel::Info,
            "tsconfig.allow-js",
            "tsconfig enables allowJs, but .js and .jsx files are not currently scanned.",
            Some(resolved_path.clone()),
        ));
    }

    let content_mappers = extra.content_mappers.into_option().unwrap_or_default();
    if !content_mappers.is_empty() {
        diagnostics.push(Diagnostic::new(
            DiagnosticLevel::Info,
            "tsconfig.content-mappers",
            "tsconfig defines contentMappers, but non-TypeScript mapped extensions are not currently scanned.",
            Some(resolved_path.clone()),
        ));
    }

    let has_files_or_include = tsconfig.files.is_some() || tsconfig.include.is_some();

    let files = tsconfig
        .files
        .as_ref()
        .map(|entries| {
            entries
                .iter()
                .map(|p| {
                    let utf8 = normalize_lexical(&into_utf8_path(p.clone())?);
                    Ok(remap_canonical_to_logical(&utf8, symlink_remap.as_ref()))
                })
                .collect::<Result<Vec<_>>>()
        })
        .transpose()?;

    let include_globs = compile_include_globs(
        &tsconfig,
        &directory,
        symlink_remap.as_ref(),
        case_insensitive,
        &resolved_path,
        &mut diagnostics,
    )?;

    let (exclude_globs, default_exclude_dirs) = compile_exclude_matchers(
        &tsconfig,
        &directory,
        out_dir.as_deref(),
        declaration_dir.as_deref(),
        symlink_remap.as_ref(),
        case_insensitive,
        &resolved_path,
        &mut diagnostics,
    )?;

    Diagnostic::sort_deterministic(&mut diagnostics);
    diagnostics.dedup();

    let loaded = LoadedTsconfig {
        path: resolved_path,
        directory,
        extended_paths,
        referenced_paths,
        strip_internal: extra.strip_internal.into_option(),
        module_resolution: extra.module_resolution.into_option(),
        module: tsconfig.compiler_options.module.clone(),
        allow_importing_ts_extensions: extra.allow_importing_ts_extensions.into_option(),
        rewrite_relative_import_extensions: tsconfig.compiler_options.rewrite_relative_import_extensions,
        allow_js,
        out_dir,
        declaration_dir,
        root_dir,
        content_mappers,
        has_files_or_include,
        diagnostics,
        files,
        include_globs,
        exclude_globs,
        default_exclude_dirs,
        symlink_remap,
        case_insensitive,
    };

    Ok((loaded, resolver))
}

impl LoadedTsconfig {
    /// Returns whether `abs_path` is included by this configuration's `files`, `include`, and `exclude` rules.
    ///
    /// # Examples
    /// ```no_run
    /// # use camino::Utf8Path;
    /// # use firkin::tsconfig::load_tsconfig;
    /// let (config, _) = load_tsconfig(Utf8Path::new("/project/tsconfig.json"))?;
    /// let _included = config.includes_file(Utf8Path::new("/project/src/index.ts"));
    /// # Ok::<(), firkin::FirkinError>(())
    /// ```
    pub fn includes_file(&self, abs_path: &Utf8Path) -> bool {
        let candidate = remap_canonical_to_logical(&normalize_lexical(abs_path), self.symlink_remap.as_ref());

        // Explicit `files` entries always bypass `exclude` and default exclusions.
        if let Some(files) = &self.files
            && files.iter().any(|file| paths_equal(file, &candidate, self.case_insensitive))
        {
            return true;
        }

        let Some(include_globs) = &self.include_globs else {
            return false;
        };
        if !include_globs.is_match(candidate.as_str()) {
            return false;
        }

        if let Some(exclude_globs) = &self.exclude_globs {
            !exclude_globs.is_match(candidate.as_str())
        } else {
            let check_path = strip_dir_prefix(&candidate, &self.directory, self.case_insensitive);
            let in_package_dir = check_path.components().any(|component| {
                let seg = component.as_str();
                if self.case_insensitive {
                    seg.eq_ignore_ascii_case("node_modules")
                        || seg.eq_ignore_ascii_case("bower_components")
                        || seg.eq_ignore_ascii_case("jspm_packages")
                } else {
                    matches!(seg, "node_modules" | "bower_components" | "jspm_packages")
                }
            });
            if in_package_dir {
                return false;
            }
            !self.default_exclude_dirs.iter().any(|dir| path_starts_with(&candidate, dir, self.case_insensitive))
        }
    }

    /// Names the fields that decide which files this configuration selects, in Markdown code spans.
    pub(crate) fn selection_fields(&self) -> &'static str {
        match (&self.files, &self.include_globs) {
            (Some(_), None) => "`files`",
            (Some(_), Some(_)) => "`files`/`include`/`exclude`",
            (None, _) => "`include`/`exclude`",
        }
    }

    /// Derives the relative specifier extension style and a human-readable provenance reason.
    ///
    /// `package_type` is the `"type"` field from the nearest `package.json`, if any.
    ///
    /// # Examples
    /// ```no_run
    /// # use camino::Utf8Path;
    /// # use firkin::tsconfig::load_tsconfig;
    /// let (config, _) = load_tsconfig(Utf8Path::new("/project/tsconfig.json"))?;
    /// let (_ext, _reason) = config.resolve_specifier_extension(Some("module"));
    /// # Ok::<(), firkin::FirkinError>(())
    /// ```
    pub fn resolve_specifier_extension(&self, package_type: Option<&str>) -> (ResolvedExtension, String) {
        let is_esm = package_type == Some("module");

        if let Some(mr) = &self.module_resolution {
            match mr.to_ascii_lowercase().as_str() {
                "node16" | "node18" | "node20" | "nodenext" => {
                    if is_esm {
                        (ResolvedExtension::Js, format!("moduleResolution={mr} with package.json type=\"module\""))
                    } else {
                        let pkg = describe_package_type(package_type);
                        (ResolvedExtension::None, format!("moduleResolution={mr} with {pkg}"))
                    }
                }
                "bundler" | "node" | "node10" | "classic" => {
                    (ResolvedExtension::None, format!("moduleResolution={mr} allows extensionless specifiers"))
                }
                other => {
                    (ResolvedExtension::None, format!("moduleResolution={other} defaults to extensionless specifiers"))
                }
            }
        } else if let Some(module) = &self.module {
            match module.to_ascii_lowercase().as_str() {
                "node16" | "node18" | "node20" | "nodenext" => {
                    if is_esm {
                        (
                            ResolvedExtension::Js,
                            format!(
                                "module={module} (implies moduleResolution={module}) with package.json type=\"module\""
                            ),
                        )
                    } else {
                        let pkg = describe_package_type(package_type);
                        (ResolvedExtension::None, format!("module={module} with {pkg}"))
                    }
                }
                other => (
                    ResolvedExtension::None,
                    format!("module={other} with unset moduleResolution allows extensionless specifiers"),
                ),
            }
        } else {
            (
                ResolvedExtension::None,
                "moduleResolution unset (defaults to esnext, extensionless specifiers)".to_owned(),
            )
        }
    }
}

fn describe_package_type(package_type: Option<&str>) -> String {
    package_type
        .map_or_else(|| "no package.json type (CommonJS)".to_owned(), |kind| format!("package.json type=\"{kind}\""))
}

fn collect_referenced_paths(root: &TsConfig) -> Result<Vec<Utf8PathBuf>> {
    let mut visited: FxHashSet<PathBuf> = FxHashSet::default();
    let mut queue: Vec<&TsConfig> = root.references_resolved.iter().map(Arc::as_ref).collect();
    let mut out = Vec::new();

    while let Some(current) = queue.pop() {
        let path = current.path().to_path_buf();
        if !visited.insert(path.clone()) {
            continue;
        }
        out.push(normalize_lexical(&into_utf8_path(path)?));
        for ext in current.extended_paths() {
            if visited.insert(ext.clone()) {
                out.push(normalize_lexical(&into_utf8_path(ext.clone())?));
            }
        }
        for child in &current.references_resolved {
            queue.push(child.as_ref());
        }
    }

    out.sort();
    out.dedup();
    Ok(out)
}

#[derive(Debug, Clone)]
enum FieldState<T> {
    Unset,
    Cleared,
    Set(T),
}

impl<T: Clone> FieldState<T> {
    fn into_option(self) -> Option<T> {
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
struct ExtraFields {
    strip_internal: FieldState<bool>,
    module_resolution: FieldState<String>,
    allow_importing_ts_extensions: FieldState<bool>,
    root_dir: FieldState<(String, Utf8PathBuf)>,
    content_mappers: FieldState<Vec<String>>,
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

struct ExtraFieldsLoader<'a> {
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
                    "tsconfig.diagnostic",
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

fn load_extra_fields(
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

fn find_relative_extends_match(dir: &Path, spec: &str, extended: &[PathBuf]) -> Option<PathBuf> {
    let utf8_dir = Utf8Path::from_path(dir)?;
    let base = normalize_lexical(&utf8_dir.join(spec));
    let mut candidates = vec![base.clone()];
    if !base.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json")) {
        candidates.push(Utf8PathBuf::from(format!("{base}.json")));
    }
    candidates.push(base.join("tsconfig.json"));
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

fn parse_extra_fields_from_file(path: &Utf8Path) -> std::result::Result<ExtraFields, String> {
    let raw = fs::read_to_string(path.as_std_path()).map_err(|err| err.to_string())?;
    let without_bom = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
    let mut stripped = String::with_capacity(without_bom.len().max(32) + 1);
    StripComments::new(without_bom.as_bytes()).read_to_string(&mut stripped).map_err(|err| err.to_string())?;

    if stripped.trim().is_empty() {
        return Ok(ExtraFields::default());
    }

    let value: Value = serde_json::from_str(&stripped).map_err(|err| err.to_string())?;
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

fn compile_include_globs(
    tsconfig: &TsConfig,
    directory: &Utf8Path,
    symlink_remap: Option<&SymlinkRemap>,
    case_insensitive: bool,
    tsconfig_path: &Utf8Path,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<GlobSet>> {
    match (&tsconfig.include, &tsconfig.files) {
        (Some(entries), _) => {
            let set = compile_pattern_list(
                entries,
                PatternUsage::Include,
                directory,
                symlink_remap,
                case_insensitive,
                tsconfig_path,
                diagnostics,
            )?;
            Ok(Some(set))
        }
        (None, Some(_)) => Ok(None),
        (None, None) => {
            let mut builder = GlobSetBuilder::new();
            let escaped = escape_glob_literal(directory.as_str().trim_end_matches('/'));
            let pattern = if escaped.is_empty() { "/**".to_owned() } else { format!("{escaped}/**") };
            let glob = GlobBuilder::new(&pattern)
                .literal_separator(true)
                .backslash_escape(true)
                .case_insensitive(case_insensitive)
                .build()
                .map_err(|err| FirkinError::TsconfigLoad { path: tsconfig_path.to_owned(), reason: err.to_string() })?;
            builder.add(glob);
            let set = builder
                .build()
                .map_err(|err| FirkinError::TsconfigLoad { path: tsconfig_path.to_owned(), reason: err.to_string() })?;
            Ok(Some(set))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_exclude_matchers(
    tsconfig: &TsConfig,
    directory: &Utf8Path,
    out_dir: Option<&Utf8Path>,
    declaration_dir: Option<&Utf8Path>,
    symlink_remap: Option<&SymlinkRemap>,
    case_insensitive: bool,
    tsconfig_path: &Utf8Path,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<(Option<GlobSet>, Vec<Utf8PathBuf>)> {
    if let Some(entries) = &tsconfig.exclude {
        let set = compile_pattern_list(
            entries,
            PatternUsage::Exclude,
            directory,
            symlink_remap,
            case_insensitive,
            tsconfig_path,
            diagnostics,
        )?;
        Ok((Some(set), Vec::new()))
    } else {
        let mut default_dirs = Vec::new();
        if let Some(dir) = out_dir {
            default_dirs.push(dir.to_owned());
        }
        if let Some(dir) = declaration_dir
            && !default_dirs.iter().any(|existing| paths_equal(existing, dir, case_insensitive))
        {
            default_dirs.push(dir.to_owned());
        }
        Ok((None, default_dirs))
    }
}

/// Which tsconfig list a pattern comes from; the two treat a pattern's final segment differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PatternUsage {
    Include,
    Exclude,
}

#[allow(clippy::too_many_arguments)]
fn compile_pattern_list(
    entries: &[PathBuf],
    usage: PatternUsage,
    base_dir: &Utf8Path,
    symlink_remap: Option<&SymlinkRemap>,
    case_insensitive: bool,
    tsconfig_path: &Utf8Path,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for entry in entries {
        let utf8 = normalize_lexical(&into_utf8_path(entry.clone())?);
        let mapped = remap_canonical_to_logical(&utf8, symlink_remap);
        for pattern in expand_tsconfig_pattern(&mapped, usage, base_dir) {
            match GlobBuilder::new(&pattern)
                .literal_separator(true)
                .backslash_escape(true)
                .case_insensitive(case_insensitive)
                .build()
            {
                Ok(glob) => {
                    builder.add(glob);
                }
                Err(err) => {
                    diagnostics.push(Diagnostic::new(
                        DiagnosticLevel::Warn,
                        "tsconfig.diagnostic",
                        format!("invalid tsconfig glob `{pattern}`: {err}"),
                        Some(tsconfig_path.to_owned()),
                    ));
                }
            }
        }
    }
    builder.build().map_err(|err| FirkinError::TsconfigLoad { path: tsconfig_path.to_owned(), reason: err.to_string() })
}

fn expand_tsconfig_pattern(entry: &Utf8Path, usage: PatternUsage, base_dir: &Utf8Path) -> Vec<String> {
    let raw = entry.as_str();
    let trimmed = if raw == "/" { "/" } else { raw.trim_end_matches('/') };
    let escaped = escape_tsconfig_entry(trimmed, base_dir);

    if trimmed == "/" {
        return vec!["/".to_owned(), "/**".to_owned()];
    }

    let last_segment = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let mut patterns = vec![escaped.clone()];

    // tsc reads an include entry as a directory only when its final segment has no `.`, `*` or `?`, so `src/*`
    // matches direct children only. An exclude entry also excludes everything beneath whatever it matches,
    // covering literal directories, `packages/*` and `**/.generated`.
    let implies_directory = match usage {
        PatternUsage::Include => !last_segment.contains(['.', '*', '?']),
        PatternUsage::Exclude => last_segment != "**" && !has_known_ts_js_extension(last_segment),
    };
    if !last_segment.is_empty() && implies_directory {
        patterns.push(format!("{escaped}/**"));
    }

    patterns
}

fn escape_tsconfig_entry(trimmed: &str, base_dir: &Utf8Path) -> String {
    let entry_path = Utf8Path::new(trimmed);
    if let Ok(rel) = entry_path.strip_prefix(base_dir) {
        let base_str = base_dir.as_str().trim_end_matches('/');
        let escaped_base = escape_glob_literal(base_str);
        let rel_str = rel.as_str();
        if rel_str.is_empty() {
            return if escaped_base.is_empty() { "/".to_owned() } else { escaped_base };
        }
        let escaped_rel = escape_non_ts_glob_meta(rel_str);
        return if escaped_base.is_empty() {
            format!("/{escaped_rel}")
        } else {
            format!("{escaped_base}/{escaped_rel}")
        };
    }
    escape_non_ts_glob_meta(trimmed)
}

fn has_known_ts_js_extension(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    KNOWN_TS_JS_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

/// Escapes all `globset` metacharacters (`\`, `*`, `?`, `[`, `]`, `{`, `}`) so a literal path prefix matches verbatim.
fn escape_glob_literal(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '*' | '?' | '[' | ']' | '{' | '}') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

/// Escapes `globset` metacharacters that TypeScript does not treat as wildcards (`\`, `[`, `]`, `{`, `}`),
/// preserving `*` and `?` for tsconfig pattern matching.
fn escape_non_ts_glob_meta(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '[' | ']' | '{' | '}') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

fn detect_case_insensitive(tsconfig_path: &Utf8Path) -> bool {
    let Some(name) = tsconfig_path.file_name() else {
        return false;
    };
    let flipped: String = name
        .chars()
        .map(|ch| if ch.is_ascii_lowercase() { ch.to_ascii_uppercase() } else { ch.to_ascii_lowercase() })
        .collect();
    if flipped == name {
        return false;
    }
    let alt = tsconfig_path.with_file_name(&flipped);
    same_file_identity(tsconfig_path, &alt)
}

#[cfg(unix)]
fn same_file_identity(a: &Utf8Path, b: &Utf8Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) else {
        return false;
    };
    ma.dev() == mb.dev() && ma.ino() == mb.ino()
}

#[cfg(not(unix))]
fn same_file_identity(_a: &Utf8Path, b: &Utf8Path) -> bool {
    b.exists()
}

fn paths_equal(a: &Utf8Path, b: &Utf8Path, case_insensitive: bool) -> bool {
    if case_insensitive { a.as_str().eq_ignore_ascii_case(b.as_str()) } else { a == b }
}

fn path_starts_with(path: &Utf8Path, prefix: &Utf8Path, case_insensitive: bool) -> bool {
    if !case_insensitive {
        return path.starts_with(prefix);
    }
    let mut path_comps = path.components();
    for prefix_comp in prefix.components() {
        let Some(path_comp) = path_comps.next() else {
            return false;
        };
        if !path_comp.as_str().eq_ignore_ascii_case(prefix_comp.as_str()) {
            return false;
        }
    }
    true
}

fn strip_dir_prefix<'a>(path: &'a Utf8Path, prefix: &Utf8Path, case_insensitive: bool) -> &'a Utf8Path {
    if !case_insensitive {
        return path.strip_prefix(prefix).unwrap_or(path);
    }
    if path_starts_with(path, prefix, true) {
        let prefix_len = prefix.as_str().trim_end_matches('/').len();
        if let Some(rest) = path.as_str().get(prefix_len..) {
            return Utf8Path::new(rest.trim_start_matches('/'));
        }
    }
    path
}

fn absolutize_path(path: &Utf8Path) -> Result<Utf8PathBuf> {
    if path.is_absolute() {
        return Ok(normalize_lexical(path));
    }
    let cwd = std::env::current_dir()
        .map_err(|err| FirkinError::TsconfigLoad { path: path.to_owned(), reason: err.to_string() })?;
    let cwd_utf8 = into_utf8_path(cwd)?;
    Ok(normalize_lexical(&cwd_utf8.join(path)))
}

fn resolve_tsconfig_path(raw: &str, declaring_dir: &Utf8Path, root_dir: &Utf8Path) -> Utf8PathBuf {
    let resolved = if let Some(rest) = raw.strip_prefix(CONFIG_DIR_VAR) {
        let trimmed = rest.trim_start_matches(['/', '\\']);
        if trimmed.is_empty() { root_dir.to_owned() } else { root_dir.join(trimmed) }
    } else {
        declaring_dir.join(raw)
    };
    normalize_lexical(&resolved)
}

fn compute_symlink_remap(logical_dir: &Utf8Path) -> Option<SymlinkRemap> {
    let canonical = fs::canonicalize(logical_dir.as_std_path()).ok()?;
    let canonical = Utf8PathBuf::from_path_buf(canonical).ok()?;
    let logical = normalize_lexical(logical_dir);
    if canonical == logical {
        return None;
    }

    let mut canon_parts: Vec<&str> = canonical.components().map(|c| c.as_str()).collect();
    let mut logic_parts: Vec<&str> = logical.components().map(|c| c.as_str()).collect();
    while canon_parts.len() > 2 && logic_parts.len() > 2 && canon_parts.last() == logic_parts.last() {
        canon_parts.pop();
        logic_parts.pop();
    }

    let canonical_prefix: Utf8PathBuf = canon_parts.into_iter().collect();
    let logical_prefix: Utf8PathBuf = logic_parts.into_iter().collect();
    Some(SymlinkRemap { canonical_prefix, logical_prefix })
}

fn remap_canonical_to_logical(path: &Utf8Path, symlink_remap: Option<&SymlinkRemap>) -> Utf8PathBuf {
    if let Some(remap) = symlink_remap
        && let Ok(rest) = path.strip_prefix(&remap.canonical_prefix)
    {
        return normalize_lexical(&remap.logical_prefix.join(rest));
    }
    path.to_owned()
}

#[cfg(test)]
mod tests;
