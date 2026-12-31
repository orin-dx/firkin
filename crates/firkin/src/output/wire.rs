//! Serializable wire shapes projected from core report types, plus pretty JSON encoding.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::error::Result;
use crate::file_io::{FileIoError, FileIoOp};
use crate::report::{
    ExplainEntry, ExplainReport, ExplainSetting, FileExplanation, GenerateEntryReport, GenerateReport,
    ReportDiagnostic, VerifyEntryReport, VerifyReport,
};
use crate::types::RunStats;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireDiagnostic {
    level: String,
    code: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    fields: BTreeMap<String, String>,
}

impl From<&ReportDiagnostic> for WireDiagnostic {
    fn from(d: &ReportDiagnostic) -> Self {
        Self {
            level: d.level.to_string(),
            code: d.code.clone(),
            message: d.message.clone(),
            file: d.file.clone(),
            fields: d.fields.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireGenerateEntry {
    name: String,
    file: String,
    changed: bool,
    export_count: usize,
    diagnostics: Vec<WireDiagnostic>,
}

impl From<&GenerateEntryReport> for WireGenerateEntry {
    fn from(e: &GenerateEntryReport) -> Self {
        Self {
            name: e.name.clone(),
            file: e.file.clone(),
            changed: e.changed,
            export_count: e.export_count,
            diagnostics: e.diagnostics.iter().map(WireDiagnostic::from).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireGenerateReport {
    entries: Vec<WireGenerateEntry>,
    written: usize,
    unchanged: usize,
    skipped_files: BTreeMap<String, usize>,
    omitted_exports: BTreeMap<String, usize>,
    diagnostics: Vec<WireDiagnostic>,
    stats: WireStats,
}

impl From<&GenerateReport> for WireGenerateReport {
    fn from(r: &GenerateReport) -> Self {
        Self {
            entries: r.entries.iter().map(WireGenerateEntry::from).collect(),
            written: r.written,
            unchanged: r.unchanged,
            skipped_files: r.skipped_files.clone(),
            omitted_exports: r.omitted_exports.clone(),
            diagnostics: r.diagnostics.iter().map(WireDiagnostic::from).collect(),
            stats: WireStats::from(&r.stats),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireVerifyEntry {
    name: String,
    file: String,
    in_sync: bool,
    diff: String,
    missing_exports: Vec<String>,
    extra_exports: Vec<String>,
    diagnostics: Vec<WireDiagnostic>,
}

impl From<&VerifyEntryReport> for WireVerifyEntry {
    fn from(e: &VerifyEntryReport) -> Self {
        Self {
            name: e.name.clone(),
            file: e.file.clone(),
            in_sync: e.in_sync,
            diff: e.diff.clone(),
            missing_exports: e.missing_exports.clone(),
            extra_exports: e.extra_exports.clone(),
            diagnostics: e.diagnostics.iter().map(WireDiagnostic::from).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireVerifyReport {
    in_sync: bool,
    entries: Vec<WireVerifyEntry>,
    stale: usize,
    diagnostics: Vec<WireDiagnostic>,
    stats: WireStats,
}

impl From<&VerifyReport> for WireVerifyReport {
    fn from(r: &VerifyReport) -> Self {
        Self {
            in_sync: r.in_sync,
            entries: r.entries.iter().map(WireVerifyEntry::from).collect(),
            stale: r.stale,
            diagnostics: r.diagnostics.iter().map(WireDiagnostic::from).collect(),
            stats: WireStats::from(&r.stats),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireStats {
    files_scanned: usize,
    files_parsed: usize,
    cache_hits: usize,
    resolvers_created: usize,
}

impl From<&RunStats> for WireStats {
    fn from(s: &RunStats) -> Self {
        Self {
            files_scanned: s.files_scanned,
            files_parsed: s.files_parsed,
            cache_hits: s.cache_hits,
            resolvers_created: s.resolvers_created,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireExplainSetting {
    setting: String,
    value: String,
    source: String,
}

impl From<&ExplainSetting> for WireExplainSetting {
    fn from(s: &ExplainSetting) -> Self {
        Self { setting: s.setting.clone(), value: s.value.clone(), source: s.source.clone() }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireExplainEntry {
    name: String,
    output: String,
    depth: String,
    skipped: bool,
}

impl From<&ExplainEntry> for WireExplainEntry {
    fn from(e: &ExplainEntry) -> Self {
        Self { name: e.name.clone(), output: e.output.clone(), depth: e.depth.to_string(), skipped: e.skipped }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireFileExplain {
    path: String,
    included: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    entry: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    barrel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    excluded_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diagnostics: Vec<WireDiagnostic>,
}

impl From<&FileExplanation> for WireFileExplain {
    fn from(fq: &FileExplanation) -> Self {
        Self {
            path: fq.path.clone(),
            included: fq.included,
            entry: fq.entry.clone(),
            barrel: fq.barrel.clone(),
            excluded_by: fq.excluded_by.clone(),
            detail: fq.detail.clone(),
            diagnostics: fq.file_diagnostics.iter().map(WireDiagnostic::from).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireExplainReport {
    project_root: String,
    tsconfig: Option<String>,
    tsconfig_extends: Vec<String>,
    settings: Vec<WireExplainSetting>,
    entries: Vec<WireExplainEntry>,
    matched_files: usize,
    excluded_files: BTreeMap<String, usize>,
    omitted_exports: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_query: Option<WireFileExplain>,
}

impl From<&ExplainReport> for WireExplainReport {
    fn from(r: &ExplainReport) -> Self {
        Self {
            project_root: r.project_root.clone(),
            tsconfig: r.tsconfig.clone(),
            tsconfig_extends: r.tsconfig_extends.clone(),
            settings: r.settings.iter().map(WireExplainSetting::from).collect(),
            entries: r.entries.iter().map(WireExplainEntry::from).collect(),
            matched_files: r.matched_files,
            excluded_files: r.excluded_files.clone(),
            omitted_exports: r.omitted_exports.clone(),
            file_query: r.file_query.as_ref().map(WireFileExplain::from),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireExplainWorkspaceReport {
    pub(super) workspace_root: String,
    pub(super) projects: Vec<WireExplainReport>,
    pub(super) diagnostics: Vec<WireDiagnostic>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireErrorEnvelope<'a> {
    pub(super) error: WireError<'a>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireError<'a> {
    pub(super) code: &'a str,
    pub(super) message: String,
    pub(super) help: &'a str,
}

pub(super) fn to_pretty_json<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string_pretty(value)
        .map_err(|err| FileIoError::new(FileIoOp::Write, "<json>", std::io::Error::other(err.to_string())).into())
}
