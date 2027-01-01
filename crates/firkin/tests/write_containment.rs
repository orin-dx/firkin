//! Write containment through the `firkin` binary: symlink escapes, case-only output collisions, and the
//! empty-plan guard. Each test builds its fixture in a temp directory and asserts exit code, error code, and
//! the bytes on disk.

#![cfg(feature = "cli")]
#![allow(clippy::unwrap_used)]

use std::process::{Command, Stdio};

use camino::{Utf8Path, Utf8PathBuf};
use tempfile::TempDir;

fn temp_root() -> (TempDir, Utf8PathBuf) {
    let dir = TempDir::new().unwrap();
    let canonical = std::fs::canonicalize(dir.path()).unwrap();
    (dir, Utf8PathBuf::from_path_buf(canonical).unwrap())
}

fn write(root: &Utf8Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

/// Runs the binary and returns the exit code, stdout and the parsed JSON error envelope (or `Null`).
fn run_json(args: &[&str]) -> (i32, String, serde_json::Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_firkin"))
        .stdin(Stdio::null())
        .args(args)
        .args(["--format", "json"])
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    let error = serde_json::from_str(&stderr).unwrap_or(serde_json::Value::Null);
    (output.status.code().unwrap(), String::from_utf8(output.stdout).unwrap(), error)
}

fn dir_names(dir: &Utf8Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[cfg(unix)]
#[test]
fn symlinked_src_resolving_outside_the_project_is_entry_escape_and_writes_nothing_outside() {
    let (_dir, base) = temp_root();
    let project = base.join("p1");
    write(&project, "package.json", r#"{ "name": "p1" }"#);
    write(&project, "tsconfig.json", "{}\n");
    write(&base, "outside/a.ts", "export const A = 1;\n");
    std::os::unix::fs::symlink(base.join("outside"), project.join("src")).unwrap();

    for command in ["generate", "verify", "explain"] {
        let (code, stdout, error) = run_json(&[command, "--cwd", project.as_str()]);
        assert_eq!(code, 2, "{command}: stdout={stdout} error={error}");
        assert_eq!(error["error"]["code"], "firkin::config::entry_escape", "{command}");
        assert_eq!(error["error"]["help"], "keep every entry output path inside the project root", "{command}");
        assert_eq!(
            error["error"]["message"],
            format!(
                "entry `index` path `{project}/src/index.ts` resolves to `{base}/outside/index.ts` outside project root `{project}`"
            ),
            "{command}"
        );
    }

    // A nested entry whose parent does not exist yet is refused before the directory is created.
    write(&project, "firkin.toml", "[entries]\nindex = \"src/deep/index.ts\"\n");
    let (code, _, error) = run_json(&["generate", "--cwd", project.as_str()]);
    assert_eq!(code, 2);
    assert_eq!(error["error"]["code"], "firkin::config::entry_escape");
    assert_eq!(
        error["error"]["message"],
        format!(
            "entry `index` path `{project}/src/deep/index.ts` resolves to `{base}/outside/deep/index.ts` outside project root `{project}`"
        )
    );

    assert_eq!(dir_names(&base.join("outside")), vec!["a.ts".to_owned()]);
    assert_eq!(std::fs::read_to_string(base.join("outside/a.ts")).unwrap(), "export const A = 1;\n");
}

#[cfg(unix)]
#[test]
fn dangling_symlinked_src_pointing_outside_is_entry_escape_and_creates_nothing_outside() {
    let (_dir, base) = temp_root();
    let project = base.join("p1");
    write(&project, "package.json", r#"{ "name": "p1" }"#);
    write(&project, "tsconfig.json", "{}\n");
    std::fs::create_dir_all(base.join("outside")).unwrap();
    std::os::unix::fs::symlink(base.join("outside/missing"), project.join("src")).unwrap();

    for command in ["generate", "verify", "explain"] {
        let (code, stdout, error) = run_json(&[command, "--cwd", project.as_str()]);
        assert_eq!(code, 2, "{command}: stdout={stdout} error={error}");
        assert_eq!(error["error"]["code"], "firkin::config::entry_escape", "{command}");
        assert_eq!(
            error["error"]["message"],
            format!(
                "entry `index` path `{project}/src/index.ts` resolves to `{base}/outside/missing/index.ts` outside project root `{project}`"
            ),
            "{command}"
        );
    }
    assert_eq!(dir_names(&base.join("outside")), Vec::<String>::new());
}

#[test]
fn case_only_output_paths_in_one_project_are_output_collision() {
    let (_dir, root) = temp_root();
    write(&root, "package.json", r#"{ "name": "pkg" }"#);
    write(&root, "tsconfig.json", "{}\n");
    write(&root, "firkin.toml", "[entries]\nlower = \"src/a/index.ts\"\nupper = \"src/A/index.ts\"\n");
    write(&root, "src/a/x.ts", "export const X = 1;\n");

    let (code, stdout, error) = run_json(&["generate", "--cwd", root.as_str()]);
    assert_eq!(code, 1, "stdout={stdout} error={error}");
    assert_eq!(error["error"]["code"], "firkin::workspace::output_collision");
    assert_eq!(
        error["error"]["message"],
        format!(
            "output collision at {root}/src/A/index.ts: claimed by entry `lower` in {root} and entry `upper` in {root}"
        )
    );
    assert_eq!(dir_names(&root.join("src/a")), vec!["x.ts".to_owned()]);
}

#[test]
fn case_only_output_paths_across_workspace_projects_are_output_collision() {
    let (_dir, root) = temp_root();
    write(&root, "pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n  - 'packages/a/nested'\n");
    write(&root, "packages/a/package.json", r#"{ "name": "a", "main": "dist/index.js" }"#);
    write(&root, "packages/a/tsconfig.json", "{}\n");
    write(&root, "packages/a/firkin.toml", "[entries]\nindex = \"Nested/src/index.ts\"\n");
    write(&root, "packages/a/nested/package.json", r#"{ "name": "nested", "main": "dist/index.js" }"#);
    write(&root, "packages/a/nested/tsconfig.json", "{}\n");
    write(&root, "packages/a/nested/firkin.toml", "[entries]\nindex = \"src/index.ts\"\n");
    write(&root, "packages/a/nested/src/y.ts", "export const Y = 1;\n");

    let (code, stdout, error) = run_json(&["generate", "--workspace", "--cwd", root.as_str()]);
    assert_eq!(code, 1, "stdout={stdout} error={error}");
    assert_eq!(error["error"]["code"], "firkin::workspace::output_collision");
    assert_eq!(
        error["error"]["message"],
        format!(
            "output collision at {root}/packages/a/nested/src/index.ts: claimed by entry `index` in {root}/packages/a and entry `index` in {root}/packages/a/nested"
        )
    );
    assert!(!root.join("packages/a/nested/src/index.ts").exists());
}

#[test]
fn files_only_tsconfig_refuses_to_empty_a_non_empty_barrel_without_force() {
    let (_dir, root) = temp_root();
    let barrel = "export * from \"./a\";\nexport { B } from \"./b\";\n";
    write(&root, "package.json", r#"{ "name": "pkg" }"#);
    write(&root, "tsconfig.json", r#"{ "files": ["./src/index.ts"] }"#);
    write(&root, "src/index.ts", barrel);
    write(&root, "src/a.ts", "export const A = 1;\n");
    write(&root, "src/b.ts", "export const B = 2;\n");

    let (code, stdout, error) = run_json(&["generate", "--cwd", root.as_str()]);
    assert_eq!(code, 1, "stdout={stdout} error={error}");
    assert_eq!(error["error"]["code"], "firkin::write::empty_barrel");
    assert_eq!(
        error["error"]["message"],
        format!(
            "refusing to replace {root}/src/index.ts (2 existing exports) with an empty barrel: entry `index` matched no exports"
        )
    );
    assert_eq!(std::fs::read_to_string(root.join("src/index.ts")).unwrap(), barrel);

    // `--force` is the explicit opt-in to the empty barrel.
    let (code, _, error) = run_json(&["generate", "--force", "--cwd", root.as_str()]);
    assert_eq!(code, 0, "error={error}");
    assert_eq!(std::fs::read_to_string(root.join("src/index.ts")).unwrap(), "");
}

#[test]
fn empty_plan_may_replace_a_barrel_that_has_no_exports() {
    let (_dir, root) = temp_root();
    write(&root, "package.json", r#"{ "name": "pkg" }"#);
    write(&root, "tsconfig.json", r#"{ "files": ["./src/index.ts"] }"#);
    write(&root, "src/index.ts", "// Generated by firkin. Do not edit.\nexport {};\n");

    let (code, _, error) = run_json(&["generate", "--cwd", root.as_str()]);
    assert_eq!(code, 0, "error={error}");
    assert_eq!(std::fs::read_to_string(root.join("src/index.ts")).unwrap(), "");
}
