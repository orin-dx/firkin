//! Criterion benchmarks for firkin's scanner, generator, single-project pipeline, and workspace verify.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::hint::black_box;

use camino::Utf8PathBuf;
use criterion::{Criterion, criterion_group, criterion_main};
use firkin::config::{CliOverrides, load_workspace_defaults};
use firkin::generator::{GenerateOptions, generate_barrel};
use firkin::scanner::{ScanRequest, scan_entry};
use firkin::session::Session;
use firkin::tsconfig::load_tsconfig;
use firkin::types::{
    DepthMode, ExportItem, ExportKind, FileExports, RelativePath, ResolvedEntry, ResolvedExtension, TypeFormat,
};
use firkin::workspace::discover_projects;
use tempfile::TempDir;

fn build_synthetic_tree(file_count: usize) -> (TempDir, Utf8PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    std::fs::write(
        root.join("tsconfig.base.json"),
        r#"{
            "compilerOptions": {
                "stripInternal": true,
                "module": "esnext",
                "moduleResolution": "bundler",
                "paths": { "@/*": ["./src/*"] }
            }
        }"#,
    )
    .unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{
            "extends": "./tsconfig.base.json",
            "include": ["src/**/*"],
            "exclude": ["src/generated/**"]
        }"#,
    )
    .unwrap();

    // Populate denied directories and excluded paths so scanner benches exercise pruning.
    std::fs::create_dir_all(root.join("src/node_modules/fake-dep")).unwrap();
    std::fs::write(root.join("src/node_modules/fake-dep/index.ts"), "export const dep = 1;\n").unwrap();
    std::fs::create_dir_all(root.join("src/dist")).unwrap();
    std::fs::write(root.join("src/dist/built.ts"), "export const built = 1;\n").unwrap();
    std::fs::create_dir_all(root.join("src/generated")).unwrap();
    std::fs::write(root.join("src/generated/schema.ts"), "export const schema = 1;\n").unwrap();
    std::fs::create_dir_all(root.join("src/shared")).unwrap();
    std::fs::write(root.join("src/shared/tokens.ts"), "export const TokenA = 1;\nexport type TokenKind = \"a\";\n")
        .unwrap();

    for i in 0..file_count {
        let group = i % 12;
        let path = root.join(format!("src/mod_{group:02}/file_{i:04}.ts"));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let extra = if i % 15 == 0 {
            "export * from \"@/shared/tokens\";\n/** @internal */\nexport const internalHelper = 0;\n"
        } else if i % 5 == 0 {
            "/** @internal */\nexport function hiddenImpl() { return 0; }\n"
        } else {
            ""
        };
        let body = format!(
            "{extra}export interface Props{i} {{ id: number }}\n\
             export function fn{i}(p: Props{i}): number {{ return p.id; }}\n"
        );
        std::fs::write(path, body).unwrap();
    }
    (dir, root)
}

fn bench_scanner(c: &mut Criterion) {
    let user_excludes = vec!["src/**/*.generated.ts".to_owned(), "src/legacy/**".to_owned()];

    let (_small_dir, small_root) = build_synthetic_tree(20);
    let (small_ts, _) = load_tsconfig(&small_root.join("tsconfig.json")).unwrap();
    let small_filter = |p: &camino::Utf8Path| small_ts.includes_file(p);
    let small_entry = ResolvedEntry {
        name: "index".to_owned(),
        output_path: small_root.join("src/index.ts"),
        source_dir: small_root.join("src"),
        depth: DepthMode::Recursive,
        exclude_dirs: vec!["internal".to_owned()],
        peer_excluded_subtrees: Vec::new(),
        peer_output_paths: Vec::new(),
        skipped: false,
    };
    c.bench_function("scanner_small_tree", |b| {
        b.iter(|| {
            let req = ScanRequest {
                project_root: &small_root,
                entry: &small_entry,
                user_exclude_globs: &user_excludes,
                tsconfig_filter: Some(&small_filter),
                exclude_reason: firkin::types::ExcludeReason::UserExclude,
            };
            black_box(scan_entry(&req).unwrap())
        });
    });

    let (_large_dir, large_root) = build_synthetic_tree(500);
    let (large_ts, _) = load_tsconfig(&large_root.join("tsconfig.json")).unwrap();
    let large_filter = |p: &camino::Utf8Path| large_ts.includes_file(p);
    let large_entry = ResolvedEntry {
        name: "index".to_owned(),
        output_path: large_root.join("src/index.ts"),
        source_dir: large_root.join("src"),
        depth: DepthMode::Recursive,
        exclude_dirs: vec!["internal".to_owned()],
        peer_excluded_subtrees: Vec::new(),
        peer_output_paths: Vec::new(),
        skipped: false,
    };
    c.bench_function("scanner_large_tree", |b| {
        b.iter(|| {
            let req = ScanRequest {
                project_root: &large_root,
                entry: &large_entry,
                user_exclude_globs: &user_excludes,
                tsconfig_filter: Some(&large_filter),
                exclude_reason: firkin::types::ExcludeReason::UserExclude,
            };
            black_box(scan_entry(&req).unwrap())
        });
    });
}

