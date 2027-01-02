//! Panic-contained NAPI-RS v3 bindings for `firkin`.
//!
//! All JavaScript entry points convert [`NapiOptions`] directly into in-memory [`ProjectOverrides`], resolve the
//! target (one project or a workspace) through the CLI's resolution function, execute against a shared
//! process-lifetime [`Session`] with per-run telemetry deltas, and project results through [`firkin::report`] onto
//! explicit camelCase wire types.

use std::collections::{BTreeMap, HashMap};
use std::panic::AssertUnwindSafe;
use std::sync::LazyLock;

use camino::{Utf8Path, Utf8PathBuf};
use firkin::error::FirkinError;
use firkin::report::{ExplainReport, GenerateReport, ReportDiagnostic, VerifyReport};
use firkin::types::{
    BarrelExport, CyclePolicy, DepthMode, EntriesMode, ExportKind, OverrideSource, RunStats, SpecifierExtension,
    TypeFormat,
};
use firkin::{
    EntryOverride, ExecutionTarget, FileIoError, FileIoOp, ProjectOverrides, Session, into_utf8_path, resolve_path,
};
use napi::{Error as NapiError, Result as NapiResult, Status};

use crate::target::{PlannedTarget, plan_target, resolve_target};

static SESSION: LazyLock<Session> = LazyLock::new(Session::new);

// `napi-derive` expands `#[napi(object)]` and `#[napi(catch_unwind)]` into `unsafe` FFI glue.
// Keep that macro-generated glue isolated to this module so the rest of the crate enforces
// `unsafe_code = "deny"` without any manual `unsafe` blocks anywhere.
#[allow(unsafe_code)]
mod ffi;
mod target;

