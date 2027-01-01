use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use camino::Utf8PathBuf;
use tempfile::TempDir;

use super::init::{InitPrompter, render_init_toml, run_init_with_prompter};
use super::watch::run_watch_with_stop;
use super::*;
use crate::types::{CyclePolicy, DepthMode, ResolvedExtension};

struct MockPrompter {
    selects: VecDeque<std::result::Result<usize, String>>,
    multi_selects: VecDeque<std::result::Result<Vec<usize>, String>>,
    confirms: VecDeque<std::result::Result<bool, String>>,
}

impl MockPrompter {
    fn from_ok(selects: Vec<usize>, multi_selects: Vec<Vec<usize>>, confirms: Vec<bool>) -> Self {
        Self {
            selects: selects.into_iter().map(Ok).collect(),
            multi_selects: multi_selects.into_iter().map(Ok).collect(),
            confirms: confirms.into_iter().map(Ok).collect(),
        }
    }
}

impl InitPrompter for MockPrompter {
    fn select(&mut self, _prompt: &str, _items: &[String], default: usize) -> std::result::Result<usize, String> {
        self.selects.pop_front().unwrap_or(Ok(default))
    }

    fn multi_select(
        &mut self,
        _prompt: &str,
        _items: &[String],
        _defaults: &[bool],
    ) -> std::result::Result<Vec<usize>, String> {
        self.multi_selects.pop_front().unwrap_or_else(|| Ok(Vec::new()))
    }

    fn confirm(&mut self, _prompt: &str, default: bool) -> std::result::Result<bool, String> {
        self.confirms.pop_front().unwrap_or(Ok(default))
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
    let mut prompter = MockPrompter::from_ok(vec![0, 0, 1], vec![vec![0]], vec![true]);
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
    let mut decline_prompter = MockPrompter::from_ok(vec![], vec![], vec![false]);
    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let code2 = run_init_with_prompter(&root, true, false, &mut decline_prompter, &mut out2, &mut err2).unwrap();
    assert_eq!(code2, ExitCode::SUCCESS);
    assert!(String::from_utf8(out2).unwrap().contains("kept existing firkin.toml"));
    assert_eq!(std::fs::read_to_string(root.join("firkin.toml")).unwrap(), toml_text);
}

#[test]
fn interactive_init_prompt_abort_and_declining_workspace_root_init() {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    std::fs::write(root.join("pnpm-workspace.yaml"), "packages:\n  - 'packages/*'\n").unwrap();

    // Prompt abort maps to `FirkinError::PromptAborted` (exit code 1), never `InvalidConfig`.
    let mut abort_prompter = MockPrompter {
        selects: VecDeque::new(),
        multi_selects: VecDeque::new(),
        confirms: VecDeque::from([Err("interrupted by Ctrl+C".to_owned())]),
    };
    let mut out = Vec::new();
    let mut err = Vec::new();
    let aborted = run_init_with_prompter(&root, true, false, &mut abort_prompter, &mut out, &mut err).unwrap_err();
    assert!(matches!(aborted, FirkinError::PromptAborted { .. }));
    assert_eq!(aborted.code(), "firkin::init::aborted");
    assert_eq!(aborted.exit_code(), 1);

    // Declining workspace root config falls through to normal project init.
    let mut decline_ws = MockPrompter::from_ok(vec![0], vec![], vec![false, false]);
    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let code = run_init_with_prompter(&root, true, false, &mut decline_ws, &mut out2, &mut err2).unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
    let toml_text = std::fs::read_to_string(root.join("firkin.toml")).unwrap();
    assert!(!toml_text.contains("[workspace]"));
    assert!(toml_text.contains("Derived from tsconfig.json"));
}

#[test]
fn init_reads_workspace_defaults_during_detection() {
    let dir = TempDir::new().unwrap();
    let ws_root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    std::fs::write(ws_root.join("pnpm-workspace.yaml"), "packages:\n  - 'packages/*'\n").unwrap();
    std::fs::write(
        ws_root.join("firkin.toml"),
        "[defaults]\nstrip_internal = false\nspecifier_extension = \"js\"\ncycles = \"error\"\n",
    )
    .unwrap();
    let pkg = ws_root.join("packages/ui");
    std::fs::create_dir_all(pkg.join("src")).unwrap();
    std::fs::write(pkg.join("tsconfig.json"), "{}\n").unwrap();
    std::fs::write(pkg.join("src/a.ts"), "export const A = 1;\n").unwrap();

    let mut prompter = MockPrompter::from_ok(vec![], vec![], vec![]);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_init_with_prompter(&pkg, false, false, &mut prompter, &mut out, &mut err).unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("specifiers     js (workspace defaults)"));
    assert!(text.contains("@internal      kept"));
    assert!(text.contains("inherits defaults from"));

