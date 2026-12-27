//! Property-based invariant tests for scanner, generator, peer boundaries, and idempotence.

#![allow(clippy::unwrap_used)]

use camino::Utf8PathBuf;
use firkin::config::CliOverrides;
use firkin::generator::{GenerateOptions, generate_barrel};
use firkin::scanner::{ScanRequest, compute_peer_boundaries, scan_entry};
use firkin::session::Session;
use firkin::types::{
    DepthMode, ExportItem, ExportKind, FileExports, RelativePath, ResolvedEntry, ResolvedExtension, TypeFormat,
};
use proptest::prelude::*;
use std::collections::BTreeSet;
use tempfile::TempDir;

fn seg_strategy() -> impl Strategy<Value = String> {
    prop::string::string_regex("[a-z]{2,6}").unwrap().prop_filter("avoid reserved names", |s| {
        !matches!(s.as_str(), "index" | "dist" | "build" | "out" | "target" | "node_modules" | "coverage")
    })
}

fn export_item_strategy() -> impl Strategy<Value = ExportItem> {
    (
        prop::string::string_regex("[A-Za-z][A-Za-z0-9]{1,8}").unwrap(),
        prop_oneof![Just(ExportKind::Value), Just(ExportKind::Type)],
    )
        .prop_map(|(name, kind)| ExportItem { name, kind })
}

fn file_exports_strategy() -> impl Strategy<Value = FileExports> {
    (prop::collection::vec(seg_strategy(), 1..=3), prop::collection::vec(export_item_strategy(), 0..=6)).prop_map(
        |(segs, exports)| {
            let rel = format!("{}.ts", segs.join("/"));
            FileExports {
                abs_path: Utf8PathBuf::from(format!("/proj/src/{rel}")),
                rel_path: RelativePath::new(rel),
                exports,
            }
        },
    )
}

