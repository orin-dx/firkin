//! Criterion benchmarks for firkin's scanner, generator, single-project pipeline, and workspace verify.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use camino::Utf8PathBuf;
use criterion::{Criterion, criterion_group, criterion_main};
use firkin::config::CliOverrides;
use firkin::generator::{GenerateOptions, generate_barrel};
use firkin::scanner::{ScanRequest, scan_entry};
use firkin::session::Session;
use firkin::types::{
    DepthMode, ExportItem, ExportKind, FileExports, RelativePath, ResolvedEntry, ResolvedExtension, TypeFormat,
};
use firkin::workspace::discover_projects;
use std::hint::black_box;
use tempfile::TempDir;

fn build_synthetic_tree(file_count: usize) -> (TempDir, Utf8PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    std::fs::write(root.join("tsconfig.json"), "{}").unwrap();
    for i in 0..file_count {
        let group = i % 12;
        let path = root.join(format!("src/mod_{group:02}/file_{i:04}.ts"));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let body = format!(
            "export interface Props{i} {{ id: number }}\n\
             export function fn{i}(p: Props{i}): number {{ return p.id; }}\n"
        );
        std::fs::write(path, body).unwrap();
    }
    (dir, root)
}

fn bench_scanner(c: &mut Criterion) {
    let (_small_dir, small_root) = build_synthetic_tree(20);
    let small_entry = ResolvedEntry {
        name: "index".to_owned(),
        output_path: small_root.join("src/index.ts"),
        source_dir: small_root.join("src"),
        depth: DepthMode::Recursive,
        exclude_dirs: Vec::new(),
        peer_excluded_subtrees: Vec::new(),
        peer_output_paths: Vec::new(),
        skipped: false,
    };
    c.bench_function("scanner_small_tree", |b| {
        b.iter(|| {
            let req = ScanRequest {
                project_root: &small_root,
                entry: &small_entry,
                user_exclude_globs: &[],
                tsconfig_filter: None,
            };
            black_box(scan_entry(&req).unwrap())
        });
    });

    let (_large_dir, large_root) = build_synthetic_tree(500);
    let large_entry = ResolvedEntry {
        name: "index".to_owned(),
        output_path: large_root.join("src/index.ts"),
        source_dir: large_root.join("src"),
        depth: DepthMode::Recursive,
        exclude_dirs: Vec::new(),
        peer_excluded_subtrees: Vec::new(),
        peer_output_paths: Vec::new(),
        skipped: false,
    };
    c.bench_function("scanner_large_tree", |b| {
        b.iter(|| {
            let req = ScanRequest {
                project_root: &large_root,
                entry: &large_entry,
                user_exclude_globs: &[],
                tsconfig_filter: None,
            };
            black_box(scan_entry(&req).unwrap())
        });
    });
}

fn bench_generator(c: &mut Criterion) {
    let files: Vec<FileExports> = (0..100)
        .map(|i| {
            let rel = format!("mod_{:02}/item_{i:03}.ts", i % 10);
            let exports = (0..5)
                .map(|j| ExportItem {
                    name: format!("Sym_{i}_{j}"),
                    kind: if j % 2 == 0 { ExportKind::Value } else { ExportKind::Type },
                })
                .collect();
            FileExports {
                abs_path: Utf8PathBuf::from(format!("/proj/src/{rel}")),
                rel_path: RelativePath::new(rel),
                exports,
            }
        })
        .collect();
    let opts =
        GenerateOptions { type_format: TypeFormat::Declaration, extension: ResolvedExtension::None, header: true };
    c.bench_function("generator_dedup_hot", |b| {
        b.iter(|| black_box(generate_barrel(black_box(&files), &opts)));
    });
}

fn bench_full_pipeline(c: &mut Criterion) {
    let (_dir, root) = build_synthetic_tree(235);
    let session = Session::new();
    let cli = CliOverrides::default();
    let plan = session.plan_project(&root, None, None, &cli).unwrap();
    drop(session.generate_project(&plan, false).unwrap());

    c.bench_function("full_pipeline", |b| {
        b.iter(|| {
            let plan = session.plan_project(&root, None, None, &cli).unwrap();
            black_box(session.generate_project(&plan, false).unwrap())
        });
    });
}

fn bench_workspace_verify(c: &mut Criterion) {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    std::fs::write(root.join("pnpm-workspace.yaml"), "packages:\n  - 'packages/*'\n").unwrap();
    std::fs::write(root.join("firkin.toml"), "[defaults]\nheader = true\n").unwrap();

    for p in 0..50 {
        let pkg = root.join(format!("packages/pkg_{p:02}"));
        std::fs::create_dir_all(pkg.join("src")).unwrap();
        std::fs::write(pkg.join("package.json"), format!(r#"{{"name":"@ws/pkg-{p}"}}"#)).unwrap();
        std::fs::write(pkg.join("tsconfig.json"), "{}").unwrap();
        for f in 0..8 {
            std::fs::write(
                pkg.join(format!("src/f{f}.ts")),
                format!("export const val_{p}_{f} = {f};\nexport type Typ_{p}_{f} = number;\n"),
            )
            .unwrap();
        }
    }

    let discovered = discover_projects(&root, true).unwrap();
    let session = Session::new();
    let cli = CliOverrides::default();
    let plans = session.plan_workspace(&discovered.projects, None, &cli).unwrap();
    for plan in &plans {
        drop(session.generate_project(plan, false).unwrap());
    }

    c.bench_function("workspace_verify_50_projects", |b| {
        b.iter(|| {
            let plans = session.plan_workspace(&discovered.projects, None, &cli).unwrap();
            let mut count = 0usize;
            for plan in &plans {
                count += session.verify_project(plan).unwrap().len();
            }
            black_box(count)
        });
    });
}

criterion_group!(benches, bench_scanner, bench_generator, bench_full_pipeline, bench_workspace_verify);
criterion_main!(benches);
