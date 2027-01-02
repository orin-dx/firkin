//! Locating and loading `tsconfig.json` through `oxc_resolver`, and building the project's module resolver.

use std::path::PathBuf;
use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use oxc_resolver::{ResolveOptions, Resolver, TsConfig, TsconfigDiscovery, TsconfigOptions, TsconfigReferences};
use rustc_hash::FxHashSet;

use super::LoadedTsconfig;
use super::extends_depth::{check_extends_depth, unloaded_extends};
use super::file_set::{
    SymlinkRemap, absolutize_path, compile_exclude_matchers, compile_include_globs, compute_symlink_remap,
    detect_case_insensitive, remap_canonical_to_logical, resolve_tsconfig_path,
};
use super::inherit::load_extra_fields;
use crate::error::{FirkinError, Result};
use crate::file_io::{into_utf8_path, normalize_lexical};
use crate::types::{Diagnostic, DiagnosticCode, DiagnosticLevel};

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
/// # Errors
///
/// [`FirkinError::TsconfigExtendsDepth`] when an `extends` chain holds more than 64 configs, checked before the chain
/// is loaded; [`FirkinError::TsconfigLoad`] when the config cannot be read or resolved.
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
    check_extends_depth(&abs_path)?;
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
    let unloaded_extends =
        if tsconfig.diagnostics().is_empty() { Vec::new() } else { unloaded_extends(&abs_path, &extended_paths) };

    let mut diagnostics = Vec::new();
    for diag in tsconfig.diagnostics() {
        let diag_path = into_utf8_path(diag.path.clone())?;
        diagnostics.push(Diagnostic::new(
            DiagnosticLevel::Warn,
            DiagnosticCode::TsconfigDiagnostic,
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

    let out_dir =
        tsconfig.compiler_options.out_dir.as_ref().map(|p| logical_path(p, symlink_remap.as_ref())).transpose()?;
    let declaration_dir = tsconfig
        .compiler_options
        .declaration_dir
        .as_ref()
        .map(|p| logical_path(p, symlink_remap.as_ref()))
        .transpose()?;

    let allow_js = tsconfig.compiler_options.allow_js;
    let content_mappers = extra.content_mappers.into_option().unwrap_or_default();
    push_unscanned_source_diagnostics(allow_js, &content_mappers, &resolved_path, &mut diagnostics);

    let has_files_or_include = tsconfig.files.is_some() || tsconfig.include.is_some();

    let files = tsconfig
        .files
        .as_ref()
        .map(|entries| entries.iter().map(|p| logical_path(p, symlink_remap.as_ref())).collect::<Result<Vec<_>>>())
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
        unloaded_extends,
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

/// Converts a resolver path to UTF-8 and maps it back from its canonical form to the path the user wrote.
fn logical_path(path: &std::path::Path, symlink_remap: Option<&SymlinkRemap>) -> Result<Utf8PathBuf> {
    let utf8 = normalize_lexical(&into_utf8_path(path.to_path_buf())?);
    Ok(remap_canonical_to_logical(&utf8, symlink_remap))
}

/// Reports tsconfig settings that select sources firkin does not scan (`allowJs`, `contentMappers`).
fn push_unscanned_source_diagnostics(
    allow_js: Option<bool>,
    content_mappers: &[String],
    tsconfig_path: &Utf8Path,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if allow_js == Some(true) {
        diagnostics.push(Diagnostic::new(
            DiagnosticLevel::Info,
            DiagnosticCode::TsconfigAllowJs,
            "tsconfig enables allowJs, but .js and .jsx files are not currently scanned.",
            Some(tsconfig_path.to_owned()),
        ));
    }
    if !content_mappers.is_empty() {
        diagnostics.push(Diagnostic::new(
            DiagnosticLevel::Info,
            DiagnosticCode::TsconfigContentMappers,
            "tsconfig defines contentMappers, but non-TypeScript mapped extensions are not currently scanned.",
            Some(tsconfig_path.to_owned()),
        ));
    }
}