proptest! {
    #[test]
    fn generator_is_deterministic_and_unique_per_symbol(
        files in prop::collection::vec(file_exports_strategy(), 0..12),
        modifier in any::<bool>(),
        header in any::<bool>(),
    ) {
        let opts = GenerateOptions {
            type_format: if modifier { TypeFormat::Modifier } else { TypeFormat::Declaration },
            extension: ResolvedExtension::None,
            header,
        };
        let a = generate_barrel(&files, &opts);
        let mut reversed = files.clone();
        reversed.reverse();
        let b = generate_barrel(&reversed, &opts);

        // Repeated calls with same order produce identical bytes.
        let a2 = generate_barrel(&files, &opts);
        prop_assert_eq!(&a.content, &a2.content);
        prop_assert_eq!(a.export_count, a2.export_count);
        prop_assert_eq!(a.export_count, b.export_count);

        // No export name appears twice across generated export blocks.
        let mut seen = BTreeSet::new();
        for line in a.content.lines() {
            if let Some(start) = line.find('{')
                && let Some(end) = line.find('}')
            {
                for raw in line[start + 1..end].split(',') {
                    let sym = raw.trim().strip_prefix("type ").unwrap_or(raw.trim());
                    if !sym.is_empty() {
                        prop_assert!(seen.insert(sym.to_owned()), "duplicate symbol {sym} in:\n{}", a.content);
                    }
                }
            }
        }
        prop_assert_eq!(seen.len(), a.export_count);
    }

    #[test]
    fn peer_boundaries_never_collide_on_string_prefix(
        base in seg_strategy(),
        suffix in prop::string::string_regex("[a-z]{1,4}").unwrap(),
    ) {
        let dir_a = Utf8PathBuf::from(format!("/proj/src/{base}"));
        let dir_b = Utf8PathBuf::from(format!("/proj/src/{base}{suffix}"));
        let mut entries = vec![
            ResolvedEntry {
                name: "a".to_owned(),
                output_path: dir_a.join("index.ts"),
                source_dir: dir_a,
                depth: DepthMode::Recursive,
                exclude_dirs: Vec::new(),
                peer_excluded_subtrees: Vec::new(),
                peer_output_paths: Vec::new(),
                skipped: false,
            },
            ResolvedEntry {
                name: "b".to_owned(),
                output_path: dir_b.join("index.ts"),
                source_dir: dir_b,
                depth: DepthMode::Recursive,
                exclude_dirs: Vec::new(),
                peer_excluded_subtrees: Vec::new(),
                peer_output_paths: Vec::new(),
                skipped: false,
            },
        ];
        compute_peer_boundaries(&mut entries);
        prop_assert_eq!(&entries[0].peer_excluded_subtrees, &Vec::<RelativePath>::new());
        prop_assert_eq!(&entries[1].peer_excluded_subtrees, &Vec::<RelativePath>::new());
        prop_assert_eq!(&entries[0].peer_output_paths, &Vec::<Utf8PathBuf>::new());
        prop_assert_eq!(&entries[1].peer_output_paths, &Vec::<Utf8PathBuf>::new());
    }

    #[test]
    fn scanner_shallow_is_subset_of_recursive_and_sorted(
        paths in prop::collection::vec(prop::collection::vec(seg_strategy(), 1..=3), 1..10),
    ) {
        let dir = TempDir::new().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let src = root.join("src");
        for segs in &paths {
            let p = src.join(format!("{}.ts", segs.join("/")));
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(p, "export const x = 1;\n").unwrap();
        }

        let make_entry = |depth| ResolvedEntry {
            name: "index".to_owned(),
            output_path: src.join("index.ts"),
            source_dir: src.clone(),
            depth,
            exclude_dirs: Vec::new(),
            peer_excluded_subtrees: Vec::new(),
            peer_output_paths: Vec::new(),
            skipped: false,
        };

        let rec = scan_entry(&ScanRequest {
            project_root: &root,
            entry: &make_entry(DepthMode::Recursive),
            user_exclude_globs: &[],
            tsconfig_filter: None,
        })
        .unwrap();
        let shallow = scan_entry(&ScanRequest {
            project_root: &root,
            entry: &make_entry(DepthMode::Shallow),
            user_exclude_globs: &[],
            tsconfig_filter: None,
        })
        .unwrap();
        let dir_mods = scan_entry(&ScanRequest {
            project_root: &root,
            entry: &make_entry(DepthMode::DirectoryModules),
            user_exclude_globs: &[],
            tsconfig_filter: None,
        })
        .unwrap();

        let rec_rels: Vec<&str> = rec.files.iter().map(|(r, _)| r.as_str()).collect();
        let mut sorted = rec_rels.clone();
        sorted.sort_unstable();
        prop_assert_eq!(&rec_rels, &sorted);

        // No index files exist, so directory-modules equals recursive.
        let dm_rels: Vec<&str> = dir_mods.files.iter().map(|(r, _)| r.as_str()).collect();
        prop_assert_eq!(&dm_rels, &rec_rels);

        // Shallow has only depth-1 paths and is a subset of recursive.
        for (rel, _) in &shallow.files {
            prop_assert!(!rel.as_str().contains('/'));
            prop_assert!(rec_rels.contains(&rel.as_str()));
        }
    }
}

#[test]
fn generate_is_idempotent_and_verify_is_in_sync() {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/a.ts"), "export const A = 1;\n").unwrap();
    std::fs::write(root.join("src/b.ts"), "export type B = string;\n").unwrap();

    let session = Session::new();
    let plan = session.plan_project(&root, None, None, &CliOverrides::default()).unwrap();
    let first = session.generate_project(&plan, false).unwrap();
    assert!(first[0].changed);

    let second = session.generate_project(&plan, false).unwrap();
    assert!(!second[0].changed);

    let verified = session.verify_project(&plan).unwrap();
    assert!(verified[0].in_sync);
}