    // Cycles matches workspace default (`error`) so init does not redundantly write `cycles = "error"`.
    let toml = std::fs::read_to_string(pkg.join("firkin.toml")).unwrap();
    assert!(!toml.contains("cycles ="));
}

fn dummy_pipeline(cwd: Utf8PathBuf) -> PipelineArgs {
    PipelineArgs { cwd: Some(cwd), ..PipelineArgs::default() }
}

struct BrokenPipeWriter;

impl io::Write for BrokenPipeWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"))
    }
}

#[test]
fn run_watch_with_stop_runs_initial_cycle_for_single_workspace_and_stops_on_broken_pipe() {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/a.ts"), "export const A = 1;\n").unwrap();

    let stop = AtomicBool::new(true);
    let opts = WatchOptions { debounce: std::time::Duration::from_millis(10), force: false };
    let overrides = ProjectOverrides::default();
    let target = target_from_pipeline(&root, &dummy_pipeline(root.clone()), &overrides).unwrap();
    let mut out = Vec::new();
    let code =
        run_watch_with_stop(target.clone(), &overrides, opts, RenderOptions::default(), &stop, &mut out).unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(String::from_utf8(out).unwrap().contains("wrote src/index.ts"));

    // BrokenPipe on stdout flips `stop` immediately so watch exits cleanly instead of spinning.
    let broken_stop = AtomicBool::new(false);
    let mut broken_writer = BrokenPipeWriter;
    let broken_code =
        run_watch_with_stop(target, &overrides, opts, RenderOptions::default(), &broken_stop, &mut broken_writer)
            .unwrap();
    assert_eq!(broken_code, ExitCode::SUCCESS);
    assert!(broken_stop.load(Ordering::Relaxed));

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

    let ws_target = target_from_pipeline(&ws_root, &dummy_pipeline(ws_root.clone()), &overrides).unwrap();
    let mut ws_out = Vec::new();
    let code = run_watch_with_stop(ws_target, &overrides, opts, RenderOptions::default(), &stop, &mut ws_out).unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(String::from_utf8(ws_out).unwrap().contains("packages/alpha/src/index.ts"));

    let mut explicit = dummy_pipeline(ws_root.clone());
    explicit.workspace = true;
    explicit.root = Some(ws_root.clone());
    let explicit_target = target_from_pipeline(&ws_root, &explicit, &overrides).unwrap();
    let mut ws_out2 = Vec::new();
    let code2 =
        run_watch_with_stop(explicit_target, &overrides, opts, RenderOptions::default(), &stop, &mut ws_out2).unwrap();
    assert_eq!(code2, ExitCode::SUCCESS);
}

