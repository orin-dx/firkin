//! Bounds the `extends` chain before `oxc_resolver` loads it, because the resolver follows `extends` by recursion.

use camino::{Utf8Path, Utf8PathBuf};
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::Value;

use super::inherit::{package_extends_candidates, read_jsonc_value, relative_extends_candidates};
use crate::error::{FirkinError, Result};
use crate::file_io::{canonicalize_best_effort, normalize_lexical};

/// Most configs one `extends` chain may hold, the config itself included.
pub(super) const MAX_EXTENDS_DEPTH: usize = 64;

/// A config met by the walk, numbered in the order the walk first read it.
struct Node {
    bases: Vec<Utf8PathBuf>,
    order: usize,
    /// Smallest `order` reachable from this config through configs still on the component stack.
    low: usize,
    on_stack: bool,
    /// Configs on the longest chain from this config, set once its strongly connected component is finished.
    chain: Option<usize>,
}

/// Fails with [`FirkinError::TsconfigExtendsDepth`] when an `extends` chain from `root`, or from any config `root`
/// reaches through `references`, holds more than [`MAX_EXTENDS_DEPTH`] configs.
///
/// `oxc_resolver` loads every referenced project's `extends` chain too, so each one is bounded here.
pub(super) fn check_extends_depth(root: &Utf8Path) -> Result<()> {
    let root = normalize_lexical(root);
    let mut seen: FxHashSet<Utf8PathBuf> = FxHashSet::default();
    seen.insert(root.clone());
    let mut pending = vec![root];
    while let Some(config) = pending.pop() {
        check_one_extends_chain(&config)?;
        for referenced in read_reference_targets(&config) {
            if seen.insert(referenced.clone()) {
                pending.push(referenced);
            }
        }
    }
    Ok(())
}

/// Measures the longest `extends` chain from `root` without recursion.
///
/// Circular `extends` is legal input (`oxc_resolver` reports it and loads the rest), and the longest chain through
/// a cycle is the longest simple path, which has no polynomial exact algorithm. Each cycle's strongly connected
/// component therefore counts as all of its configs, an upper bound that is exact whenever `extends` has no cycle.
/// Each config is read once, so shared bases cost linear time. Unreadable configs and unresolvable targets end their
/// branch here; `oxc_resolver` reports them when it loads the chain.
fn check_one_extends_chain(root: &Utf8Path) -> Result<()> {
    let too_deep = || FirkinError::TsconfigExtendsDepth { path: root.to_owned(), limit: MAX_EXTENDS_DEPTH };
    let mut ids: FxHashMap<Utf8PathBuf, usize> = FxHashMap::default();
    let mut nodes: Vec<Node> = Vec::new();
    let add = |path: Utf8PathBuf, ids: &mut FxHashMap<Utf8PathBuf, usize>, nodes: &mut Vec<Node>| {
        let id = nodes.len();
        nodes.push(Node { bases: read_extends_targets(&path), order: id, low: id, on_stack: true, chain: None });
        ids.insert(path, id);
        id
    };
    let root_id = add(normalize_lexical(root), &mut ids, &mut nodes);
    // The configs of the current chain, each with the index of its next base to visit.
    let mut walk: Vec<(usize, usize)> = vec![(root_id, 0)];
    let mut component: Vec<usize> = vec![root_id];

    while let Some(&(id, next)) = walk.last() {
        if let Some(base) = nodes[id].bases.get(next).cloned() {
            if let Some(top) = walk.last_mut() {
                top.1 += 1;
            }
            match ids.get(&base) {
                None => {
                    // The walk is a chain of distinct configs, so one more is already too deep.
                    if walk.len() == MAX_EXTENDS_DEPTH {
                        return Err(too_deep());
                    }
                    let base_id = add(base, &mut ids, &mut nodes);
                    component.push(base_id);
                    walk.push((base_id, 0));
                }
                Some(&base_id) if nodes[base_id].on_stack => nodes[id].low = nodes[id].low.min(nodes[base_id].order),
                Some(_) => {}
            }
            continue;
        }
        walk.pop();
        if let Some(&(parent, _)) = walk.last() {
            nodes[parent].low = nodes[parent].low.min(nodes[id].low);
        }
        if nodes[id].low != nodes[id].order {
            continue;
        }
        let start = component.iter().rposition(|&member| member == id).unwrap_or(0);
        let members = component.split_off(start);
        for &member in &members {
            nodes[member].on_stack = false;
        }
        // Every base outside this component belongs to one already finished, so its chain is known.
        let below = members
            .iter()
            .flat_map(|&member| nodes[member].bases.iter())
            .filter_map(|base| ids.get(base).and_then(|&base_id| nodes[base_id].chain))
            .max()
            .unwrap_or(0);
        let chain = members.len() + below;
        if chain > MAX_EXTENDS_DEPTH {
            return Err(too_deep());
        }
        for &member in &members {
            nodes[member].chain = Some(chain);
        }
    }
    Ok(())
}

