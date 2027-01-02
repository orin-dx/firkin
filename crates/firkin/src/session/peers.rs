//! Peer barrels from their plans: an entry whose sources re-export a peer barrel takes the peer's exports from the
//! peer's plan in the same run, never from the file on disk, so one `generate` leaves every barrel in sync.

use camino::Utf8PathBuf;

use super::Session;
use super::entry::{PlannedEntry, ProjectScope};
use crate::error::Result;
use crate::file_io::{ContentHash, canonicalize_best_effort};
use crate::types::{Diagnostic, DiagnosticCode, DiagnosticLevel, EntryPlan, ResolvedEntry};

impl Session {
    /// Plans `entries`, then replans each entry that read a peer barrel, in dependency order, against the peers'
    /// current plans until a pass changes no plan. Returns the plans in `entries` order, each entry's inputs extended
    /// with what its peers read, and a warning when the plans do not settle: a pass brings back an earlier state, so
    /// they would cycle forever, or [`MAX_PASSES`] passes go by.
    ///
    /// The first plan of every entry reads each peer barrel as empty, so an entry learns which peers it reads even
    /// when their files do not exist yet.
    pub(super) fn plan_entries(
        &self,
        entries: &[&ResolvedEntry],
        scope: &ProjectScope<'_>,
    ) -> Result<(Vec<PlannedEntry>, Option<Diagnostic>)> {
        let outputs: Vec<Utf8PathBuf> =
            entries.iter().map(|entry| canonicalize_best_effort(&entry.output_path)).collect();
        let mut planned = Vec::with_capacity(entries.len());
        for (index, entry) in entries.iter().enumerate() {
            let mut empty_peers: Vec<(Utf8PathBuf, String)> =
                peers_of(index, &outputs).map(|peer| (peer.clone(), String::new())).collect();
            empty_peers.extend_from_slice(scope.member_plans);
            planned.push(self.plan_entry(entry, scope, &empty_peers)?);
        }

        let warning = settle(&mut planned, entries_key, |planned| self.replan_pass(entries, scope, &outputs, planned))?;
        add_peer_inputs(&mut planned.iter_mut().map(|entry| &mut entry.plan).collect::<Vec<_>>(), &outputs);
        Ok((planned, warning))
    }

    /// Replans, in dependency order, each entry that read a peer barrel, and returns the names whose plan changed.
    fn replan_pass(
        &self,
        entries: &[&ResolvedEntry],
        scope: &ProjectScope<'_>,
        outputs: &[Utf8PathBuf],
        planned: &mut [PlannedEntry],
    ) -> Result<Vec<String>> {
        let mut changed = Vec::new();
        for index in dependency_order(planned, outputs) {
            let mut peer_plans: Vec<(Utf8PathBuf, String)> = outputs
                .iter()
                .zip(planned.iter())
                .enumerate()
                .filter(|(other, _)| *other != index)
                .map(|(_, (output, peer))| (output.clone(), peer.plan.content.clone()))
                .collect();
            peer_plans.extend_from_slice(scope.member_plans);
            let next = self.plan_entry(entries[index], scope, &peer_plans)?;
            if planned[index].plan != next.plan {
                changed.push(next.plan.name.clone());
                planned[index] = next;
            }
        }
        Ok(changed)
    }
}

/// Runs `pass` until it changes no plan, and returns a warning when the plans do not settle: a pass brings back an
/// earlier state, or [`MAX_PASSES`] passes go by. `pass` replans in place and returns the entry names whose plan
/// changed; `state_key` hashes what the next pass depends on.
pub(super) fn settle<T>(
    planned: &mut [T],
    state_key: impl Fn(&[T]) -> Vec<ContentHash>,
    mut pass: impl FnMut(&mut [T]) -> Result<Vec<String>>,
) -> Result<Option<Diagnostic>> {
    // A pass depends only on each entry's content and inputs, so a state seen before means the passes cycle.
    let mut seen = vec![state_key(planned)];
    for count in 1..=MAX_PASSES {
        let changed = pass(planned)?;
        if changed.is_empty() {
            return Ok(None);
        }
        let key = state_key(planned);
        if seen.last() == Some(&key) {
            // Only diagnostics changed; the next pass starts from the same state and changes nothing.
            continue;
        }
        if seen.contains(&key) {
            return Ok(Some(unsettled_diagnostic(changed, &format!("pass {count} repeats an earlier state"))));
        }
        seen.push(key);
        if count == MAX_PASSES {
            return Ok(Some(unsettled_diagnostic(changed, &format!("they still changed after {MAX_PASSES} passes"))));
        }
    }
    Ok(None)
}

