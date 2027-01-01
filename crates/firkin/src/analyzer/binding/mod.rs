//! One file's exports resolved to bindings the way ECMA-262 resolves them.
//!
//! A binding is the declaring file and the local name there. A file's own exports, declared or re-exported by name,
//! shadow every name its `export *` declarations bring in. A name two stars bind to different declarations is
//! ambiguous and left out of the file, and stays ambiguous in every file that reaches it through `export *`. `default`
//! never passes through `*`.

use camino::Utf8PathBuf;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::types::{ExportKind, ExportOrigin};

/// Kind and declaring binding of one export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Binding {
    pub(super) kind: ExportKind,
    pub(super) origin: Option<ExportOrigin>,
}

pub(super) type BindingMap = FxHashMap<String, Binding>;

/// One file's resolved exports: every name it exports and the names its stars leave out as ambiguous.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ResolvedExports {
    pub(super) exports: BindingMap,
    pub(super) ambiguous: FxHashSet<String>,
}

/// A name two `export *` targets of one file bind to different declarations.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct StarConflict {
    pub(super) name: String,
    pub(super) first: ExportOrigin,
    pub(super) second: ExportOrigin,
}

/// A file's exports while its re-export targets are walked.
#[derive(Debug, Default)]
pub(super) struct ExportTable {
    /// Declared here or re-exported by name; a re-export's origin is its next hop until [`Self::finish`].
    own: BindingMap,
    star: BindingMap,
    ambiguous: FxHashSet<String>,
}

impl ExportTable {
    pub(super) fn new(own: BindingMap) -> Self {
        Self { own, star: BindingMap::default(), ambiguous: FxHashSet::default() }
    }

    /// Adds the exports of one `export *` target, in declaration order, and returns the names this target makes
    /// ambiguous. A name the target itself left out as ambiguous is left out here too, without a second report.
    pub(super) fn merge_star(&mut self, target: &ResolvedExports, type_only: bool) -> Vec<StarConflict> {
        let mut conflicts = Vec::new();
        let mut names: Vec<&String> = target.exports.keys().collect();
        names.sort();
        for name in names {
            let Some(binding) = target.exports.get(name) else {
                continue;
            };
            if name == "default" || self.own.contains_key(name) || self.ambiguous.contains(name) {
                continue;
            }
            let kind = if type_only { ExportKind::Type } else { binding.kind };
            let Some(existing) = self.star.get_mut(name) else {
                self.star.insert(name.clone(), Binding { kind, origin: binding.origin.clone() });
                continue;
            };
            match (&existing.origin, &binding.origin) {
                (Some(first), Some(second)) if first != second => {
                    conflicts.push(StarConflict { name: name.clone(), first: first.clone(), second: second.clone() });
                    self.star.remove(name);
                    self.ambiguous.insert(name.clone());
                }
                // An origin that could not be resolved cannot be shown to differ, so the first star keeps the name.
                (Some(_) | None, Some(_) | None) => existing.kind = existing.kind.merge(kind),
            }
        }
        for name in &target.ambiguous {
            if !self.own.contains_key(name) && name != "default" {
                self.star.remove(name);
                self.ambiguous.insert(name.clone());
            }
        }
        conflicts
    }

    /// Resolves each named re-export through the walked file it names and returns the file's exports.
    ///
    /// A re-export whose target was not walked, or does not export the name, keeps its next hop as the origin. The
    /// kind is a type when this file or the binding it reaches says so.
    pub(super) fn finish(self, targets: &FxHashMap<Utf8PathBuf, &ResolvedExports>) -> ResolvedExports {
        let Self { own, mut star, ambiguous } = self;
        for (name, binding) in own {
            let resolved = binding
                .origin
                .as_ref()
                .filter(|origin| origin.name != "*")
                .and_then(|origin| targets.get(&origin.module)?.exports.get(&origin.name))
                .filter(|target| target.origin.is_some());
            let binding = match resolved {
                Some(target) => Binding { kind: through(binding.kind, target.kind), origin: target.origin.clone() },
                None => binding,
            };
            star.insert(name, binding);
        }
        ResolvedExports { exports: star, ambiguous }
    }
}

/// The kind of a binding reached through one hop: a type if the hop or the target is one.
const fn through(hop: ExportKind, target: ExportKind) -> ExportKind {
    match (hop, target) {
        (ExportKind::Value, ExportKind::Value) => ExportKind::Value,
        (ExportKind::Type, _) | (_, ExportKind::Type) => ExportKind::Type,
    }
}

#[cfg(test)]
mod tests;
