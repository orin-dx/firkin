//! The star walk's result for one file: owned, shared between the files that reach it, and reported per root.

use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use rustc_hash::{FxHashMap, FxHashSet};

use super::memo::RunMemo;
use super::parse::{BindingMap, RecordedImport};
use crate::file_io::{ContentHash, FileStamp};
use crate::types::Diagnostic;

/// What a file's `export *` declarations produced, in the order the walk met them.
#[derive(Debug)]
pub(super) enum StarItem {
    /// A diagnostic about this file.
    Diagnostic(Diagnostic),
    /// An `export *` that led back to a file still on the walk's path: the path from that file, ending with it again.
    Cycle(Vec<Utf8PathBuf>),
    /// A followed `export *` target.
    Child(Arc<StarNode>),
}

/// One file's star-walk result: its exports merged with those of every followed target, and what it depends on.
#[derive(Debug)]
pub(super) struct StarNode {
    pub(super) path: Utf8PathBuf,
    /// The analysis pass that computed this result.
    pub(super) pass: u64,
    pub(super) stamp: FileStamp,
    pub(super) hash: ContentHash,
    pub(super) exports: BindingMap,
    /// `@internal` exports this file's own declarations dropped.
    pub(super) internal_omitted: usize,
    /// This file's own imports and re-exports; targets hold theirs.
    pub(super) imports: Vec<RecordedImport>,
    /// Directories whose listing decided where this file's `export *` specifiers resolved, sorted by path.
    pub(super) dir_deps: Vec<(Utf8PathBuf, FileStamp, ContentHash)>,
    pub(super) items: Vec<StarItem>,
    /// The entry barrel this file's `export *` declarations named and the walk refused to follow.
    pub(super) skipped_barrel: Option<Utf8PathBuf>,
    /// Whether this result, and every target's, may outlive the pass: no `export *` here or below failed to resolve.
    pub(super) cacheable: bool,
    /// Whether a cycle was cut here or below.
    pub(super) cyclic: bool,
    /// Whether this result is the same from every path that reaches the file: no cycle cut below it led to a file
    /// above it.
    pub(super) shareable: bool,
}

impl Drop for StarNode {
    /// Frees a long chain of results one link at a time; the default drop recurses once per link.
    fn drop(&mut self) {
        let mut pending: Vec<Arc<Self>> = take_children(&mut self.items);
        while let Some(child) = pending.pop() {
            if let Some(mut owned) = Arc::into_inner(child) {
                pending.extend(take_children(&mut owned.items));
            }
        }
    }
}

fn take_children(items: &mut Vec<StarItem>) -> Vec<Arc<StarNode>> {
    std::mem::take(items)
        .into_iter()
        .filter_map(|item| match item {
            StarItem::Child(child) => Some(child),
            StarItem::Diagnostic(_) | StarItem::Cycle(_) => None,
        })
        .collect()
}

impl StarNode {
    /// The cycles this root's walk cut, in walk order. A shared result reached twice contributes once, as its first
    /// visit already listed them; results with no cut below them are not entered.
    pub(super) fn star_cycles(&self) -> Vec<Vec<Utf8PathBuf>> {
        let mut cycles = Vec::new();
        if !self.cyclic {
            return cycles;
        }
        let mut seen: FxHashSet<&Utf8Path> = FxHashSet::default();
        let mut stack: Vec<(&Self, usize)> = vec![(self, 0)];
        while let Some(top) = stack.last_mut() {
            let node: &Self = top.0;
            let Some(item) = node.items.get(top.1) else {
                stack.pop();
                continue;
            };
            top.1 += 1;
            match item {
                StarItem::Cycle(chain) => cycles.push(chain.clone()),
                StarItem::Child(child) if child.cyclic && (!child.shareable || seen.insert(&child.path)) => {
                    stack.push((child, 0));
                }
                StarItem::Child(_) | StarItem::Diagnostic(_) => {}
            }
        }
        cycles
    }

    /// The diagnostics, and the nodes whose imports need a barrel check, that no other root reported this pass.
    ///
    /// A shared result is reported by the first root that reaches it, so the pass reports each once instead of once
    /// per root that reaches it; the union over all roots is what each root would have reported on its own.
    pub(super) fn unreported(&self, memo: &RunMemo) -> (Vec<Diagnostic>, Vec<&Self>) {
        let mut diagnostics = Vec::new();
        let mut import_files = Vec::new();
        let first = |node: &Self| !node.shareable || memo.first_report(&node.path);
        let mut stack: Vec<&Self> = if first(self) { vec![self] } else { Vec::new() };
        while let Some(node) = stack.pop() {
            import_files.push(node);
            for item in &node.items {
                match item {
                    StarItem::Diagnostic(diag) => diagnostics.push(diag.clone()),
                    StarItem::Child(child) if first(child) => stack.push(child),
                    StarItem::Child(_) | StarItem::Cycle(_) => {}
                }
            }
        }
        (diagnostics, import_files)
    }

    /// Whether the walk that produced this node read any file in `paths`.
    pub(super) fn reaches_any(&self, paths: &FxHashMap<Utf8PathBuf, usize>) -> bool {
        let mut seen: FxHashSet<*const Self> = FxHashSet::default();
        let mut stack: Vec<&Self> = vec![self];
        while let Some(node) = stack.pop() {
            if !seen.insert(std::ptr::from_ref(node)) {
                continue;
            }
            if paths.contains_key(&node.path) {
                return true;
            }
            stack.extend(node.children().map(Arc::as_ref));
        }
        false
    }

    /// The followed targets, in walk order.
    pub(super) fn children(&self) -> impl Iterator<Item = &Arc<Self>> {
        self.items.iter().filter_map(|item| match item {
            StarItem::Child(child) => Some(child),
            StarItem::Diagnostic(_) | StarItem::Cycle(_) => None,
        })
    }
}

#[cfg(test)]
mod tests;
