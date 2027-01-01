//! Property-based invariant tests for scanner, generator, peer boundaries, idempotence, and determinism.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fmt::Write as _;

use camino::{Utf8Path, Utf8PathBuf};
use firkin::config::CliOverrides;
use firkin::file_io::is_ts_source_file;
use firkin::generator::{GenerateOptions, generate_barrel};
use firkin::scanner::{ScanRequest, compute_peer_boundaries, scan_entry};
use firkin::session::Session;
use firkin::types::{
    DepthMode, ExportItem, ExportKind, FileExports, RelativePath, ResolvedEntry, ResolvedExtension, TypeFormat,
};
use proptest::prelude::*;
use tempfile::TempDir;

const SYMBOL_ALPHABET: &[&str] = &["a", "A", "b", "B", "c", "foo", "Foo", "foo-bar"];
const TS_EXTENSIONS: &[&str] = &["ts", "tsx", "mts", "cts"];

fn seg_strategy() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("alpha".to_owned()),
        Just("beta".to_owned()),
        Just("foo".to_owned()),
        Just("bar".to_owned()),
        Just("ui".to_owned()),
        Just("core".to_owned()),
    ]
}

fn export_item_strategy() -> impl Strategy<Value = ExportItem> {
    (prop::sample::select(SYMBOL_ALPHABET), prop_oneof![Just(ExportKind::Value), Just(ExportKind::Type)])
        .prop_map(|(name, kind)| ExportItem { name: name.to_owned(), kind, origin: None })
}

fn extension_strategy() -> impl Strategy<Value = ResolvedExtension> {
    prop_oneof![Just(ResolvedExtension::None), Just(ResolvedExtension::Js), Just(ResolvedExtension::Ts)]
}

fn file_exports_strategy() -> impl Strategy<Value = FileExports> {
    (
        prop::collection::vec(seg_strategy(), 1..=3),
        prop::sample::select(TS_EXTENSIONS),
        any::<bool>(),
        prop::collection::vec(export_item_strategy(), 0..=5),
    )
        .prop_map(|(mut segs, ext, is_index, exports)| {
            if is_index {
                segs.push("index".to_owned());
            }
            let rel = format!("{}.{ext}", segs.join("/"));
            FileExports {
                abs_path: Utf8PathBuf::from(format!("/proj/src/{rel}")),
                module: Utf8PathBuf::from(format!("/proj/src/{rel}")),
                rel_path: RelativePath::new(rel),
                exports,
                internal_omitted: 0,
                own_barrel_skipped: 0,
                star_cycle_skipped: 0,
            }
        })
}

fn scanner_file_kind_strategy() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        3 => Just(".ts"),
        2 => Just(".tsx"),
        1 => Just(".mts"),
        1 => Just(".cts"),
        1 => Just("/index.ts"),
        1 => Just("/index.tsx"),
        1 => Just(".test.ts"),
        1 => Just(".d.ts"),
        1 => Just(".css"),
        1 => Just(".md"),
    ]
}

fn extract_from_specifiers(content: &str) -> Vec<&str> {
    content
        .lines()
        .filter_map(|line| {
            let (_, tail) = line.split_once(" from \"")?;
            tail.strip_suffix("\";")
        })
        .collect()
}

