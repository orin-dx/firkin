//! tsconfig `files`/`include`/`exclude` membership: glob compilation, case sensitivity and symlink remapping.

use std::fs;
use std::path::PathBuf;

use camino::{Utf8Path, Utf8PathBuf};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use oxc_resolver::TsConfig;

use super::{CONFIG_DIR_VAR, LoadedTsconfig};
use crate::error::{FirkinError, Result};
use crate::file_io::{into_utf8_path, normalize_lexical};
use crate::types::{Diagnostic, DiagnosticCode, DiagnosticLevel};

#[derive(Debug, Clone)]
pub(super) struct SymlinkRemap {
    canonical_prefix: Utf8PathBuf,
    logical_prefix: Utf8PathBuf,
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
}

pub(super) fn compile_include_globs(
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
pub(super) fn compile_exclude_matchers(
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
pub(super) enum PatternUsage {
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
                        DiagnosticCode::TsconfigDiagnostic,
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
    // matches direct children only. An exclude entry also excludes everything beneath whatever it matches, even a
    // directory named like a file (`src/foo.ts/`), covering literal directories, `packages/*` and `**/.generated`.
    let implies_directory = match usage {
        PatternUsage::Include => !last_segment.contains(['.', '*', '?']),
        PatternUsage::Exclude => last_segment != "**",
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

pub(super) fn detect_case_insensitive(tsconfig_path: &Utf8Path) -> bool {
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

pub(super) fn absolutize_path(path: &Utf8Path) -> Result<Utf8PathBuf> {
    if path.is_absolute() {
        return Ok(normalize_lexical(path));
    }
    let cwd = std::env::current_dir()
        .map_err(|err| FirkinError::TsconfigLoad { path: path.to_owned(), reason: err.to_string() })?;
    let cwd_utf8 = into_utf8_path(cwd)?;
    Ok(normalize_lexical(&cwd_utf8.join(path)))
}

pub(super) fn resolve_tsconfig_path(raw: &str, declaring_dir: &Utf8Path, root_dir: &Utf8Path) -> Utf8PathBuf {
    let resolved = if let Some(rest) = raw.strip_prefix(CONFIG_DIR_VAR) {
        let trimmed = rest.trim_start_matches(['/', '\\']);
        if trimmed.is_empty() { root_dir.to_owned() } else { root_dir.join(trimmed) }
    } else {
        declaring_dir.join(raw)
    };
    normalize_lexical(&resolved)
}

pub(super) fn compute_symlink_remap(logical_dir: &Utf8Path) -> Option<SymlinkRemap> {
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

pub(super) fn remap_canonical_to_logical(path: &Utf8Path, symlink_remap: Option<&SymlinkRemap>) -> Utf8PathBuf {
    if let Some(remap) = symlink_remap
        && let Ok(rest) = path.strip_prefix(&remap.canonical_prefix)
    {
        return normalize_lexical(&remap.logical_prefix.join(rest));
    }
    path.to_owned()
}
