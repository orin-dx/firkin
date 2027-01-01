//! Barrel generation and verification for a planned project.

use std::collections::BTreeMap;

use camino::Utf8Path;

use super::Session;
use super::threads::on_planning_threads;
use crate::analyzer::inspect_barrel_source;
use crate::error::{FirkinError, Result};
use crate::file_io;
use crate::types::{
    Diagnostic, EntryGenerateResult, EntryPlan, EntryVerifyResult, ExcludeReason, OmitReason, ProjectPlan,
};
use crate::verify::verify_entry;

/// Aggregates excluded file counts across all entries in a [`ProjectPlan`].
pub fn aggregate_excluded_counts(plan: &ProjectPlan) -> BTreeMap<ExcludeReason, usize> {
    let mut totals = BTreeMap::new();
    for entry in &plan.entries {
        for (reason, count) in &entry.excluded_counts {
            *totals.entry(reason.clone()).or_insert(0) += *count;
        }
    }
    totals
}

/// Returns whether `entry` needs a write, after the containment check and, unless `force`, the overwrite guards.
fn precheck_write(project_root: &Utf8Path, entry: &EntryPlan, force: bool) -> Result<bool> {
    file_io::ensure_output_contained(project_root, &entry.name, &entry.output_path)?;

    let existing_text = match std::fs::read_to_string(&entry.output_path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(err) => {
            return Err(file_io::FileIoError::new(file_io::FileIoOp::Read, &entry.output_path, err).into());
        }
    };
    if file_io::normalize_lf(&existing_text) == file_io::normalize_lf(&entry.content) {
        return Ok(false);
    }
    if force {
        return Ok(true);
    }

    let existing = inspect_barrel_source(&existing_text, &entry.output_path);
    if !existing.is_pure_barrel {
        return Err(FirkinError::NonBarrelTarget { path: entry.output_path.clone() });
    }
    let existing_exports = existing.export_statement_count();
    if entry.export_count == 0 && existing_exports > 0 {
        return Err(FirkinError::EmptyBarrel {
            entry: entry.name.clone(),
            path: entry.output_path.clone(),
            existing_exports,
        });
    }
    Ok(true)
}

/// Aggregates counts of exports left out of barrels across all entries in a [`ProjectPlan`].
pub fn aggregate_omitted_exports(plan: &ProjectPlan) -> BTreeMap<OmitReason, usize> {
    let mut totals = BTreeMap::new();
    for entry in &plan.entries {
        for (reason, count) in &entry.omitted_exports {
            *totals.entry(*reason).or_insert(0) += *count;
        }
    }
    totals
}

impl Session {
    /// Applies a [`ProjectPlan`] to disk using atomic write-on-change and the overwrite guards.
    ///
    /// Pre-checks every entry before writing any file, so a refusal never leaves earlier entries partially
    /// written. Each output's canonical parent must be inside the project root (a symlinked `src` that points
    /// elsewhere is `EntryPathEscapesRoot`). Unless `force` is set, a changing entry may not overwrite a file
    /// with hand-written statements (`NonBarrelTarget`) or replace a barrel that has exports with an empty one
    /// (`EmptyBarrel`). Existing barrels are parsed on the planning thread pool.
    pub fn generate_project(&self, plan: &ProjectPlan, force: bool) -> Result<Vec<EntryGenerateResult>> {
        on_planning_threads(|| Self::generate_project_here(plan, force))?
    }

    fn generate_project_here(plan: &ProjectPlan, force: bool) -> Result<Vec<EntryGenerateResult>> {
        let mut pending: Vec<(&EntryPlan, bool)> = Vec::with_capacity(plan.entries.len());
        for entry in &plan.entries {
            pending.push((entry, precheck_write(&plan.project_root, entry, force)?));
        }

        let mut out = Vec::with_capacity(pending.len());
        for (entry, needs_write) in pending {
            if needs_write {
                file_io::atomic_write(&entry.output_path, entry.content.as_bytes())?;
            }
            out.push(EntryGenerateResult {
                name: entry.name.clone(),
                file: entry.output_path.clone(),
                content: entry.content.clone(),
                changed: needs_write,
                export_count: entry.export_count,
                omitted_exports: entry.omitted_exports.clone(),
                excluded_counts: entry.excluded_counts.clone(),
                diagnostics: entry.diagnostics.clone(),
            });
        }
        Ok(out)
    }

    /// Verifies every entry in a [`ProjectPlan`] against the current file on disk using OXC, on the planning thread
    /// pool.
    pub fn verify_project(&self, plan: &ProjectPlan) -> Result<Vec<EntryVerifyResult>> {
        on_planning_threads(|| Self::verify_project_here(plan))?
    }

    fn verify_project_here(plan: &ProjectPlan) -> Result<Vec<EntryVerifyResult>> {
        let mut out = Vec::with_capacity(plan.entries.len());
        for entry in &plan.entries {
            let existing_text = match std::fs::read_to_string(&entry.output_path) {
                Ok(text) => Some(text),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => {
                    return Err(file_io::FileIoError::new(file_io::FileIoOp::Read, &entry.output_path, err).into());
                }
            };

            // Fast path: when LF-normalized bytes match, skip parsing both barrels with OXC.
            if let Some(ref text) = existing_text
                && file_io::normalize_lf(text) == file_io::normalize_lf(&entry.content)
            {
                let mut diagnostics = entry.diagnostics.clone();
                Diagnostic::sort_deterministic(&mut diagnostics);
                diagnostics.dedup();
                out.push(EntryVerifyResult {
                    name: entry.name.clone(),
                    file: entry.output_path.clone(),
                    in_sync: true,
                    diff: String::new(),
                    missing_exports: Vec::new(),
                    extra_exports: Vec::new(),
                    diagnostics,
                });
                continue;
            }

            let expected_barrel = inspect_barrel_source(&entry.content, &entry.output_path);
            let expected_names: Vec<String> = expected_barrel.exports.iter().map(|e| e.name.clone()).collect();
            let existing_exports =
                existing_text.as_deref().map(|text| inspect_barrel_source(text, &entry.output_path).exports);

            let result = verify_entry(
                &entry.name,
                &entry.output_path,
                &entry.content,
                &expected_names,
                existing_text.as_deref(),
                existing_exports.as_deref(),
                entry.diagnostics.clone(),
            );
            out.push(result);
        }
        Ok(out)
    }
}
