//! One file's exports resolved to bindings the way ECMA-262 resolves them.
//!
//! A binding is the declaring file and the local name there. A file's own exports, declared or re-exported by name,
//! shadow every name its `export *` declarations bring in. A name two stars bind to different declarations is
//! ambiguous and left out of the file, and stays ambiguous in every file that reaches it through `export *`. `default`
//! never passes through `*`.
//!
//! The entry's own barrel is never walked, and an `export *` of a file already on the walk's path is cut. A name found
//! only by going through either has no binding of its own: it is whatever the entry ends up binding the name to. Its
//! origin is the own barrel, it agrees with any other binding of the name, and the analyzer drops it afterwards. When
//! only a cycle cut hid the name, with no `export *` of the own barrel on the way, the drop is counted as a cycle.

use camino::{Utf8Path, Utf8PathBuf};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::types::{ExportKind, ExportOrigin};

/// Kind and declaring binding of one export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Binding {
    pub(super) kind: ExportKind,
    pub(super) origin: Option<ExportOrigin>,
    /// The origin is the own barrel only because an `export *` cycle was cut on the way, not the own barrel itself.
    pub(super) through_cycle: bool,
}

impl Binding {
    pub(super) const fn new(kind: ExportKind, origin: Option<ExportOrigin>) -> Self {
        Self { kind, origin, through_cycle: false }
    }
}

pub(super) type BindingMap = FxHashMap<String, Binding>;

/// One file's resolved exports: every name it exports and the names its stars leave out as ambiguous.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ResolvedExports {
    pub(super) exports: BindingMap,
    pub(super) ambiguous: FxHashSet<String>,
    /// Whether an `export *` of this file, directly or through other files, was not followed because it names the
    /// entry's own barrel or a file on the walk's path.
    pub(super) reaches_cut: bool,
    /// Whether one of those cuts was an `export *` of the entry's own barrel.
    pub(super) reaches_own_barrel: bool,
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
    own_barrel: Option<Utf8PathBuf>,
    reaches_cut: bool,
    reaches_own_barrel: bool,
}

/// Whether `origin` says `name` is whatever the entry's own barrel exports as `name`, which binds nothing by itself.
pub(super) fn is_self_reference(origin: &ExportOrigin, name: &str, own_barrel: Option<&Utf8Path>) -> bool {
    origin.name == name && own_barrel.is_some_and(|own| origin.module == own)
}

impl ExportTable {
    pub(super) fn new(own: BindingMap, own_barrel: Option<Utf8PathBuf>) -> Self {
        Self {
            own,
            star: BindingMap::default(),
            ambiguous: FxHashSet::default(),
            own_barrel,
            reaches_cut: false,
            reaches_own_barrel: false,
        }
    }

    /// Records an `export *` the walk does not follow: the entry's own barrel, or a file on the walk's path.
    pub(super) fn note_cut_star(&mut self, at_own_barrel: bool) {
        self.reaches_cut = true;
        self.reaches_own_barrel |= at_own_barrel;
    }

    /// Adds the exports of one `export *` target, in declaration order, and returns the names this target makes
    /// ambiguous. A name the target itself left out as ambiguous is left out here too, without a second report.
    pub(super) fn merge_star(&mut self, target: &ResolvedExports, type_only: bool) -> Vec<StarConflict> {
        let mut conflicts = Vec::new();
        self.reaches_cut |= target.reaches_cut;
        self.reaches_own_barrel |= target.reaches_own_barrel;
        let own_barrel = self.own_barrel.as_deref();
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
                self.star.insert(
                    name.clone(),
                    Binding { kind, origin: binding.origin.clone(), through_cycle: binding.through_cycle },
                );
                continue;
            };
            match (&existing.origin, &binding.origin) {
                // The own barrel's binding of a name is whichever one the barrel settles on, so it agrees with both.
                (Some(first), Some(second)) if is_self_reference(first, name, own_barrel) && first != second => {
                    existing.origin = Some(second.clone());
                    existing.through_cycle = binding.through_cycle;
                    existing.kind = existing.kind.merge(kind);
                }
                (Some(first), Some(second)) if first != second && !is_self_reference(second, name, own_barrel) => {
                    conflicts.push(StarConflict { name: name.clone(), first: first.clone(), second: second.clone() });
                    self.star.remove(name);
                    self.ambiguous.insert(name.clone());
                }
                // An origin that could not be resolved cannot be shown to differ, so the first star keeps the name.
                (Some(_) | None, Some(_) | None) => {
                    existing.kind = existing.kind.merge(kind);
                    // The own barrel reached by any route means the own barrel, not a cycle, hid the name.
                    existing.through_cycle &= binding.through_cycle;
                }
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
    /// A re-export whose target was not walked, or does not export the name, keeps its next hop as the origin, unless
    /// the target cut an `export *`: the name then stands for the entry's own binding of it. The
    /// kind is a type when this file or the binding it reaches says so.
    pub(super) fn finish(self, targets: &FxHashMap<Utf8PathBuf, &ResolvedExports>) -> ResolvedExports {
        let Self { own, mut star, ambiguous, own_barrel, reaches_cut, reaches_own_barrel } = self;
        for (name, binding) in own {
            let target = binding
                .origin
                .as_ref()
                .filter(|origin| origin.name != "*")
                .and_then(|origin| Some((origin, targets.get(&origin.module)?)));
            let resolved = target.and_then(|(origin, target)| match target.exports.get(&origin.name) {
                Some(found) if found.origin.is_some() => Some(found.clone()),
                Some(_) => None,
                None => own_barrel.as_ref().filter(|_| target.reaches_cut && origin.name == name).map(|own| Binding {
                    kind: binding.kind,
                    origin: Some(ExportOrigin { module: own.clone(), name: origin.name.clone() }),
                    through_cycle: !target.reaches_own_barrel,
                }),
            });
            let binding = match resolved {
                Some(target) => Binding {
                    kind: through(binding.kind, target.kind),
                    origin: target.origin,
                    through_cycle: target.through_cycle,
                },
                None => binding,
            };
            star.insert(name, binding);
        }
        ResolvedExports { exports: star, ambiguous, reaches_cut, reaches_own_barrel }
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
