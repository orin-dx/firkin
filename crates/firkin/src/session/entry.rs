//! Planning one entry of a project: scan, analyze and generate, and record every path the plan read.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

use camino::{Utf8Path, Utf8PathBuf};

use super::Session;
use super::tsconfig_cache::CachedTsconfig;
use crate::analyzer::{AnalyzeContext, analyze_files};
use crate::error::Result;
use crate::file_io::canonicalize_best_effort;
use crate::generator::{GenerateOptions, generate_barrel};
use crate::scanner::{ScanRequest, exclude_reason, scan_entry};
use crate::types::{
    Diagnostic, DiagnosticCode, DiagnosticLevel, EntryPlan, ExcludeReason, ExportKind, FileExports, LoadEffect,
    ProjectSettings, ResolvedEntry, TypeFormat,
};

/// What every entry of one project shares while it is planned.
pub(super) struct ProjectScope<'a> {
    pub(super) project_root: &'a Utf8Path,
    pub(super) settings: &'a ProjectSettings,
    pub(super) loaded_tsconfig: Option<&'a CachedTsconfig>,
    /// Canonical output paths of every entry in the project, skipped ones included.
    pub(super) barrel_targets: &'a [Utf8PathBuf],
    /// Config paths the project plan read or probed, which every entry's inputs include.
    pub(super) config_inputs: &'a [Utf8PathBuf],
}

/// One entry's plan with the `omit` names its barrel matched.
#[derive(Debug)]
pub(super) struct PlannedEntry {
    pub(super) plan: EntryPlan,
    pub(super) matched_omit: BTreeSet<String>,
}

/// Warns when tsconfig selection rejected every candidate file in an entry, so an empty barrel is not silent.
fn empty_tsconfig_match_diagnostic(
    tsconfig: Option<&crate::tsconfig::LoadedTsconfig>,
    files: &[(crate::types::RelativePath, Utf8PathBuf)],
    excluded_counts: &BTreeMap<ExcludeReason, usize>,
    source_dir: &Utf8Path,
) -> Option<Diagnostic> {
    let ts = tsconfig?;
    if !files.is_empty() || excluded_counts.get(&ExcludeReason::Tsconfig).copied().unwrap_or(0) == 0 {
        return None;
    }
    Some(Diagnostic::new(
        DiagnosticLevel::Warn,
        DiagnosticCode::ScanEmptyTsconfigMatch,
        format!("tsconfig.json excluded all candidate files in `{source_dir}`; check {}", ts.selection_fields()),
        Some(source_dir.to_owned()),
    ))
}

/// Drops the member files the barrel never loads at run time: those it re-exports nothing from, and, with separate
/// `export type` lines, those it re-exports only types from. Every other module read stays, since an export edge
/// reached it.
fn loaded_side_effect_modules(
    mut modules: BTreeMap<Utf8PathBuf, LoadEffect>,
    files: &[FileExports],
    settings: &ProjectSettings,
) -> BTreeMap<Utf8PathBuf, LoadEffect> {
    let erased_types = match settings.type_format.value {
        TypeFormat::Declaration => true,
        // `export { type A } from "./a"` still loads `./a` under `verbatimModuleSyntax`.
        TypeFormat::Modifier => false,
    };
    for file in files {
        let loaded = file.exports.iter().any(|item| item.kind == ExportKind::Value || !erased_types);
        if !loaded {
            modules.remove(&file.module);
        }
    }
    modules
}

impl Session {
    /// Scans, analyzes and generates one entry of a project. `peer_plans` holds the planned contents of the peer
    /// barrels this run has so far, which the analysis reads in place of the files on disk.
    pub(super) fn plan_entry(
        &self,
        entry: &ResolvedEntry,
        scope: &ProjectScope<'_>,
        peer_plans: &[(Utf8PathBuf, String)],
    ) -> Result<PlannedEntry> {
        let project_root = scope.project_root;
        let settings = scope.settings;
        let resolver_ref = scope.loaded_tsconfig.map(|t| t.1.as_ref());
        let tsconfig_ref = scope.loaded_tsconfig.map(|t| &t.0);
        let tsconfig_filter = tsconfig_ref.map(|ts| move |p: &Utf8Path| ts.includes_file(p));
        let scan_req = ScanRequest {
            project_root,
            entry,
            user_exclude_globs: &settings.exclude.value,
            exclude_reason: exclude_reason(&settings.exclude.source),
            tsconfig_filter: tsconfig_filter.as_ref().map(|f| f as &(dyn Fn(&Utf8Path) -> bool + Sync)),
        };
        let scan = scan_entry(&scan_req)?;
        self.files_scanned.fetch_add(scan.files.len(), Ordering::Relaxed);

        let own_barrel = canonicalize_best_effort(&entry.output_path);
        let analyze_ctx = AnalyzeContext {
            cache: &self.cache,
            resolver: resolver_ref,
            tsconfig_key: tsconfig_ref.map(|t| t.path.as_path()),
            strip_internal: settings.strip_internal.value,
            cycle_policy: settings.cycles.value,
            own_barrel: Some(own_barrel.as_path()),
            barrel_targets: scope.barrel_targets,
            peer_plans,
            project_root,
        };
        let analyzed = analyze_files(&scan.files, &analyze_ctx);

        let gen_opts = GenerateOptions {
            type_format: settings.type_format.value,
            extension: settings.specifier_extension.value,
            header: settings.header.value,
            omit: &settings.omit.value,
        };
        let generated = generate_barrel(&analyzed.files, &gen_opts);

        let mut diagnostics = scan.diagnostics;
        diagnostics.extend(empty_tsconfig_match_diagnostic(
            tsconfig_ref,
            &scan.files,
            &scan.excluded_counts,
            &entry.source_dir,
        ));
        diagnostics.extend(analyzed.diagnostics);
        diagnostics.extend(generated.diagnostics);
        for diag in &mut diagnostics {
            if let Some(file) = &mut diag.file
                && file.is_relative()
            {
                *file = project_root.join(file.as_path());
            }
        }
        Diagnostic::sort_deterministic(&mut diagnostics);
        diagnostics.dedup();

        let matched_files = scan
            .files
            .iter()
            .map(|(_, abs)| abs.strip_prefix(project_root).map_or_else(|_| abs.clone(), Utf8Path::to_path_buf))
            .collect();

        let side_effect_modules = loaded_side_effect_modules(analyzed.side_effect_modules, &analyzed.files, settings);
        let mut inputs = analyzed.inputs;
        inputs.extend(scan.directories);
        inputs.extend(scope.config_inputs.iter().cloned());
        inputs.sort();
        inputs.dedup();

        let plan = EntryPlan {
            name: entry.name.clone(),
            output_path: entry.output_path.clone(),
            content: generated.content,
            export_count: generated.export_count,
            export_names: generated.expected_exports,
            omitted_exports: generated.omitted,
            inputs,
            side_effect_modules,
            matched_files,
            excluded_counts: scan.excluded_counts,
            file_decisions: scan.file_decisions,
            diagnostics,
        };
        Ok(PlannedEntry { plan, matched_omit: generated.matched_omit })
    }
}
