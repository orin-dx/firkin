//! Barrels of other workspace members from their plans: a project that follows workspace packages, or whose walk read
//! another member's barrel, is replanned against that member's plan in the same run, never its file on disk, so one
//! `--workspace` run leaves every barrel in sync.

use camino::{Utf8Path, Utf8PathBuf};

use super::Session;
use super::peers::{add_peer_inputs, entry_key, settle};
use super::threads::on_planning_threads;
use crate::config::{DefaultsToml, ProjectOverrides, ScopedOverrides, SkipScope};
use crate::error::Result;
use crate::file_io::{ContentHash, canonicalize_best_effort};
use crate::types::{Diagnostic, FollowPolicy, ProjectPlan};

impl Session {
    /// Replans, in project order, each project that follows workspace packages or read another member's barrel,
    /// against the other members' current plans, until a pass changes no plan. Then adds to each entry's inputs what
    /// the barrels it read, in any member, read. Projects that do not settle get a `plan.peers-unsettled` warning.
    pub(super) fn settle_members(
        &self,
        plans: &mut [ProjectPlan],
        workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
        overrides: &ProjectOverrides,
    ) -> Result<()> {
        let mut last_changed: Vec<usize> = Vec::new();
        let warning = on_planning_threads(|| {
            settle(plans, members_key, |plans| {
                last_changed.clear();
                let mut changed_entries = Vec::new();
                for index in 0..plans.len() {
                    let member_plans = member_plans(plans, index);
                    if !needs_member_plans(&plans[index], &member_plans) {
                        continue;
                    }
                    let next = self.plan_project_scoped(
                        &plans[index].project_root,
                        workspace_defaults,
                        None,
                        ScopedOverrides { overrides, skip_scope: SkipScope::Workspace },
                        &member_plans,
                    )?;
                    if next != plans[index] {
                        changed_entries.extend(changed_entry_names(&plans[index], &next));
                        last_changed.push(index);
                        plans[index] = next;
                    }
                }
                Ok(changed_entries)
            })
        })??;
        if let Some(warning) = warning {
            for index in last_changed {
                plans[index].diagnostics.push(warning.clone());
                Diagnostic::sort_deterministic(&mut plans[index].diagnostics);
            }
        }
        add_member_inputs(plans);
        Ok(())
    }
}

/// The planned barrels of every project other than `plans[index]`, as `(canonical output path, content)`.
fn member_plans(plans: &[ProjectPlan], index: usize) -> Vec<(Utf8PathBuf, String)> {
    plans
        .iter()
        .enumerate()
        .filter(|(other, _)| *other != index)
        .flat_map(|(_, plan)| &plan.entries)
        .map(|entry| (canonicalize_best_effort(&entry.output_path), entry.content.clone()))
        .collect()
}

/// Whether `plan` may change against `member_plans`: it follows workspace packages, so a member barrel not yet on disk
/// may resolve to its plan through a `paths` alias, or one of its entries read a member's barrel. A barrel not on disk
/// is in the inputs as the path the specifier tried, which may lack the extension or carry a `.js` one.
fn needs_member_plans(plan: &ProjectPlan, member_plans: &[(Utf8PathBuf, String)]) -> bool {
    plan.settings.follow.value == FollowPolicy::Workspace
        || plan.entries.iter().any(|entry| {
            member_plans.iter().any(|(output, _)| {
                let stem = output.with_extension("");
                entry.inputs.iter().any(|input| input == output || input.with_extension("") == stem)
            })
        })
}

/// Names of the entries whose plan differs between `before` and `after`. A change in diagnostics only changes nothing
/// another project reads, so it needs no further pass.
fn changed_entry_names(before: &ProjectPlan, after: &ProjectPlan) -> Vec<String> {
    after.entries.iter().filter(|entry| !before.entries.contains(entry)).map(|entry| entry.name.clone()).collect()
}

fn members_key(plans: &[ProjectPlan]) -> Vec<ContentHash> {
    plans.iter().flat_map(|plan| &plan.entries).map(entry_key).collect()
}

/// Adds to each entry's inputs everything the barrels it read, in its own project or another, read.
fn add_member_inputs(plans: &mut [ProjectPlan]) {
    let outputs: Vec<Utf8PathBuf> =
        plans.iter().flat_map(|plan| &plan.entries).map(|entry| canonicalize_best_effort(&entry.output_path)).collect();
    let mut entries: Vec<_> = plans.iter_mut().flat_map(|plan| plan.entries.iter_mut()).collect();
    add_peer_inputs(&mut entries, &outputs);
}

#[cfg(test)]
mod tests;