/// Resolves the configs `path` names in `references`, in declaration order.
fn read_reference_targets(path: &Utf8Path) -> Vec<Utf8PathBuf> {
    let Ok(Some(value)) = read_jsonc_value(path) else {
        return Vec::new();
    };
    let Some(Value::Array(references)) = value.get("references") else {
        return Vec::new();
    };
    let dir = path.parent().unwrap_or(Utf8Path::new("."));
    references
        .iter()
        .filter_map(|reference| reference.get("path").and_then(Value::as_str))
        .filter_map(|spec| {
            let target = normalize_lexical(&dir.join(spec));
            if target.is_file() {
                Some(target)
            } else {
                let config = target.join("tsconfig.json");
                config.is_file().then_some(config)
            }
        })
        .collect()
}

/// Resolves the configs `path` names in `extends`, in declaration order.
fn read_extends_targets(path: &Utf8Path) -> Vec<Utf8PathBuf> {
    let dir = path.parent().unwrap_or(Utf8Path::new("."));
    read_extends_specs(path).iter().filter_map(|spec| resolve_extends_target(dir, spec)).collect()
}

fn read_extends_specs(path: &Utf8Path) -> Vec<String> {
    let Ok(Some(value)) = read_jsonc_value(path) else {
        return Vec::new();
    };
    match value.get("extends") {
        Some(Value::String(spec)) => vec![spec.clone()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

/// The configs `root`'s `extends` chains reach that are not in `extended`, the chain `oxc_resolver` loaded. A base it
/// could not load surfaces only as a resolver diagnostic, so callers walk the chain only when there is one.
pub(super) fn unloaded_extends(root: &Utf8Path, extended: &[Utf8PathBuf]) -> Vec<Utf8PathBuf> {
    let loaded: FxHashSet<Utf8PathBuf> = extended.iter().map(|p| canonicalize_best_effort(p)).collect();
    extends_chain_files(root)
        .into_iter()
        .skip(1)
        .filter(|path| !loaded.contains(&canonicalize_best_effort(path)))
        .collect()
}

/// Every config the `extends` chains from `root` reach, `root` first and the rest sorted, read without `oxc_resolver`
/// so it works when loading the chain fails. A relative `extends` naming no file yields the path as written, since
/// creating that file changes the chain; an unresolvable package name yields nothing.
pub(crate) fn extends_chain_files(root: &Utf8Path) -> Vec<Utf8PathBuf> {
    let root = normalize_lexical(root);
    let mut seen: FxHashSet<Utf8PathBuf> = FxHashSet::default();
    seen.insert(root.clone());
    let mut pending = vec![root.clone()];
    let mut found = Vec::new();
    while let Some(config) = pending.pop() {
        let dir = config.parent().unwrap_or(Utf8Path::new(".")).to_owned();
        for spec in read_extends_specs(&config) {
            let target = resolve_extends_target(&dir, &spec).or_else(|| {
                (spec.starts_with('.') || Utf8Path::new(&spec).is_absolute())
                    .then(|| normalize_lexical(&dir.join(&spec)))
            });
            if let Some(target) = target
                && seen.insert(target.clone())
            {
                found.push(target.clone());
                pending.push(target);
            }
        }
    }
    found.sort();
    let mut files = vec![root];
    files.extend(found);
    files
}

fn resolve_extends_target(dir: &Utf8Path, spec: &str) -> Option<Utf8PathBuf> {
    let candidates = if spec.starts_with('.') || Utf8Path::new(spec).is_absolute() {
        relative_extends_candidates(dir, spec)
    } else {
        package_extends_candidates(dir.as_std_path(), spec)
    };
    candidates.into_iter().find(|candidate| candidate.is_file())
}