proptest! {
    #[test]
    fn generator_is_order_independent_unique_and_monotonically_sorted(
        files in prop::collection::vec(file_exports_strategy(), 0..14),
        modifier in any::<bool>(),
        extension in extension_strategy(),
        header in any::<bool>(),
    ) {
        let opts = GenerateOptions {
            type_format: if modifier { TypeFormat::Modifier } else { TypeFormat::Declaration },
            extension,
            header,
            omit: &[],
        };
        let a = generate_barrel(&files, &opts);
        let mut reversed = files.clone();
        reversed.reverse();
        let b = generate_barrel(&reversed, &opts);

        // Input order must not affect emitted bytes, export inventory, or diagnostics.
        prop_assert_eq!(&a.content, &b.content);
        prop_assert_eq!(a.export_count, b.export_count);
        prop_assert_eq!(&a.expected_exports, &b.expected_exports);
        prop_assert_eq!(&a.diagnostics, &b.diagnostics);

        // Emitted module specifiers must be in non-decreasing lexicographic order.
        let specs = extract_from_specifiers(&a.content);
        for window in specs.windows(2) {
            prop_assert!(
                window[0] <= window[1],
                "specifiers out of order: {:?} > {:?} in:\n{}",
                window[0],
                window[1],
                a.content
            );
        }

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
    fn scanner_respects_depth_modes_floor_non_ts_and_exclude_dirs(
        items in prop::collection::vec(
            (prop::collection::vec(seg_strategy(), 1..=3), scanner_file_kind_strategy()),
            1..12,
        ),
        exclude_bar in any::<bool>(),
    ) {
        let dir = TempDir::new().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
        let src = root.join("src");
        for (segs, suffix) in &items {
            let p = src.join(format!("{}{suffix}", segs.join("/")));
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            if !p.is_dir() {
                drop(std::fs::write(&p, "export const x = 1;\n"));
            }
        }

        let exclude_dirs = if exclude_bar { vec!["bar".to_owned()] } else { Vec::new() };
        let make_entry = |depth| ResolvedEntry {
            name: "index".to_owned(),
            output_path: src.join("index.ts"),
            source_dir: src.clone(),
            depth,
            exclude_dirs: exclude_dirs.clone(),
            peer_excluded_subtrees: Vec::new(),
            peer_output_paths: Vec::new(),
            skipped: false,
        };

        let rec = scan_entry(&ScanRequest {
            project_root: &root,
            entry: &make_entry(DepthMode::Recursive),
            user_exclude_globs: &[],
            tsconfig_filter: None,
            exclude_reason: firkin::types::ExcludeReason::UserExclude,
        })
        .unwrap();
        let shallow = scan_entry(&ScanRequest {
            project_root: &root,
            entry: &make_entry(DepthMode::Shallow),
            user_exclude_globs: &[],
            tsconfig_filter: None,
            exclude_reason: firkin::types::ExcludeReason::UserExclude,
        })
        .unwrap();
        let dir_mods = scan_entry(&ScanRequest {
            project_root: &root,
            entry: &make_entry(DepthMode::DirectoryModules),
            user_exclude_globs: &[],
            tsconfig_filter: None,
            exclude_reason: firkin::types::ExcludeReason::UserExclude,
        })
        .unwrap();

        let rec_rels: Vec<&str> = rec.files.iter().map(|(r, _)| r.as_str()).collect();
        let mut sorted = rec_rels.clone();
        sorted.sort_unstable();
        prop_assert_eq!(&rec_rels, &sorted);

        // No default-floor, non-TS, or excluded-dir paths may appear in any mode.
        for res in [&rec, &shallow, &dir_mods] {
            for (rel, _) in &res.files {
                let s = rel.as_str();
                prop_assert!(!s.contains(".test.") && !s.ends_with(".d.ts"));
                prop_assert!(is_ts_source_file(Utf8Path::new(s)), "unexpected extension in {s}");
                if exclude_bar {
                    let parent_has_bar = s.rsplit_once('/').is_some_and(|(dir_part, _)| {
                        dir_part.split('/').any(|seg| seg == "bar")
                    });
                    prop_assert!(!parent_has_bar, "excluded dir `bar` leaked in {s}");
                }
            }
        }

        // Shallow has only depth-1 paths and is a subset of recursive.
        for (rel, _) in &shallow.files {
            prop_assert!(!rel.as_str().contains('/'));
            prop_assert!(rec_rels.contains(&rel.as_str()));
        }

        // Directory-modules is a subset of recursive and never includes files beneath a matched boundary dir.
        let dm_rels: Vec<&str> = dir_mods.files.iter().map(|(r, _)| r.as_str()).collect();
        let mut dm_sorted = dm_rels.clone();
        dm_sorted.sort_unstable();
        prop_assert_eq!(&dm_rels, &dm_sorted);
        for rel in &dm_rels {
            prop_assert!(rec_rels.contains(rel));
        }
        let boundary_dirs: Vec<&str> = dm_rels
            .iter()
            .filter_map(|rel| {
                let (dir_part, file) = rel.rsplit_once('/')?;
                matches!(file, "index.ts" | "index.tsx" | "index.mts" | "index.cts").then_some(dir_part)
            })
            .collect();
        for rel in &dm_rels {
            for bdir in &boundary_dirs {
                let prefix = format!("{bdir}/");
                if let Some(rest) = rel.strip_prefix(&prefix) {
                    prop_assert!(
                        !rest.contains('/') && matches!(rest, "index.ts" | "index.tsx" | "index.mts" | "index.cts"),
                        "directory-modules leaked {rel} inside boundary {bdir}"
                    );
                }
            }
        }
    }

    #[test]
    fn pipeline_is_idempotent_verifies_in_sync_and_is_thread_count_independent(
        modules in prop::collection::vec(
            (
                prop::sample::select(&["a", "b", "c", "d", "sub/e", "sub/f"]),
                prop::collection::vec(
                    (prop::sample::select(&["Alpha", "Beta", "Gamma", "Delta"]), any::<bool>()),
                    1..=3,
                ),
            ),
            1..=6,
        ),
        modifier in any::<bool>(),
    ) {
        let dir = TempDir::new().unwrap();
        let root = Utf8PathBuf::from_path_buf(std::fs::canonicalize(dir.path()).unwrap()).unwrap();
        std::fs::write(root.join("tsconfig.json"), "{}\n").unwrap();

        for (rel_stem, syms) in &modules {
            let p = root.join(format!("src/{rel_stem}.ts"));
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            let mut body = String::new();
            let mut emitted_names = BTreeSet::new();
            for (name, is_type) in syms {
                if !emitted_names.insert(*name) {
                    continue;
                }
                if *is_type {
                    writeln!(body, "export type {name} = string;").unwrap();
                } else {
                    writeln!(body, "export const {name} = 1;").unwrap();
                }
            }
            std::fs::write(&p, body).unwrap();
        }

        let cli = CliOverrides {
            type_format: Some(if modifier { TypeFormat::Modifier } else { TypeFormat::Declaration }),
            ..CliOverrides::default()
        };

        let pool_one = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
        let plan_one = pool_one
            .install(|| Session::new().plan_project(&root, None, None, &cli))
            .unwrap();

        let pool_four = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();
        let plan_four = pool_four
            .install(|| Session::new().plan_project(&root, None, None, &cli))
            .unwrap();

        prop_assert_eq!(&plan_one, &plan_four);

        let session = Session::new();
        let first = session.generate_project(&plan_one, false).unwrap();
        prop_assert!(first[0].changed);

        let second = session.generate_project(&plan_one, false).unwrap();
        prop_assert!(!second[0].changed);

        let verified = session.verify_project(&plan_one).unwrap();
        prop_assert!(verified[0].in_sync);
    }
}
