use std::sync::Arc;

use camino::Utf8PathBuf;
use rustc_hash::FxHashMap;

use super::{StarItem, StarNode};
use crate::file_io::{ContentHash, FileStamp};

fn node(name: &str, items: Vec<StarItem>) -> StarNode {
    StarNode {
        path: Utf8PathBuf::from(name),
        pass: 0,
        stamp: FileStamp { mtime: None, len: 0 },
        hash: ContentHash::of(b""),
        exports: FxHashMap::default(),
        internal_omitted: 0,
        imports: Vec::new(),
        dir_deps: Vec::new(),
        items,
        skipped_barrel: None,
        cacheable: true,
        cyclic: false,
        shareable: true,
    }
}

#[test]
fn dropping_a_long_chain_frees_it_without_recursing_per_link() {
    let mut head = node("c100000.ts", Vec::new());
    for i in (0..100_000).rev() {
        head = node(&format!("c{i}.ts"), vec![StarItem::Child(Arc::new(head))]);
    }
    // A recursive drop needs far more than this thread's 256 KiB for a hundred thousand links.
    let dropper = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || drop(head)).unwrap();
    assert!(dropper.join().is_ok());
}

#[test]
fn dropping_a_node_keeps_children_another_owner_still_holds() {
    let shared = Arc::new(node("leaf.ts", Vec::new()));
    let parent = node("parent.ts", vec![StarItem::Child(Arc::clone(&shared))]);
    drop(parent);
    assert_eq!((Arc::strong_count(&shared), shared.path.as_str()), (1, "leaf.ts"));
}

#[test]
fn reaches_any_finds_a_path_file_anywhere_below_and_nothing_else() {
    let leaf = Arc::new(node("leaf.ts", Vec::new()));
    let mid = Arc::new(node("mid.ts", vec![StarItem::Child(Arc::clone(&leaf)), StarItem::Child(Arc::clone(&leaf))]));
    let root = node("root.ts", vec![StarItem::Cycle(vec!["x.ts".into(), "x.ts".into()]), StarItem::Child(mid)]);
    let on_path = |names: &[&str]| names.iter().enumerate().map(|(i, n)| (Utf8PathBuf::from(*n), i)).collect();
    assert!(root.reaches_any(&on_path(&["other.ts", "leaf.ts"])));
    assert!(root.reaches_any(&on_path(&["root.ts"])));
    assert!(!root.reaches_any(&on_path(&["other.ts", "x.ts"])));
}