fn bench_generator(c: &mut Criterion) {
    let mut files: Vec<FileExports> = (0..100)
        .map(|i| {
            let rel = format!("mod_{:02}/item_{i:03}.ts", i % 10);
            let mut exports: Vec<ExportItem> = (0..5)
                .map(|j| ExportItem {
                    name: format!("Sym_{i}_{j}"),
                    kind: if j % 2 == 0 { ExportKind::Value } else { ExportKind::Type },
                    origin: None,
                })
                .collect();
            // Add cross-file duplicates and Type->Value upgrades to exercise the dedup hot path.
            exports.push(ExportItem {
                name: format!("Shared_{}", i % 8),
                kind: if i < 20 { ExportKind::Type } else { ExportKind::Value },
                origin: None,
            });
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
        .collect();
    // Add re-export chain index files per module group.
    for group in 0..10 {
        let rel = format!("mod_{group:02}/index.ts");
        let exports = (0..3)
            .map(|k| ExportItem { name: format!("Sym_{}_{k}", group + k * 10), kind: ExportKind::Value, origin: None })
            .collect();
        files.push(FileExports {
            abs_path: Utf8PathBuf::from(format!("/proj/src/{rel}")),
            module: Utf8PathBuf::from(format!("/proj/src/{rel}")),
            rel_path: RelativePath::new(rel),
            exports,
            internal_omitted: 0,
            own_barrel_skipped: 0,
            star_cycle_skipped: 0,
        });
    }

    let opts = GenerateOptions {
        type_format: TypeFormat::Declaration,
        extension: ResolvedExtension::None,
        header: true,
        omit: &[],
    };
    c.bench_function("generator_dedup_hot", |b| {
        b.iter(|| black_box(generate_barrel(black_box(&files), &opts)));
    });
}

fn bench_full_pipeline(c: &mut Criterion) {
    let (_dir, root) = build_synthetic_tree(235);
    let cli = CliOverrides::default();

    let warm_session = Session::new();
    let plan = warm_session.plan_project(&root, None, None, &cli).unwrap();
    drop(warm_session.generate_project(&plan, false).unwrap());

    c.bench_function("full_pipeline_warm", |b| {
        b.iter(|| {
            let plan = warm_session.plan_project(&root, None, None, &cli).unwrap();
            black_box(warm_session.generate_project(&plan, false).unwrap())
        });
    });

    c.bench_function("full_pipeline_cold", |b| {
        b.iter(|| {
            let cold_session = Session::new();
            let plan = cold_session.plan_project(&root, None, None, &cli).unwrap();
            black_box(cold_session.generate_project(&plan, false).unwrap())
        });
    });
}

fn bench_workspace_verify(c: &mut Criterion) {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    std::fs::write(root.join("pnpm-workspace.yaml"), "packages:\n  - 'packages/*'\n").unwrap();
    std::fs::write(root.join("firkin.toml"), "[defaults]\nheader = true\ncycles = \"warn\"\n").unwrap();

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
    let ws_defaults_owned = load_workspace_defaults(&root).unwrap();
    let ws_defaults = ws_defaults_owned.as_ref().map(|(p, d)| (p.as_path(), d));
    let session = Session::new();
    let cli = CliOverrides::default();
    let plans = session.plan_workspace(&discovered.projects, ws_defaults, &cli).unwrap();
    for plan in &plans {
        drop(session.generate_project(plan, false).unwrap());
    }

    c.bench_function("workspace_verify_50_projects", |b| {
        b.iter(|| {
            let plans = session.plan_workspace(&discovered.projects, ws_defaults, &cli).unwrap();
            let mut count = 0usize;
            for plan in &plans {
                count += session.verify_project(plan).unwrap().len();
            }
            black_box(count)
        });
    });
}

/// A 500-file `export *` chain planned with a cold session, so every link is walked and parsed.
fn bench_star_chain(c: &mut Criterion) {
    const LINKS: usize = 500;
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("tsconfig.json"), r#"{ "include": ["src"] }"#).unwrap();
    for i in 0..LINKS - 1 {
        std::fs::write(root.join(format!("src/c{i:04}.ts")), format!("export * from \"./c{:04}\";\n", i + 1)).unwrap();
    }
    std::fs::write(root.join(format!("src/c{:04}.ts", LINKS - 1)), "export const last = 1;\n").unwrap();
    let cli = CliOverrides::default();

    c.bench_function("star_chain_500", |b| {
        b.iter(|| {
            let session = Session::new();
            black_box(session.plan_project(&root, None, None, &cli).unwrap())
        });
    });
}

criterion_group!(
    benches,
    bench_scanner,
    bench_generator,
    bench_full_pipeline,
    bench_workspace_verify,
    bench_star_chain
);
criterion_main!(benches);
