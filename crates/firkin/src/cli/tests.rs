use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

use camino::Utf8PathBuf;
use tempfile::TempDir;

use super::init::{InitPrompter, render_init_toml, run_init_with_prompter};
use super::*;
use crate::types::{DepthMode, ResolvedExtension};

struct MockPrompter {
    selects: std::collections::VecDeque<usize>,
    multi_selects: std::collections::VecDeque<Vec<usize>>,
    confirm_val: bool,
}

impl InitPrompter for MockPrompter {
    fn select(&mut self, _prompt: &str, _items: &[String], default: usize) -> std::result::Result<usize, String> {
        Ok(self.selects.pop_front().unwrap_or(default))
    }

    fn multi_select(
        &mut self,
        _prompt: &str,
        _items: &[String],
        _defaults: &[bool],
    ) -> std::result::Result<Vec<usize>, String> {
        Ok(self.multi_selects.pop_front().unwrap_or_default())
    }

    fn confirm(&mut self, _prompt: &str, _default: bool) -> std::result::Result<bool, String> {
        Ok(self.confirm_val)
    }
}

#[test]
fn interactive_init_flow_prompts_writes_config_and_generates_barrels() {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    std::fs::create_dir_all(root.join("src/icons/payments")).unwrap();
    std::fs::create_dir_all(root.join("src/server")).unwrap();
    std::fs::write(
        root.join("package.json"),
        r#"{ "type": "module", "exports": { ".": "./dist/index.js", "./server": "./dist/server/index.js" } }"#,
    )
    .unwrap();
    std::fs::write(root.join("tsconfig.json"), "{}").unwrap();
    std::fs::write(
        root.join("tsconfig.build.json"),
        r#"{ "compilerOptions": { "outDir": "dist", "moduleResolution": "nodenext", "stripInternal": true } }"#,
    )
    .unwrap();
    std::fs::write(root.join("src/button.ts"), "export const Button = 1;\n").unwrap();
    std::fs::write(root.join("src/icons/payments/index.tsx"), "export const Pay = 1;\n").unwrap();
    std::fs::write(root.join("src/server/api.ts"), "export const Api = 1;\n").unwrap();

    // Select tsconfig.build.json (idx 0), keep only index (idx 0 -> skip server), pick directory-modules (0),
    // pick cycles=error (1), and confirm generate now (true).
    let mut prompter = MockPrompter {
        selects: std::collections::VecDeque::from([0, 0, 1]),
        multi_selects: std::collections::VecDeque::from([vec![0]]),
        confirm_val: true,
    };
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_init_with_prompter(&root, true, false, &mut prompter, &mut out, &mut err).unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(String::from_utf8(err).unwrap(), "");
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("wrote firkin.toml"));
    assert!(text.contains("wrote src/index.ts"));
    assert!(root.join("src/index.ts").exists());
    assert!(!root.join("src/server/index.ts").exists());

    let toml_text = std::fs::read_to_string(root.join("firkin.toml")).unwrap();
    assert!(toml_text.contains("tsconfig = \"tsconfig.build.json\""));
    assert!(toml_text.contains("cycles = \"error\""));
    assert!(toml_text.contains("skip = [\"server\"]"));
    assert!(toml_text.contains("depth = \"directory-modules\""));

    // Running interactive init again when firkin.toml already exists asks before overwriting; declining keeps it.
    let mut decline_prompter = MockPrompter {
        selects: std::collections::VecDeque::new(),
        multi_selects: std::collections::VecDeque::new(),
        confirm_val: false,
    };
    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let code2 = run_init_with_prompter(&root, true, false, &mut decline_prompter, &mut out2, &mut err2).unwrap();
    assert_eq!(code2, ExitCode::SUCCESS);
    assert!(String::from_utf8(out2).unwrap().contains("kept existing firkin.toml"));
    assert_eq!(std::fs::read_to_string(root.join("firkin.toml")).unwrap(), toml_text);
}

fn dummy_common(cwd: Utf8PathBuf) -> CommonArgs {
    CommonArgs {
        cwd: Some(cwd),
        workspace: false,
        root: None,
        config: None,
        tsconfig: None,
        entries: Vec::new(),
        skip: Vec::new(),
        type_format: None,
        strip_internal: false,
        no_strip_internal: false,
        specifier_extension: None,
        cycles: None,
        header: false,
        no_header: false,
        force: false,
        format: "text".to_owned(),
        verbose: false,
        quiet: false,
        limit: DEFAULT_ROW_CAP,
    }
}

