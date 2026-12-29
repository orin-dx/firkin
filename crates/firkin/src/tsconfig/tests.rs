use std::fs;

use camino::{Utf8Path, Utf8PathBuf};
use tempfile::TempDir;

use super::{build_resolver, find_nearest_tsconfig, load_tsconfig};
use crate::error::FirkinError;
use crate::types::{DiagnosticLevel, ResolvedExtension};

fn temp_dir() -> (TempDir, Utf8PathBuf) {
    let dir = TempDir::new().unwrap();
    let path = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    (dir, path)
}

fn write(path: &Utf8Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

#[test]
fn find_nearest_tsconfig_walks_up_ancestors() {
    let (_tmp, root) = temp_dir();
    let tsconfig = root.join("tsconfig.json");
    write(&tsconfig, "{}");
    let nested = root.join("src/components/button");
    fs::create_dir_all(&nested).unwrap();

    assert_eq!(find_nearest_tsconfig(&nested), Some(tsconfig.clone()));
    assert_eq!(find_nearest_tsconfig(&root), Some(tsconfig));

    let (_empty_tmp, empty_root) = temp_dir();
    assert_eq!(find_nearest_tsconfig(&empty_root), None);
}

#[test]
fn empty_tsconfig_uses_defaults_and_excludes_out_dir_and_package_dirs() {
    let (_tmp, root) = temp_dir();
    let tsconfig = root.join("tsconfig.json");
    write(
        &tsconfig,
        r#"{
            "compilerOptions": {
                "outDir": "dist",
                "declarationDir": "types"
            }
        }"#,
    );

    let (loaded, _resolver) = load_tsconfig(&tsconfig).unwrap();
    assert_eq!(loaded.path, tsconfig);
    assert_eq!(loaded.directory, root);
    assert!(!loaded.has_files_or_include);
    assert_eq!(loaded.root_dir, Some(root.clone()));
    assert_eq!(loaded.out_dir, Some(root.join("dist")));
    assert_eq!(loaded.declaration_dir, Some(root.join("types")));

    assert!(loaded.includes_file(&root.join("src/index.ts")));
    assert!(loaded.includes_file(&root.join("index.ts")));
    assert!(loaded.includes_file(&root.join("dist-extra/keep.ts")));

    assert!(!loaded.includes_file(&root.join("dist/index.ts")));
    assert!(!loaded.includes_file(&root.join("types/index.d.ts")));
    assert!(!loaded.includes_file(&root.join("node_modules/pkg/index.ts")));
    assert!(!loaded.includes_file(&root.join("bower_components/pkg/index.ts")));
    assert!(!loaded.includes_file(&root.join("jspm_packages/pkg/index.ts")));
    assert!(!loaded.includes_file(&root.join("../outside/a.ts")));
}

#[test]
fn files_only_disables_default_include_and_beats_exclude() {
    let (_tmp, root) = temp_dir();
    let tsconfig = root.join("tsconfig.json");
    write(
        &tsconfig,
        r#"{
            "compilerOptions": { "outDir": "dist" },
            "files": ["src/keep.ts", "dist/explicit.ts"],
            "exclude": ["src/keep.ts", "dist"]
        }"#,
    );

    let (loaded, _resolver) = load_tsconfig(&tsconfig).unwrap();
    assert!(loaded.has_files_or_include);
    assert!(loaded.includes_file(&root.join("src/keep.ts")));
    assert!(loaded.includes_file(&root.join("dist/explicit.ts")));
    assert!(!loaded.includes_file(&root.join("src/other.ts")));
    assert!(!loaded.includes_file(&root.join("dist/other.ts")));
}