/// Replanning passes after which plans that have neither settled nor repeated a state are reported as unsettled.
const MAX_PASSES: usize = 64;

fn entries_key(planned: &[PlannedEntry]) -> Vec<ContentHash> {
    planned.iter().map(|entry| entry_key(&entry.plan)).collect()
}

/// What a replanning pass depends on in one entry: its content, which its readers see, and its inputs, which order
/// the pass.
pub(super) fn entry_key(plan: &EntryPlan) -> ContentHash {
    let mut bytes = plan.content.clone().into_bytes();
    for input in &plan.inputs {
        bytes.push(0);
        bytes.extend_from_slice(input.as_str().as_bytes());
    }
    ContentHash::of(&bytes)
}

/// The output paths of every entry other than `index`.
fn peers_of(index: usize, outputs: &[Utf8PathBuf]) -> impl Iterator<Item = &Utf8PathBuf> {
    outputs.iter().enumerate().filter(move |(other, _)| *other != index).map(|(_, output)| output)
}

/// Indices of the other entries whose barrels an entry with `inputs`, at `index`, read.
fn peer_deps(index: usize, inputs: &[Utf8PathBuf], outputs: &[Utf8PathBuf]) -> Vec<usize> {
    outputs
        .iter()
        .enumerate()
        .filter(|(other, output)| *other != index && inputs.binary_search(output).is_ok())
        .map(|(other, _)| other)
        .collect()
}

/// The entries that read a peer barrel, each after the peers it reads. A cycle is broken where the walk from the
/// lowest index re-enters it.
fn dependency_order(planned: &[PlannedEntry], outputs: &[Utf8PathBuf]) -> Vec<usize> {
    let deps: Vec<Vec<usize>> =
        planned.iter().enumerate().map(|(index, entry)| peer_deps(index, &entry.plan.inputs, outputs)).collect();
    let mut visited = vec![false; planned.len()];
    let mut order = Vec::new();
    for root in 0..planned.len() {
        if visited[root] {
            continue;
        }
        visited[root] = true;
        // Iterative post-order: each frame is an entry and the position of its next dependency.
        let mut stack: Vec<(usize, usize)> = vec![(root, 0)];
        while let Some((node, next)) = stack.pop() {
            if let Some(&dep) = deps[node].get(next) {
                stack.push((node, next + 1));
                if !visited[dep] {
                    visited[dep] = true;
                    stack.push((dep, 0));
                }
            } else if !deps[node].is_empty() {
                order.push(node);
            }
        }
    }
    order
}

/// Adds to each entry's inputs everything the entries whose barrels it reads, directly or through others, read.
/// `outputs[index]` is the canonical output path of `planned[index]`.
pub(super) fn add_peer_inputs(planned: &mut [&mut EntryPlan], outputs: &[Utf8PathBuf]) {
    let deps: Vec<Vec<usize>> =
        planned.iter().enumerate().map(|(index, plan)| peer_deps(index, &plan.inputs, outputs)).collect();
    let mut extended: Vec<Vec<Utf8PathBuf>> = Vec::with_capacity(planned.len());
    for index in 0..planned.len() {
        let mut reached = vec![false; planned.len()];
        reached[index] = true;
        let mut pending = deps[index].clone();
        let mut inputs = Vec::new();
        while let Some(peer) = pending.pop() {
            if reached[peer] {
                continue;
            }
            reached[peer] = true;
            inputs.extend(planned[peer].inputs.iter().cloned());
            pending.extend(&deps[peer]);
        }
        extended.push(inputs);
    }
    for (plan, inputs) in planned.iter_mut().zip(extended) {
        if inputs.is_empty() {
            continue;
        }
        plan.inputs.extend(inputs);
        plan.inputs.sort();
        plan.inputs.dedup();
    }
}

pub(super) fn unsettled_diagnostic(mut names: Vec<String>, why: &str) -> Diagnostic {
    names.sort();
    let list = names.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ");
    Diagnostic::new(
        DiagnosticLevel::Warn,
        DiagnosticCode::PlanPeersUnsettled,
        format!(
            "entries {list} re-export peer barrels whose plans never settle ({why}); their barrels are from the last \
             pass"
        ),
        None,
    )
    .with_field("entries", names.join(","))
}

#[cfg(test)]
mod tests;