#[test]
fn run_watch_with_stop_runs_initial_cycle_for_single_and_workspace_modes() {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/a.ts"), "export const A = 1;\n").unwrap();

    let stop = AtomicBool::new(true);
    let opts = WatchOptions { debounce: std::time::Duration::from_millis(10), force: false };
    let mut out = Vec::new();
    let code = run_watch_with_stop(
        &root,
        &dummy_common(root.clone()),
        &CliOverrides::default(),
        opts,
        RenderOptions::default(),
        &stop,
        &mut out,
    )
    .unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(String::from_utf8(out).unwrap().contains("wrote src/index.ts"));

    // Workspace mode (auto-detected and explicit --workspace).
    let ws_dir = TempDir::new().unwrap();
    let ws_root = Utf8PathBuf::from_path_buf(ws_dir.path().to_path_buf()).unwrap();
    std::fs::write(ws_root.join("pnpm-workspace.yaml"), "packages:\n  - 'packages/*'\n").unwrap();
    std::fs::write(ws_root.join("firkin.toml"), "[defaults]\nheader = false\n").unwrap();
    let pkg = ws_root.join("packages/alpha");
    std::fs::create_dir_all(pkg.join("src")).unwrap();
    std::fs::write(pkg.join("package.json"), r#"{"name":"alpha","main":"dist/index.js"}"#).unwrap();
    std::fs::write(pkg.join("tsconfig.json"), "{}").unwrap();
    std::fs::write(pkg.join("src/a.ts"), "export const Alpha = 1;\n").unwrap();

    let mut ws_out = Vec::new();
    let code = run_watch_with_stop(
        &ws_root,
        &dummy_common(ws_root.clone()),
        &CliOverrides::default(),
        opts,
        RenderOptions::default(),
        &stop,
        &mut ws_out,
    )
    .unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(String::from_utf8(ws_out).unwrap().contains("packages/alpha/src/index.ts"));

    let mut explicit = dummy_common(ws_root.clone());
    explicit.workspace = true;
    explicit.root = Some(ws_root.clone());
    let mut ws_out2 = Vec::new();
    let code2 = run_watch_with_stop(
        &ws_root,
        &explicit,
        &CliOverrides::default(),
        opts,
        RenderOptions::default(),
        &stop,
        &mut ws_out2,
    )
    .unwrap();
    assert_eq!(code2, ExitCode::SUCCESS);
}

#[test]
fn render_init_toml_emits_overrides_skips_and_quoted_entries() {
    let cwd = Utf8PathBuf::from("/proj");
    let entries = BTreeMap::from([
        ("index".to_owned(), cwd.join("src/index.ts")),
        ("icons/brands".to_owned(), cwd.join("src/icons/brands/index.ts")),
    ]);
    let rendered = render_init_toml(
        &cwd,
        Some(&cwd.join("tsconfig.build.json")),
        ResolvedExtension::Js,
        true,
        CyclePolicy::Error,
        &["icons/brands".to_owned()],
        &entries,
        DepthMode::DirectoryModules,
        &["index".to_owned()],
    );
    assert!(rendered.contains("tsconfig = \"tsconfig.build.json\""));
    assert!(rendered.contains("cycles = \"error\""));
    assert!(rendered.contains("skip = [\"icons/brands\"]"));
    assert!(rendered.contains("\"icons/brands\" = \"src/icons/brands/index.ts\""));
    assert!(rendered.contains("[entry.index]\ndepth = \"directory-modules\""));
    assert!(crate::config::parse_firkin_toml(Utf8Path::new("firkin.toml"), &rendered).is_ok());

    // Non-index entry with nested modules emits `[entry.<name>]` instead of hardcoding `[entry.index]`.
    let non_index = BTreeMap::from([("client/ui".to_owned(), cwd.join("src/client/index.ts"))]);
    let rendered_non_index = render_init_toml(
        &cwd,
        Some(&cwd.join("tsconfig.json")),
        ResolvedExtension::None,
        false,
        CyclePolicy::Warn,
        &[],
        &non_index,
        DepthMode::DirectoryModules,
        &["client/ui".to_owned()],
    );
    assert!(!rendered_non_index.contains("[entry.index]"));
    assert!(rendered_non_index.contains("[entry.\"client/ui\"]\ndepth = \"directory-modules\""));
    assert!(crate::config::parse_firkin_toml(Utf8Path::new("firkin.toml"), &rendered_non_index).is_ok());
}