#[cfg(feature = "panic-trigger")]
pub use ffi::panic_trigger::{panic_for_test, panic_for_test_async};
pub use ffi::{
    GenerateTask, NapiBarrelExport, NapiDiagnostic, NapiEntryOverride, NapiExplainEntry, NapiExplainResult,
    NapiExplainSetting, NapiFileExplain, NapiGenerateEntryResult, NapiGenerateResult, NapiOptions, NapiRunStats,
    NapiVerifyEntryResult, NapiVerifyResult, NapiWorkspaceOptions, clear_cache, explain, generate, generate_async,
    verify,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedOptions {
    pub(crate) cwd: Utf8PathBuf,
    pub(crate) explicit_config: Option<Utf8PathBuf>,
    pub(crate) overrides: ProjectOverrides,
    pub(crate) force: bool,
    pub(crate) verbose: bool,
}

impl TryFrom<&NapiOptions> for ParsedOptions {
    type Error = NapiError;

    fn try_from(options: &NapiOptions) -> NapiResult<Self> {
        parse_napi_options(options).map_err(|err| firkin_err_to_napi(&err))
    }
}

fn parse_napi_options(options: &NapiOptions) -> Result<ParsedOptions, FirkinError> {
    let cwd = if let Some(raw) = options.cwd.as_deref() {
        if raw.trim().is_empty() {
            return Err(FirkinError::InvalidConfigValue {
                key: "cwd".to_owned(),
                value: raw.to_owned(),
                expected: "non-empty directory path",
            });
        }
        let path = Utf8Path::new(raw);
        if path.is_absolute() { path.to_path_buf() } else { resolve_path(path)? }
    } else {
        let current = std::env::current_dir().map_err(|err| FileIoError::new(FileIoOp::Read, ".", err))?;
        into_utf8_path(current)?
    };

    let explicit_config = match options.config.as_deref() {
        Some(raw) => {
            if raw.trim().is_empty() {
                return Err(FirkinError::InvalidConfigValue {
                    key: "config".to_owned(),
                    value: raw.to_owned(),
                    expected: "non-empty config file path",
                });
            }
            let path = Utf8Path::new(raw);
            Some(if path.is_absolute() { path.to_path_buf() } else { cwd.join(path) })
        }
        None => None,
    };

    let type_format = options.type_format.as_deref().map(TypeFormat::parse).transpose()?;
    let specifier_extension = options.specifier_extension.as_deref().map(SpecifierExtension::parse).transpose()?;
    let cycles = options.cycles.as_deref().map(CyclePolicy::parse).transpose()?;

    let entries = parse_entries_map("entries", options.entries.as_ref())?;
    let fallback_entries = parse_entries_map("defaultEntries", options.default_entries.as_ref())?;
    let entry = parse_entry_overrides(options.entry.as_ref())?;

    let entries_mode = match options.workspace.as_ref().and_then(|ws| ws.entries.as_deref()) {
        Some(raw) => Some(EntriesMode::parse_for_key("workspace.entries", raw)?),
        None => None,
    };

    let overrides = ProjectOverrides {
        source: OverrideSource::Programmatic,
        tsconfig: options.tsconfig.clone(),
        type_format,
        strip_internal: options.strip_internal,
        specifier_extension,
        cycles,
        header: options.header,
        exclude: options.exclude.clone(),
        omit: options.omit.clone(),
        entries_mode,
        enabled: options.enabled,
        entries,
        fallback_entries,
        entry,
        skip: options.skip.clone(),
    };

    Ok(ParsedOptions {
        cwd,
        explicit_config,
        overrides,
        force: options.force.unwrap_or(false),
        verbose: options.verbose.unwrap_or(false),
    })
}

fn parse_entries_map(
    key_prefix: &str,
    raw: Option<&HashMap<String, String>>,
) -> Result<BTreeMap<String, String>, FirkinError> {
    let Some(map) = raw else {
        return Ok(BTreeMap::new());
    };
    let sorted: BTreeMap<&String, &String> = map.iter().collect();
    let mut entries = BTreeMap::new();
    for (name, path) in sorted {
        if name.trim().is_empty() {
            return Err(FirkinError::InvalidConfigValue {
                key: key_prefix.to_owned(),
                value: name.clone(),
                expected: "non-empty entry name",
            });
        }
        if path.trim().is_empty() {
            return Err(FirkinError::InvalidConfigValue {
                key: format!("{key_prefix}.{name}"),
                value: path.clone(),
                expected: "non-empty barrel output path",
            });
        }
        entries.insert(name.clone(), path.clone());
    }
    Ok(entries)
}

fn parse_entry_overrides(
    raw: Option<&HashMap<String, NapiEntryOverride>>,
) -> Result<BTreeMap<String, EntryOverride>, FirkinError> {
    let Some(map) = raw else {
        return Ok(BTreeMap::new());
    };
    // Sort keys first so validation errors are deterministic across runs.
    let sorted: BTreeMap<&String, &NapiEntryOverride> = map.iter().collect();
    let mut parsed = BTreeMap::new();
    for (name, override_cfg) in sorted {
        if name.trim().is_empty() {
            return Err(FirkinError::InvalidConfigValue {
                key: "entry".to_owned(),
                value: name.clone(),
                expected: "non-empty entry name",
            });
        }
        let depth = override_cfg.depth.as_deref().map(DepthMode::parse).transpose()?;
        parsed.insert(name.clone(), EntryOverride { depth, exclude_dirs: override_cfg.exclude_dirs.clone() });
    }
    Ok(parsed)
}

pub(crate) fn generate_with_session(
    session: &Session,
    options: Option<&NapiOptions>,
) -> NapiResult<NapiGenerateResult> {
    let default_options = NapiOptions::default();
    let parsed = ParsedOptions::try_from(options.unwrap_or(&default_options))?;
    let baseline = session.stats();

    let target = resolve_target(&parsed).map_err(|err| firkin_err_to_napi(&err))?;
    let planned = plan_target(session, &target, &parsed).map_err(|err| firkin_err_to_napi(&err))?;
    let mut entries = Vec::new();
    for plan in &planned.plans {
        entries.extend(session.generate_project(plan, parsed.force).map_err(|err| firkin_err_to_napi(&err))?);
    }
    let stats = session.stats_since(&baseline);

    let report =
        GenerateReport::from_results(&planned.base_dir, &entries, &planned.diagnostics, &stats, parsed.verbose);
    Ok(convert_generate_report(&report, &planned))
}

pub(crate) fn verify_with_session(session: &Session, options: Option<&NapiOptions>) -> NapiResult<NapiVerifyResult> {
    let default_options = NapiOptions::default();
    let parsed = ParsedOptions::try_from(options.unwrap_or(&default_options))?;
    let baseline = session.stats();

    let target = resolve_target(&parsed).map_err(|err| firkin_err_to_napi(&err))?;
    let planned = plan_target(session, &target, &parsed).map_err(|err| firkin_err_to_napi(&err))?;
    let mut entries = Vec::new();
    for plan in &planned.plans {
        entries.extend(session.verify_project(plan).map_err(|err| firkin_err_to_napi(&err))?);
    }
    let stats = session.stats_since(&baseline);

    let report = VerifyReport::from_results(&planned.base_dir, &entries, &planned.diagnostics, &stats, parsed.verbose);
    Ok(convert_verify_report(&report))
}

pub(crate) fn explain_with_session(
    session: &Session,
    options: Option<&NapiOptions>,
    file_path: Option<&str>,
) -> NapiResult<NapiExplainResult> {
    let default_options = NapiOptions::default();
    let parsed = ParsedOptions::try_from(options.unwrap_or(&default_options))?;
    let target = resolve_target(&parsed).map_err(|err| firkin_err_to_napi(&err))?;
    if let ExecutionTarget::Workspace { workspace_root, .. } = &target {
        return Err(firkin_err_to_napi(&FirkinError::Usage {
            message: format!(
                "`{workspace_root}` is a workspace root; explain covers one project, so pass the `cwd` of a member project"
            ),
        }));
    }
    let planned = plan_target(session, &target, &parsed).map_err(|err| firkin_err_to_napi(&err))?;
    let Some(plan) = planned.plans.first() else {
        return Err(firkin_err_to_napi(&FirkinError::Usage {
            message: format!("no project planned at `{}`", planned.base_dir),
        }));
    };
    let report = ExplainReport::from_plan(plan, file_path.map(Utf8Path::new), parsed.verbose);
    Ok(convert_explain_report(&report))
}

fn convert_barrel_export(export: &BarrelExport) -> NapiBarrelExport {
    let kind = match export.kind {
        ExportKind::Value => "value",
        ExportKind::Type => "type",
    };
    NapiBarrelExport { name: export.name.clone(), kind: kind.to_owned(), file: export.file.as_str().to_owned() }
}

/// Runs `call`, turning a panic into a JavaScript `Error` so it never unwinds across the FFI edge.
///
/// `#[napi(catch_unwind)]` covers work on the JavaScript thread only; an async task's `compute` runs on a libuv
/// pool thread, where an unwinding panic would abort the host process.
pub(crate) fn contain_panic<T>(call: impl FnOnce() -> NapiResult<T>) -> NapiResult<T> {
    std::panic::catch_unwind(AssertUnwindSafe(call)).unwrap_or_else(|payload| {
        let detail = payload
            .downcast_ref::<&str>()
            .map(|msg| (*msg).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic payload".to_owned());
        Err(NapiError::new(Status::GenericFailure, format!("firkin panicked: {detail}")))
    })
}

fn convert_generate_report(report: &GenerateReport, planned: &PlannedTarget) -> NapiGenerateResult {
    NapiGenerateResult {
        root: planned.base_dir.as_str().to_owned(),
        inputs: planned.inputs(),
        unplanned_roots: planned.unplanned_roots(),
        member_parent_dirs: planned.member_parent_dirs(),
        workspace_markers: planned.workspace_markers(),
        // The report holds one entry per planned entry, in plan order.
        entries: report
            .entries
            .iter()
            .zip(planned.plans.iter().flat_map(|plan| &plan.entries))
            .map(|(entry, plan)| NapiGenerateEntryResult {
                name: entry.name.clone(),
                file: entry.file.clone(),
                changed: entry.changed,
                export_count: to_u32(entry.export_count),
                exports: plan.exports.iter().map(convert_barrel_export).collect(),
                diagnostics: entry.diagnostics.iter().map(convert_diagnostic).collect(),
            })
            .collect(),
        written: to_u32(report.written),
        unchanged: to_u32(report.unchanged),
        skipped_files: report.skipped_files.iter().map(|(k, v)| (k.clone(), to_u32(*v))).collect(),
        omitted_exports: report.omitted_exports.iter().map(|(k, v)| (k.clone(), to_u32(*v))).collect(),
        diagnostics: report.diagnostics.iter().map(convert_diagnostic).collect(),
        stats: convert_stats(&report.stats),
    }
}

fn convert_verify_report(report: &VerifyReport) -> NapiVerifyResult {
    NapiVerifyResult {
        in_sync: report.in_sync,
        entries: report
            .entries
            .iter()
            .map(|entry| NapiVerifyEntryResult {
                name: entry.name.clone(),
                file: entry.file.clone(),
                in_sync: entry.in_sync,
                diff: entry.diff.clone(),
                missing_exports: entry.missing_exports.clone(),
                extra_exports: entry.extra_exports.clone(),
                diagnostics: entry.diagnostics.iter().map(convert_diagnostic).collect(),
            })
            .collect(),
        stale: to_u32(report.stale),
        diagnostics: report.diagnostics.iter().map(convert_diagnostic).collect(),
        stats: convert_stats(&report.stats),
    }
}

fn convert_explain_report(report: &ExplainReport) -> NapiExplainResult {
    NapiExplainResult {
        project_root: report.project_root.clone(),
        tsconfig: report.tsconfig.clone(),
        tsconfig_extends: report.tsconfig_extends.clone(),
        settings: report
            .settings
            .iter()
            .map(|s| NapiExplainSetting {
                setting: s.setting.clone(),
                value: s.value.clone(),
                source: s.source.clone(),
            })
            .collect(),
        entries: report
            .entries
            .iter()
            .map(|entry| NapiExplainEntry {
                name: entry.name.clone(),
                output: entry.output.clone(),
                depth: entry.depth.to_string(),
                skipped: entry.skipped,
            })
            .collect(),
        matched_files: to_u32(report.matched_files),
        excluded_files: report.excluded_files.iter().map(|(k, v)| (k.clone(), to_u32(*v))).collect(),
        omitted_exports: report.omitted_exports.iter().map(|(k, v)| (k.clone(), to_u32(*v))).collect(),
        file_query: report.file_query.as_ref().map(|fq| {
            let diagnostics: Vec<NapiDiagnostic> = fq.file_diagnostics.iter().map(convert_diagnostic).collect();
            NapiFileExplain {
                path: fq.path.clone(),
                included: fq.included,
                entry: fq.entry.clone(),
                barrel: fq.barrel.clone(),
                excluded_by: fq.excluded_by.clone(),
                detail: fq.detail.clone(),
                diagnostics: (!diagnostics.is_empty()).then_some(diagnostics),
            }
        }),
    }
}

fn convert_diagnostic(diag: &ReportDiagnostic) -> NapiDiagnostic {
    NapiDiagnostic {
        level: diag.level.to_string(),
        code: diag.code.clone(),
        message: diag.message.clone(),
        file: diag.file.clone(),
        fields: (!diag.fields.is_empty()).then(|| diag.fields.clone()),
    }
}

fn convert_stats(stats: &RunStats) -> NapiRunStats {
    NapiRunStats {
        files_scanned: to_u32(stats.files_scanned),
        files_parsed: to_u32(stats.files_parsed),
        cache_hits: to_u32(stats.cache_hits),
        resolvers_created: to_u32(stats.resolvers_created),
    }
}

fn to_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn firkin_err_to_napi(err: &FirkinError) -> NapiError {
    let status = if err.is_config_or_usage_error() { Status::InvalidArg } else { Status::GenericFailure };
    NapiError::new(status, format!("[{}] {err}", err.code()))
}

#[cfg(test)]
mod tests;
