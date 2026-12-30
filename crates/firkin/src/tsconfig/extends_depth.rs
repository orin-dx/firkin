//! Bounds the `extends` chain before `oxc_resolver` loads it, because the resolver follows `extends` by recursion.

use camino::{Utf8Path, Utf8PathBuf};
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::Value;

use super::inherit::{package_extends_candidates, read_jsonc_value, relative_extends_candidates};
use crate::error::{FirkinError, Result};
use crate::file_io::normalize_lexical;

/// Most configs one `extends` chain may hold, the config itself included.
pub(super) const MAX_EXTENDS_DEPTH: usize = 64;

/// A config whose `extends` targets are being measured.
struct Frame {
    path: Utf8PathBuf,
    bases: Vec<Utf8PathBuf>,
    next: usize,
    /// Configs on the longest chain found so far below this one.
    longest_below: usize,
}

impl Frame {
    fn new(path: Utf8PathBuf) -> Self {
        let bases = read_extends_targets(&path);
        Self { path, bases, next: 0, longest_below: 0 }
    }
}

/// Fails with [`FirkinError::TsconfigExtendsDepth`] when the longest `extends` chain from `root` holds more than
/// [`MAX_EXTENDS_DEPTH`] configs.
///
/// The walk keeps its own stack, so a crafted chain of any length is measured without recursion. Each config's chain
/// length is computed once, so array `extends` that share bases cost linear time. Unreadable configs, unresolvable
/// targets and circular `extends` end their branch here; `oxc_resolver` reports them when it loads the chain.
pub(super) fn check_extends_depth(root: &Utf8Path) -> Result<()> {
    let too_deep = || FirkinError::TsconfigExtendsDepth { path: root.to_owned(), limit: MAX_EXTENDS_DEPTH };
    let mut chain_len: FxHashMap<Utf8PathBuf, usize> = FxHashMap::default();
    let mut on_path: FxHashSet<Utf8PathBuf> = FxHashSet::default();
    let root = normalize_lexical(root);
    on_path.insert(root.clone());
    let mut stack = vec![Frame::new(root)];

    while let Some(top) = stack.last_mut() {
        let Some(base) = top.bases.get(top.next).cloned() else {
            let done_len = top.longest_below + 1;
            let Some(done) = stack.pop() else { break };
            on_path.remove(&done.path);
            chain_len.insert(done.path, done_len);
            if let Some(parent) = stack.last_mut() {
                parent.longest_below = parent.longest_below.max(done_len);
            }
            continue;
        };
        top.next += 1;
        if let Some(&known) = chain_len.get(&base) {
            top.longest_below = top.longest_below.max(known);
            if stack.len() + known > MAX_EXTENDS_DEPTH {
                return Err(too_deep());
            }
            continue;
        }
        if !on_path.insert(base.clone()) {
            continue;
        }
        if stack.len() == MAX_EXTENDS_DEPTH {
            return Err(too_deep());
        }
        stack.push(Frame::new(base));
    }
    Ok(())
}

/// Resolves the configs `path` names in `extends`, in declaration order.
fn read_extends_targets(path: &Utf8Path) -> Vec<Utf8PathBuf> {
    let Ok(Some(value)) = read_jsonc_value(path) else {
        return Vec::new();
    };
    let specs: Vec<&str> = match value.get("extends") {
        Some(Value::String(spec)) => vec![spec.as_str()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        _ => return Vec::new(),
    };
    let dir = path.parent().unwrap_or(Utf8Path::new("."));
    specs.into_iter().filter_map(|spec| resolve_extends_target(dir, spec)).collect()
}

fn resolve_extends_target(dir: &Utf8Path, spec: &str) -> Option<Utf8PathBuf> {
    let candidates = if spec.starts_with('.') || Utf8Path::new(spec).is_absolute() {
        relative_extends_candidates(dir, spec)
    } else {
        package_extends_candidates(dir.as_std_path(), spec)
    };
    candidates.into_iter().find(|candidate| candidate.is_file())
}