#[test]
fn render_init_toml_emits_overrides_skips_and_properly_escaped_entries() {
    let cwd = Utf8PathBuf::from("/proj");
    let entries = BTreeMap::from([
        ("index".to_owned(), cwd.join("src/index.ts")),
        ("icons/brands".to_owned(), cwd.join("src/icons/brands/index.ts")),
        ("weird\"name".to_owned(), cwd.join("src/weird\"dir/index.ts")),
    ]);
    let rendered = render_init_toml(
        &cwd,
        Some(&cwd.join("tsconfig.build.json")),
        ResolvedExtension::Js,
        false,
        Some(CyclePolicy::Error),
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
    let parsed = crate::config::parse_firkin_toml(Utf8Path::new("firkin.toml"), &rendered).unwrap();
    let Some(crate::config::EntriesToml::Map(map)) = parsed.entries else {
        panic!("expected entries map");
    };
    assert_eq!(map.get("weird\"name").map(String::as_str), Some("src/weird\"dir/index.ts"));

    let non_index = BTreeMap::from([("client/ui".to_owned(), cwd.join("src/client/index.ts"))]);
    let rendered_non_index = render_init_toml(
        &cwd,
        Some(&cwd.join("tsconfig.json")),
        ResolvedExtension::None,
        false,
        None,
        &[],
        &non_index,
        DepthMode::DirectoryModules,
        &["client/ui".to_owned()],
    );
    assert!(!rendered_non_index.contains("[entry.index]"));
    assert!(rendered_non_index.contains("[entry.\"client/ui\"]\ndepth = \"directory-modules\""));
    assert!(crate::config::parse_firkin_toml(Utf8Path::new("firkin.toml"), &rendered_non_index).is_ok());

    // Explicit `Some(CyclePolicy::Warn)` (e.g. overriding workspace `cycles = "error"`) must be emitted.
    let explicit_warn = render_init_toml(
        &cwd,
        Some(&cwd.join("tsconfig.json")),
        ResolvedExtension::None,
        false,
        Some(CyclePolicy::Warn),
        &[],
        &non_index,
        DepthMode::Recursive,
        &[],
    );
    assert!(explicit_warn.contains("cycles = \"warn\""));

    // Entries firkin derives from package.json `exports` are not repeated as an `[entries]` table.
    let derived = render_init_toml(
        &cwd,
        Some(&cwd.join("tsconfig.json")),
        ResolvedExtension::None,
        true,
        None,
        &[],
        &entries,
        DepthMode::Recursive,
        &[],
    );
    assert_eq!(
        derived,
        "# Derived from tsconfig.json: specifier_extension=none\n# Run `firkin explain` to inspect all effective settings.\n\n"
    );
}

#[test]
fn is_broken_pipe_matches_only_a_broken_pipe_io_error() {
    let io_err = |kind: io::ErrorKind| {
        FirkinError::Io(crate::file_io::FileIoError::new(
            crate::file_io::FileIoOp::Write,
            "stdout",
            io::Error::from(kind),
        ))
    };
    assert!(is_broken_pipe(&io_err(io::ErrorKind::BrokenPipe)));
    assert!(!is_broken_pipe(&io_err(io::ErrorKind::PermissionDenied)));
    assert!(!is_broken_pipe(&FirkinError::Usage { message: "bad".to_owned() }));
}

/// Accepts every default and records each prompt it was shown.
#[derive(Default)]
struct RecordingPrompter {
    prompts: Vec<String>,
}

impl InitPrompter for RecordingPrompter {
    fn select(&mut self, prompt: &str, _items: &[String], default: usize) -> std::result::Result<usize, String> {
        self.prompts.push(prompt.to_owned());
        Ok(default)
    }

    fn multi_select(
        &mut self,
        prompt: &str,
        _items: &[String],
        defaults: &[bool],
    ) -> std::result::Result<Vec<usize>, String> {
        self.prompts.push(prompt.to_owned());
        Ok(defaults.iter().enumerate().filter(|(_, on)| **on).map(|(idx, _)| idx).collect())
    }

    fn confirm(&mut self, prompt: &str, default: bool) -> std::result::Result<bool, String> {
        self.prompts.push(prompt.to_owned());
        Ok(default)
    }
}

fn init_fixture(tsconfigs: &[&str]) -> (TempDir, Utf8PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    for name in tsconfigs {
        std::fs::write(root.join(name), "{}").unwrap();
    }
    std::fs::write(root.join("src/a.ts"), "export const A = 1;\n").unwrap();
    (dir, root)
}

#[test]
fn interactive_init_skips_the_tsconfig_prompt_when_only_one_exists() {
    let (_dir, root) = init_fixture(&["tsconfig.json"]);
    let mut prompter = RecordingPrompter::default();
    let code = run_init_with_prompter(&root, true, false, &mut prompter, &mut Vec::new(), &mut Vec::new()).unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(
        prompter.prompts,
        vec!["How should barrel self-imports and export * cycles be handled?", "Generate barrels now?"]
    );
}

#[test]
fn interactive_init_preselects_the_build_tsconfig_among_several() {
    let (_dir, root) = init_fixture(&["tsconfig.json", "tsconfig.build.json"]);
    let mut prompter = RecordingPrompter::default();
    let code = run_init_with_prompter(&root, true, false, &mut prompter, &mut Vec::new(), &mut Vec::new()).unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(prompter.prompts[0], "Which tsconfig defines your published files?");
    let toml_text = std::fs::read_to_string(root.join("firkin.toml")).unwrap();
    assert_eq!(
        toml_text.lines().find(|line| line.starts_with("tsconfig =")),
        Some("tsconfig = \"tsconfig.build.json\"")
    );
}

#[test]
fn init_yes_accepts_detected_defaults_without_a_terminal_or_nested_index_line() {
    let (_dir, root) = init_fixture(&["tsconfig.json"]);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = super::init::run_init(&root, true, false, &mut out, &mut err).unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(String::from_utf8(err).unwrap(), "");
    assert_eq!(
        String::from_utf8(out).unwrap(),
        concat!(
            "Detected from project:\n",
            "  tsconfig       tsconfig.json\n",
            "  specifiers     none (moduleResolution unset (defaults to esnext, extensionless specifiers))\n",
            "  @internal      left out\n",
            "  entry          index -> src/index.ts\n",
            "wrote firkin.toml (3 lines)\n",
            "help: add `firkin verify` to CI, or run `firkin explain` anytime\n",
        )
    );
}

#[test]
fn interactive_init_records_cycles_off_when_chosen() {
    let (_dir, root) = init_fixture(&["tsconfig.json"]);
    let mut prompter = MockPrompter::from_ok(vec![2], vec![], vec![false]);
    let code = run_init_with_prompter(&root, true, false, &mut prompter, &mut Vec::new(), &mut Vec::new()).unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
    let toml_text = std::fs::read_to_string(root.join("firkin.toml")).unwrap();
    assert_eq!(toml_text.lines().find(|line| line.starts_with("cycles =")), Some("cycles = \"off\""));
}

#[test]
fn render_init_toml_leaves_bare_keys_with_underscores_and_dashes_unquoted() {
    let cwd = Utf8PathBuf::from("/proj");
    let entries = BTreeMap::from([
        ("my_entry".to_owned(), cwd.join("src/my_entry.ts")),
        ("my-entry".to_owned(), cwd.join("src/my-entry.ts")),
    ]);
    let rendered = render_init_toml(
        &cwd,
        Some(&cwd.join("tsconfig.json")),
        ResolvedExtension::None,
        false,
        None,
        &[],
        &entries,
        DepthMode::Recursive,
        &[],
    );
    let entry_lines: Vec<&str> = rendered.lines().filter(|line| line.contains("= \"src/my")).collect();
    assert_eq!(entry_lines, vec!["my-entry = \"src/my-entry.ts\"", "my_entry = \"src/my_entry.ts\""]);
}

struct FlushBrokenPipeWriter;

impl io::Write for FlushBrokenPipeWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"))
    }
}

#[test]
fn run_watch_with_stop_stops_when_only_the_flush_hits_a_broken_pipe() {
    let dir = TempDir::new().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/a.ts"), "export const A = 1;\n").unwrap();

    let stop = AtomicBool::new(false);
    let opts = WatchOptions { debounce: std::time::Duration::from_millis(10), force: false };
    let overrides = ProjectOverrides::default();
    let target = target_from_pipeline(&root, &dummy_pipeline(root.clone()), &overrides).unwrap();
    let code =
        run_watch_with_stop(target, &overrides, opts, RenderOptions::default(), &stop, &mut FlushBrokenPipeWriter)
            .unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(stop.load(Ordering::Relaxed));
}