#[test]
fn include_and_exclude_directory_and_glob_rules() {
    let (_tmp, root) = temp_dir();
    fs::create_dir_all(root.join("src/nested")).unwrap();
    fs::create_dir_all(root.join("src/generated")).unwrap();
    let tsconfig = root.join("tsconfig.json");
    write(
        &tsconfig,
        r#"{
            "include": ["src", "scripts/*.ts"],
            "exclude": ["src/generated", "**/*.test.ts"]
        }"#,
    );

    let (loaded, _resolver) = load_tsconfig(&tsconfig).unwrap();
    assert!(loaded.has_files_or_include);
    assert!(loaded.includes_file(&root.join("src/a.ts")));
    assert!(loaded.includes_file(&root.join("src/nested/b.ts")));
    assert!(loaded.includes_file(&root.join("scripts/build.ts")));
    assert!(!loaded.includes_file(&root.join("scripts/sub/build.ts")));
    assert!(!loaded.includes_file(&root.join("src/generated/a.ts")));
    assert!(!loaded.includes_file(&root.join("src/a.test.ts")));
    assert!(!loaded.includes_file(&root.join("src/nested/b.test.ts")));
    assert!(!loaded.includes_file(&root.join("lib/a.ts")));
}

#[test]
fn explicit_empty_exclude_overrides_default_out_dir_exclusion() {
    let (_tmp, root) = temp_dir();
    let tsconfig = root.join("tsconfig.json");
    write(
        &tsconfig,
        r#"{
            "compilerOptions": { "outDir": "dist" },
            "exclude": []
        }"#,
    );

    let (loaded, _resolver) = load_tsconfig(&tsconfig).unwrap();
    assert!(loaded.includes_file(&root.join("dist/index.ts")));
    assert!(loaded.includes_file(&root.join("node_modules/pkg/index.ts")));
}

#[test]
fn single_extends_chain_inherits_and_overrides_fields() {
    let (_tmp, root) = temp_dir();
    let grandparent = root.join("tsconfig.grandparent.json");
    let base = root.join("tsconfig.base.json");
    let child = root.join("packages/app/tsconfig.json");

    write(
        &grandparent,
        r#"{
            // JSONC comment and trailing comma
            "compilerOptions": {
                "stripInternal": true,
                "moduleResolution": "nodenext",
                "module": "nodenext",
            },
            "include": ["src"],
        }"#,
    );
    write(
        &base,
        r#"{
            "extends": "./tsconfig.grandparent.json",
            "compilerOptions": {
                "allowImportingTsExtensions": true,
                "rewriteRelativeImportExtensions": true
            }
        }"#,
    );
    write(
        &child,
        r#"{
            "extends": "../../tsconfig.base.json",
            "include": ["lib"]
        }"#,
    );

    let (loaded, _resolver) = load_tsconfig(&child).unwrap();
    assert_eq!(loaded.extended_paths, vec![base, grandparent]);
    assert_eq!(loaded.strip_internal, Some(true));
    assert_eq!(loaded.module_resolution.as_deref(), Some("nodenext"));
    assert_eq!(loaded.module.as_deref(), Some("nodenext"));
    assert_eq!(loaded.allow_importing_ts_extensions, Some(true));
    assert_eq!(loaded.rewrite_relative_import_extensions, Some(true));

    // Child `include` replaces base `include` rather than merging.
    assert!(loaded.includes_file(&root.join("packages/app/lib/index.ts")));
    assert!(!loaded.includes_file(&root.join("packages/app/src/index.ts")));
    assert!(!loaded.includes_file(&root.join("src/index.ts")));
}

#[test]
fn array_extends_gives_precedence_to_later_entries() {
    let (_tmp, root) = temp_dir();
    let first = root.join("tsconfig.first.json");
    let second = root.join("tsconfig.second.json");
    let child = root.join("tsconfig.json");

    write(
        &first,
        r#"{
            "compilerOptions": {
                "stripInternal": false,
                "moduleResolution": "bundler",
                "allowImportingTsExtensions": true
            }
        }"#,
    );
    write(
        &second,
        r#"{
            "compilerOptions": {
                "stripInternal": true,
                "moduleResolution": "nodenext"
            }
        }"#,
    );
    write(
        &child,
        r#"{
            "extends": ["./tsconfig.first.json", "./tsconfig.second.json"]
        }"#,
    );

    let (loaded, _resolver) = load_tsconfig(&child).unwrap();
    assert_eq!(loaded.strip_internal, Some(true));
    assert_eq!(loaded.module_resolution.as_deref(), Some("nodenext"));
    assert_eq!(loaded.allow_importing_ts_extensions, Some(true));
}

