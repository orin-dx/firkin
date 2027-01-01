//! Diagnostics the export walk reports: `export *` cycles, ambiguous star names and imports of barrels.

use camino::{Utf8Path, Utf8PathBuf};
use rustc_hash::FxHashSet;

use super::SharedEnv;
use super::binding::StarConflict;
use super::parse::RecordedImport;
use super::resolve::{format_rel_path, resolve_barrel_target};
use crate::types::{CyclePolicy, Diagnostic, DiagnosticCode, DiagnosticLevel};

/// Reports a name two `export *` targets of `file` bind to different declarations, which ECMA-262 leaves out.
pub(super) fn ambiguous_star_diagnostic(file: &Utf8Path, conflict: &StarConflict, norm_root: &Utf8Path) -> Diagnostic {
    let first = format_rel_path(&conflict.first.module, norm_root);
    let second = format_rel_path(&conflict.second.module, norm_root);
    let name = &conflict.name;
    Diagnostic::new(
        DiagnosticLevel::Warn,
        DiagnosticCode::ExportDuplicate,
        format!(
            "`export *` binds \"{name}\" to both \"{first}\" and \"{second}\", so the name is ambiguous and left out; re-export the one you mean by name"
        ),
        Some(format_rel_path(file, norm_root)),
    )
    .with_field("symbol", name.as_str())
    .with_field("first", first.as_str())
    .with_field("second", second.as_str())
}

pub(super) fn emit_star_cycle_diagnostics(
    cycles: Vec<Vec<Utf8PathBuf>>,
    policy: CyclePolicy,
    norm_root: &Utf8Path,
    seen_cycles: &mut FxHashSet<Vec<Utf8PathBuf>>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let level = match policy {
        CyclePolicy::Warn => DiagnosticLevel::Warn,
        CyclePolicy::Error => DiagnosticLevel::Error,
        CyclePolicy::Off => return,
    };

    for chain in cycles {
        let Some((_, ring)) = chain.split_last() else {
            continue;
        };
        if ring.is_empty() {
            continue;
        }

        let mut rel_ring: Vec<Utf8PathBuf> = ring.iter().map(|p| format_rel_path(p, norm_root)).collect();
        let min_idx = rel_ring.iter().enumerate().min_by(|(_, a), (_, b)| a.cmp(b)).map_or(0, |(idx, _)| idx);
        rel_ring.rotate_left(min_idx);

        let mut key = rel_ring.clone();
        key.sort();
        key.dedup();
        if !seen_cycles.insert(key) {
            continue;
        }

        let Some(first) = rel_ring.first().cloned() else {
            continue;
        };
        rel_ring.push(first.clone());
        let chain_str = rel_ring.iter().map(|p| p.as_str()).collect::<Vec<_>>().join(" -> ");
        diagnostics.push(
            Diagnostic::new(
                level,
                DiagnosticCode::CycleExportStar,
                format!("export * cycle: {chain_str}; no exports are collected beyond the cycle cut point"),
                Some(first),
            )
            .with_field("chain", chain_str),
        );
    }
}

/// Reports each of `file_path`'s imports that resolves to the entry's own barrel or a peer barrel.
pub(super) fn barrel_import_diagnostics(
    file_path: &Utf8Path,
    imports: &[RecordedImport],
    env: &SharedEnv<'_>,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let runtime_level = match env.ctx.cycle_policy {
        CyclePolicy::Warn => DiagnosticLevel::Warn,
        CyclePolicy::Error => DiagnosticLevel::Error,
        CyclePolicy::Off => return diagnostics,
    };
    if env.norm_barrels.is_empty() {
        return diagnostics;
    }

    let mut imports = imports.to_vec();
    imports.sort();
    imports.dedup();
    for import in &imports {
        let Some(barrel_path) =
            resolve_barrel_target(file_path, &import.specifier, env.ctx.resolver, &env.norm_barrels, &env.norm_files)
        else {
            continue;
        };

        let file_rel = format_rel_path(file_path, &env.norm_root);
        let barrel_rel = format_rel_path(&barrel_path, &env.norm_root);
        let is_own_barrel = env.norm_own_barrel.as_ref().is_none_or(|own| own == &barrel_path);

        // Type-only imports are erased at emit and cannot create a runtime cycle; runtime imports of any barrel,
        // own or peer, report at the configured severity.
        let level = if import.is_type_only { DiagnosticLevel::Info } else { runtime_level };
        let spec = &import.specifier;
        let (code, message) = match (is_own_barrel, import.is_type_only) {
            (true, true) => (
                DiagnosticCode::CycleBarrelSelfImport,
                format!(
                    "type-only import of barrel {barrel_rel} (specifier `{spec}`); erased at emit, prefer importing the source module directly"
                ),
            ),
            (true, false) => (
                DiagnosticCode::CycleBarrelSelfImport,
                format!(
                    "imports barrel {barrel_rel} (specifier `{spec}`); import the source module directly to avoid circular initialization"
                ),
            ),
            (false, true) => (
                DiagnosticCode::CyclePeerBarrelImport,
                format!("type-only import of peer barrel {barrel_rel} (specifier `{spec}`); erased at emit"),
            ),
            (false, false) => (
                DiagnosticCode::CyclePeerBarrelImport,
                format!(
                    "imports peer barrel {barrel_rel} (specifier `{spec}`); import the source module directly to avoid circular initialization"
                ),
            ),
        };

        let mut diag = Diagnostic::new(level, code, message, Some(file_rel.clone()))
            .with_field("file", file_rel.as_str())
            .with_field("barrel", barrel_rel.as_str())
            .with_field("specifier", import.specifier.as_str());
        if import.is_type_only {
            diag = diag.with_field("type_only", "true");
        }
        diagnostics.push(diag);
    }
    diagnostics
}