#[test]
fn config_dir_template_resolves_against_extending_config() {
    let (_tmp, root) = temp_dir();
    let base = root.join("configs/base.json");
    let child = root.join("packages/web/tsconfig.json");

    write(
        &base,
        r#"{
            "compilerOptions": {
                "rootDir": "${configDir}/src",
                "outDir": "${configDir}/build"
            },
            "include": ["${configDir}/src"],
            "exclude": ["${configDir}/src/ignored"]
        }"#,
    );
    write(
        &child,
        r#"{
            "extends": "../../configs/base.json"
        }"#,
    );

    let (loaded, _resolver) = load_tsconfig(&child).unwrap();
    let pkg_dir = root.join("packages/web");
    assert_eq!(loaded.root_dir, Some(pkg_dir.join("src")));
    assert_eq!(loaded.out_dir, Some(pkg_dir.join("build")));
    assert!(loaded.includes_file(&pkg_dir.join("src/app.ts")));
    assert!(!loaded.includes_file(&pkg_dir.join("src/ignored/skip.ts")));
    assert!(!loaded.includes_file(&root.join("configs/src/app.ts")));
}

#[test]
fn strip_internal_null_clears_inherited_value_and_handles_bom() {
    let (_tmp, root) = temp_dir();
    let base = root.join("tsconfig.base.json");
    let child = root.join("tsconfig.json");

    write(&base, "\u{FEFF}{\"compilerOptions\": {\"stripInternal\": true}}");
    write(
        &child,
        r#"{
            "extends": "./tsconfig.base.json",
            "compilerOptions": {
                "stripInternal": null
            }
        }"#,
    );

    let (loaded, _resolver) = load_tsconfig(&child).unwrap();
    assert_eq!(loaded.strip_internal, None);
}

#[test]
fn allow_js_and_content_mappers_emit_info_diagnostics() {
    let (_tmp, root) = temp_dir();
    let tsconfig = root.join("tsconfig.json");
    write(
        &tsconfig,
        r#"{
            "compilerOptions": {
                "allowJs": true,
                "contentMappers": [".css", ".svg"]
            }
        }"#,
    );

    let (loaded, _resolver) = load_tsconfig(&tsconfig).unwrap();
    assert_eq!(loaded.allow_js, Some(true));
    assert_eq!(loaded.content_mappers, vec![".css".to_owned(), ".svg".to_owned()]);

    let codes: Vec<(DiagnosticLevel, &str)> = loaded.diagnostics.iter().map(|d| (d.level, d.code.as_str())).collect();
    assert_eq!(
        codes,
        vec![(DiagnosticLevel::Info, "tsconfig.allow-js"), (DiagnosticLevel::Info, "tsconfig.content-mappers")]
    );
}

#[test]
fn broken_extends_reports_warn_diagnostic_without_failing_root() {
    let (_tmp, root) = temp_dir();
    let tsconfig = root.join("tsconfig.json");
    write(
        &tsconfig,
        r#"{
            "extends": "./does-not-exist.json",
            "compilerOptions": { "stripInternal": true }
        }"#,
    );

    let (loaded, _resolver) = load_tsconfig(&tsconfig).unwrap();
    assert_eq!(loaded.strip_internal, Some(true));
    assert_eq!(loaded.diagnostics.len(), 1);
    assert_eq!(loaded.diagnostics[0].level, DiagnosticLevel::Warn);
    assert_eq!(loaded.diagnostics[0].code, "tsconfig.diagnostic");
}

#[test]
fn missing_root_tsconfig_returns_tsconfig_load_error() {
    let (_tmp, root) = temp_dir();
    let missing = root.join("tsconfig.json");
    let err = load_tsconfig(&missing).unwrap_err();
    assert!(matches!(err, FirkinError::TsconfigLoad { path, .. } if path == missing));
}

#[test]
fn resolve_specifier_extension_covers_module_resolution_matrix() {
    let (_tmp, root) = temp_dir();
    let load_with = |name: &str, json: &str| {
        let p = root.join(name);
        write(&p, json);
        load_tsconfig(&p).unwrap().0
    };

    let nodenext = load_with("tsconfig.nodenext.json", r#"{ "compilerOptions": { "moduleResolution": "NodeNext" } }"#);
    assert_eq!(nodenext.resolve_specifier_extension(Some("module")).0, ResolvedExtension::Js);
    assert_eq!(
        nodenext.resolve_specifier_extension(Some("commonjs")),
        (ResolvedExtension::None, r#"moduleResolution=NodeNext with package.json type="commonjs""#.to_owned())
    );
    assert_eq!(
        nodenext.resolve_specifier_extension(None),
        (ResolvedExtension::None, "moduleResolution=NodeNext with no package.json type (CommonJS)".to_owned())
    );

    let node16 = load_with("tsconfig.node16.json", r#"{ "compilerOptions": { "moduleResolution": "node16" } }"#);
    assert_eq!(node16.resolve_specifier_extension(Some("module")).0, ResolvedExtension::Js);
    assert_eq!(node16.resolve_specifier_extension(None).0, ResolvedExtension::None);

    let bundler = load_with("tsconfig.bundler.json", r#"{ "compilerOptions": { "moduleResolution": "bundler" } }"#);
    assert_eq!(bundler.resolve_specifier_extension(Some("module")).0, ResolvedExtension::None);
    assert_eq!(bundler.resolve_specifier_extension(None).0, ResolvedExtension::None);

    let legacy_node = load_with("tsconfig.node.json", r#"{ "compilerOptions": { "moduleResolution": "node10" } }"#);
    assert_eq!(legacy_node.resolve_specifier_extension(Some("module")).0, ResolvedExtension::None);

    let implied_nodenext = load_with("tsconfig.implied.json", r#"{ "compilerOptions": { "module": "nodenext" } }"#);
    assert_eq!(implied_nodenext.resolve_specifier_extension(Some("module")).0, ResolvedExtension::Js);
    assert_eq!(implied_nodenext.resolve_specifier_extension(None).0, ResolvedExtension::None);

    let default_cfg = load_with("tsconfig.default.json", r"{}");
    let (ext, reason) = default_cfg.resolve_specifier_extension(Some("module"));
    assert_eq!(ext, ResolvedExtension::None);
    assert!(reason.contains("esnext"));

    let rewrite_cfg = load_with(
        "tsconfig.rewrite.json",
        r#"{
            "compilerOptions": {
                "moduleResolution": "nodenext",
                "allowImportingTsExtensions": true,
                "rewriteRelativeImportExtensions": true
            }
        }"#,
    );
    assert_eq!(rewrite_cfg.allow_importing_ts_extensions, Some(true));
    assert_eq!(rewrite_cfg.rewrite_relative_import_extensions, Some(true));
    assert_eq!(rewrite_cfg.resolve_specifier_extension(Some("module")).0, ResolvedExtension::Js);
}

#[test]
fn build_resolver_supports_extension_alias_and_tsconfig_paths() {
    let (_tmp, root) = temp_dir();
    let tsconfig = root.join("tsconfig.json");
    write(
        &tsconfig,
        r#"{
            "compilerOptions": {
                "paths": { "@/*": ["./src/*"] }
            }
        }"#,
    );
    let target = root.join("src/utils.ts");
    write(&target, "export const x = 1;\n");

    let resolver = build_resolver(Some(&tsconfig));
    let resolved_ext = resolver.resolve(root.join("src").as_std_path(), "./utils.js").unwrap();
    assert_eq!(fs::canonicalize(resolved_ext.path()).unwrap(), fs::canonicalize(target.as_std_path()).unwrap());

    let resolved_alias = resolver.resolve(root.as_std_path(), "@/utils").unwrap();
    assert_eq!(fs::canonicalize(resolved_alias.path()).unwrap(), fs::canonicalize(target.as_std_path()).unwrap());
}

#[test]
fn include_wildcard_last_segment_matches_direct_children_only() {
    let (_tmp, root) = temp_dir();
    let app_dir = root.join("apps/[id]/{tenant}");
    let tsconfig = app_dir.join("tsconfig.json");
    write(
        &tsconfig,
        r#"{
            "include": ["packages/*", "src/generated/*", "**/.generated"],
            "exclude": ["packages/ignored/*"]
        }"#,
    );

    let (loaded, _resolver) = load_tsconfig(&tsconfig).unwrap();
    let included = |rel: &str| loaded.includes_file(&app_dir.join(rel));
    assert_eq!(
        [
            "packages/top.ts",
            "packages/core/src/index.ts",
            "src/generated/schema.ts",
            "src/generated/v1/schema.ts",
            "deep/.generated/types.ts",
            "packages/ignored/drop.ts",
        ]
        .map(included),
        [true, false, true, false, false, false]
    );
}

#[test]
fn transitive_null_clear_propagates_through_extends_array() {
    let (_tmp, root) = temp_dir();
    write(&root.join("tsconfig.first.json"), r#"{ "compilerOptions": { "stripInternal": true } }"#);
    write(&root.join("tsconfig.clear.json"), r#"{ "compilerOptions": { "stripInternal": null } }"#);
    write(&root.join("tsconfig.mid.json"), r#"{ "extends": "./tsconfig.clear.json" }"#);
    let child = root.join("tsconfig.json");
    write(&child, r#"{ "extends": ["./tsconfig.first.json", "./tsconfig.mid.json"] }"#);

    let (loaded, _resolver) = load_tsconfig(&child).unwrap();
    assert_eq!(loaded.strip_internal, None);
}

#[test]
fn invalid_extended_tsconfig_emits_diagnostic_instead_of_silently_ignoring() {
    let (_tmp, root) = temp_dir();
    write(&root.join("tsconfig.broken.json"), "{ not valid json");
    let child = root.join("tsconfig.json");
    write(&child, r#"{ "extends": "./tsconfig.broken.json" }"#);

    let (loaded, _resolver) = load_tsconfig(&child).unwrap();
    assert!(
        loaded.diagnostics.iter().any(|d| d.level == DiagnosticLevel::Warn && d.code == "tsconfig.diagnostic"),
        "expected tsconfig.diagnostic warning for broken extended config, got: {:?}",
        loaded.diagnostics
    );
}

#[cfg(unix)]
#[test]
fn symlinked_extends_array_resolves_precedence() {
    use std::os::unix::fs::symlink;

    let (_tmp, root) = temp_dir();
    let real_second = root.join("shared/second.json");
    write(&root.join("tsconfig.first.json"), r#"{ "compilerOptions": { "stripInternal": false } }"#);
    write(&real_second, r#"{ "compilerOptions": { "stripInternal": true } }"#);
    symlink(&real_second, root.join("tsconfig.link.json")).unwrap();

    let child = root.join("tsconfig.json");
    write(&child, r#"{ "extends": ["./tsconfig.first.json", "./tsconfig.link.json"] }"#);

    let (loaded, _resolver) = load_tsconfig(&child).unwrap();
    assert_eq!(loaded.strip_internal, Some(true));
}

#[test]
fn node18_and_node20_resolve_js_extensions_under_esm() {
    let (_tmp, root) = temp_dir();
    for mr in ["node18", "Node20"] {
        let p = root.join(format!("tsconfig.{mr}.json"));
        write(&p, &format!(r#"{{ "compilerOptions": {{ "moduleResolution": "{mr}" }} }}"#));
        let (loaded, _) = load_tsconfig(&p).unwrap();
        assert_eq!(loaded.resolve_specifier_extension(Some("module")).0, ResolvedExtension::Js);
        assert_eq!(loaded.resolve_specifier_extension(None).0, ResolvedExtension::None);
    }
    for m in ["node18", "node20"] {
        let p = root.join(format!("tsconfig.mod-{m}.json"));
        write(&p, &format!(r#"{{ "compilerOptions": {{ "module": "{m}" }} }}"#));
        let (loaded, _) = load_tsconfig(&p).unwrap();
        assert_eq!(loaded.resolve_specifier_extension(Some("module")).0, ResolvedExtension::Js);
        assert_eq!(loaded.resolve_specifier_extension(Some("commonjs")).0, ResolvedExtension::None);
    }
}

#[test]
fn captures_referenced_tsconfig_paths() {
    let (_tmp, root) = temp_dir();
    let ref_cfg = root.join("packages/shared/tsconfig.json");
    write(&ref_cfg, r#"{ "compilerOptions": { "composite": true } }"#);
    let root_cfg = root.join("tsconfig.json");
    write(&root_cfg, r#"{ "references": [{ "path": "./packages/shared" }] }"#);

    let (loaded, _resolver) = load_tsconfig(&root_cfg).unwrap();
    let canonical_refs: Vec<Utf8PathBuf> =
        loaded.referenced_paths.iter().map(|p| crate::file_io::canonicalize_best_effort(p)).collect();
    assert_eq!(canonical_refs, vec![crate::file_io::canonicalize_best_effort(&ref_cfg)]);
}

#[test]
fn case_insensitive_filesystem_matches_mixed_case_files_and_globs() {
    let (_tmp, root) = temp_dir();
    let probe = root.join("probe");
    write(&probe, "");
    let fs_is_case_insensitive = root.join("PROBE").exists();

    let tsconfig = root.join("tsconfig.json");
    write(
        &tsconfig,
        r#"{
            "compilerOptions": { "outDir": "Dist" },
            "files": ["lib/Explicit.ts"],
            "include": ["src/**/*", "Dist/**/*", "dist/**/*"]
        }"#,
    );
    let (loaded, _resolver) = load_tsconfig(&tsconfig).unwrap();
    assert_eq!(loaded.case_insensitive, fs_is_case_insensitive);

    let included = |rel: &str| loaded.includes_file(&root.join(rel));
    let candidates =
        ["src/App.ts", "SRC/App.ts", "lib/Explicit.ts", "LIB/explicit.ts", "Dist/out.ts", "dist/out.ts"].map(included);
    if fs_is_case_insensitive {
        assert_eq!(candidates, [true, true, true, true, false, false]);
    } else {
        assert_eq!(candidates, [true, false, true, false, false, true]);
    }
}

#[test]
fn array_extends_resolves_extensionless_relative_entries() {
    let (_tmp, root) = temp_dir();
    write(&root.join("tsconfig.first.json"), r#"{ "compilerOptions": { "stripInternal": false } }"#);
    write(&root.join("tsconfig.second.json"), r#"{ "compilerOptions": { "stripInternal": true } }"#);
    let child = root.join("tsconfig.json");
    write(&child, r#"{ "extends": ["./tsconfig.first", "./tsconfig.second"] }"#);

    let (loaded, _resolver) = load_tsconfig(&child).unwrap();
    assert_eq!(loaded.strip_internal, Some(true));
}

#[test]
fn build_resolver_matches_types_condition_in_package_self_reference() {
    let (_tmp, root) = temp_dir();
    write(&root.join("package.json"), r#"{ "name": "@org/lib", "exports": { ".": { "types": "./src/index.ts" } } }"#);
    let target = root.join("src/index.ts");
    write(&target, "export const x = 1;\n");

    let resolver = build_resolver(None);
    let self_ref = resolver.resolve(root.join("src").as_std_path(), "@org/lib").unwrap();
    assert_eq!(fs::canonicalize(self_ref.path()).unwrap(), fs::canonicalize(target.as_std_path()).unwrap());
}

#[cfg(unix)]
#[test]
fn symlinked_project_dir_maps_parent_relative_include_to_logical_paths() {
    use std::os::unix::fs::symlink;

    let (_tmp, root) = temp_dir();
    let real = root.join("real");
    write(&real.join("app/tsconfig.json"), r#"{ "include": ["src", "../shared"] }"#);
    write(&real.join("shared/util.ts"), "export const u = 1;\n");
    symlink(&real, root.join("link")).unwrap();

    let logical = root.join("link");
    let canonical = Utf8PathBuf::from_path_buf(fs::canonicalize(&real).unwrap()).unwrap();
    let (loaded, _resolver) = load_tsconfig(&logical.join("app/tsconfig.json")).unwrap();
    assert_eq!(
        [
            logical.join("app/src/a.ts"),
            logical.join("shared/util.ts"),
            canonical.join("shared/util.ts"),
            logical.join("other/x.ts"),
        ]
        .map(|p| loaded.includes_file(&p)),
        [true, true, true, false]
    );
}
