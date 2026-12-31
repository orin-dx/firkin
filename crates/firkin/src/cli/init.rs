//! Minimal-question interactive `firkin init` flow.

use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::process::ExitCode;

use camino::{Utf8Path, Utf8PathBuf};
use dialoguer::{Confirm, MultiSelect, Select};
use ignore::WalkBuilder;

use super::{write_block, write_line};
use crate::config::{
    DefaultsToml, PackageJsonInfo, ProjectOverrides, load_workspace_defaults, read_package_json,
    uses_package_json_entries,
};
use crate::error::{FirkinError, Result};
use crate::file_io::{atomic_write, is_tsconfig_filename, rel_display};
use crate::output::{RenderOptions, render_generate};
use crate::scanner::{DEFAULT_DENY_DIRS, compute_peer_boundaries};
use crate::session::Session;
use crate::tsconfig::{LoadedTsconfig, find_nearest_tsconfig, load_tsconfig};
use crate::types::{CyclePolicy, DepthMode, ResolvedEntry, SpecifierExtension};
use crate::workspace::{find_workspace_root, should_auto_workspace};

pub(super) trait InitPrompter {
    fn select(&mut self, prompt: &str, items: &[String], default: usize) -> std::result::Result<usize, String>;
    fn multi_select(
        &mut self,
        prompt: &str,
        items: &[String],
        defaults: &[bool],
    ) -> std::result::Result<Vec<usize>, String>;
    fn confirm(&mut self, prompt: &str, default: bool) -> std::result::Result<bool, String>;
}

struct DialoguerPrompter;

impl InitPrompter for DialoguerPrompter {
    fn select(&mut self, prompt: &str, items: &[String], default: usize) -> std::result::Result<usize, String> {
        Select::new().with_prompt(prompt).items(items).default(default).interact().map_err(|e| e.to_string())
    }

    fn multi_select(
        &mut self,
        prompt: &str,
        items: &[String],
        defaults: &[bool],
    ) -> std::result::Result<Vec<usize>, String> {
        MultiSelect::new().with_prompt(prompt).items(items).defaults(defaults).interact().map_err(|e| e.to_string())
    }

    fn confirm(&mut self, prompt: &str, default: bool) -> std::result::Result<bool, String> {
        Confirm::new().with_prompt(prompt).default(default).interact().map_err(|e| e.to_string())
    }
}

/// Runs `firkin init`, detecting project settings first and asking only judgment calls.
pub(super) fn run_init<W1: std::io::Write, W2: std::io::Write>(
    cwd: &Utf8Path,
    yes: bool,
    force: bool,
    stdout: &mut W1,
    stderr: &mut W2,
) -> Result<ExitCode> {
    let interactive = !yes && std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if !yes && !interactive {
        write_line(stderr, "error: non-interactive terminal; pass `firkin init --yes` to accept detected defaults")?;
        return Ok(ExitCode::from(2));
    }
    let mut prompter = DialoguerPrompter;
    run_init_with_prompter(cwd, interactive, force, &mut prompter, stdout, stderr)
}

fn choose_tsconfig<P: InitPrompter>(
    cwd: &Utf8Path,
    ws_defaults: Option<&DefaultsToml>,
    interactive: bool,
    prompter: &mut P,
) -> Result<Option<Utf8PathBuf>> {
    let tsconfigs = find_candidate_tsconfigs(cwd);
    let default_tsconfig = ws_defaults
        .and_then(|d| d.common.tsconfig.as_deref())
        .map(|rel| if Utf8Path::new(rel).is_absolute() { Utf8PathBuf::from(rel) } else { cwd.join(rel) })
        .filter(|p| p.is_file())
        .or_else(|| tsconfigs.iter().find(|p| p.file_name() == Some("tsconfig.build.json")).cloned())
        .or_else(|| tsconfigs.iter().find(|p| p.file_name() == Some("tsconfig.json")).cloned())
        .or_else(|| tsconfigs.first().cloned())
        .or_else(|| find_nearest_tsconfig(cwd));

    Ok(if interactive && tsconfigs.len() > 1 {
        let labels: Vec<String> = tsconfigs.iter().map(|p| rel_display(p, cwd)).collect();
        let default_idx = default_tsconfig.as_ref().and_then(|d| tsconfigs.iter().position(|p| p == d)).unwrap_or(0);
        let idx = prompter
            .select("Which tsconfig defines your published files?", &labels, default_idx)
            .map_err(|detail| FirkinError::PromptAborted { detail })?;
        tsconfigs.get(idx).cloned()
    } else {
        default_tsconfig
    })
}

fn init_specifier_extension(
    ws_defaults: Option<&DefaultsToml>,
    loaded_ts: Option<&LoadedTsconfig>,
    pkg: Option<&PackageJsonInfo>,
) -> (crate::types::ResolvedExtension, String) {
    match ws_defaults.and_then(|d| d.common.specifier_extension) {
        Some(SpecifierExtension::None) => (crate::types::ResolvedExtension::None, "workspace defaults".to_owned()),
        Some(SpecifierExtension::Js) => (crate::types::ResolvedExtension::Js, "workspace defaults".to_owned()),
        Some(SpecifierExtension::Ts) => (crate::types::ResolvedExtension::Ts, "workspace defaults".to_owned()),
        Some(SpecifierExtension::Auto) | None => loaded_ts.map_or_else(
            || (crate::types::ResolvedExtension::None, "default".to_owned()),
            |t| t.resolve_specifier_extension(pkg.and_then(|p| p.module_type.as_deref())),
        ),
    }
}

fn confirm_entries<P: InitPrompter>(
    cwd: &Utf8Path,
    discovered_entries: BTreeMap<String, Utf8PathBuf>,
    module_entries: &[String],
    interactive: bool,
    prompter: &mut P,
) -> Result<(BTreeMap<String, Utf8PathBuf>, Vec<String>)> {
    let entry_list: Vec<(String, Utf8PathBuf)> =
        discovered_entries.into_iter().filter(|(name, _)| !module_entries.contains(name)).collect();
    Ok(if interactive && entry_list.len() > 1 {
        let labels: Vec<String> = entry_list.iter().map(|(n, p)| format!("{n} -> {}", rel_display(p, cwd))).collect();
        let defaults = vec![true; labels.len()];
        let chosen = prompter
            .multi_select("Confirm barrel entries (uncheck entries managed by another tool)", &labels, &defaults)
            .map_err(|detail| FirkinError::PromptAborted { detail })?;
        let mut active = BTreeMap::new();
        let mut skipped = Vec::new();
        for (idx, (name, path)) in entry_list.into_iter().enumerate() {
            active.insert(name.clone(), path);
            if !chosen.contains(&idx) {
                skipped.push(name);
            }
        }
        (active, skipped)
    } else {
        (entry_list.into_iter().collect(), Vec::new())
    })
}

pub(super) fn run_init_with_prompter<P: InitPrompter, W1: std::io::Write, W2: std::io::Write>(
    cwd: &Utf8Path,
    interactive: bool,
    force: bool,
    prompter: &mut P,
    stdout: &mut W1,
    stderr: &mut W2,
) -> Result<ExitCode> {
    let target_toml = cwd.join("firkin.toml");
    if target_toml.exists() && !force {
        if interactive {
            let overwrite = prompter
                .confirm("firkin.toml already exists. Overwrite?", false)
                .map_err(|detail| FirkinError::PromptAborted { detail })?;
            if !overwrite {
                write_line(stdout, "kept existing firkin.toml")?;
                return Ok(ExitCode::SUCCESS);
            }
        } else {
            write_line(stderr, "error: firkin.toml already exists; pass --force to overwrite")?;
            return Ok(ExitCode::from(1));
        }
    }

    if let Some(code) = maybe_init_workspace_root(cwd, &target_toml, interactive, prompter, stdout)? {
        return Ok(code);
    }

    let ws_defaults_owned = find_workspace_root(cwd).map(|ws| load_workspace_defaults(&ws.root)).transpose()?.flatten();
    let ws_defaults = ws_defaults_owned.as_ref().map(|(_, d)| d);

    let chosen_tsconfig = choose_tsconfig(cwd, ws_defaults, interactive, prompter)?;

    let loaded_ts = match chosen_tsconfig.as_deref() {
        Some(p) => Some(load_tsconfig(p)?.0),
        None => None,
    };

    let pkg = read_package_json(
        cwd,
        loaded_ts.as_ref().and_then(|t| t.out_dir.as_deref()),
        loaded_ts.as_ref().and_then(|t| t.root_dir.as_deref()),
    )?;

    let (spec_ext, spec_reason) = init_specifier_extension(ws_defaults, loaded_ts.as_ref(), pkg.as_ref());
    let strip_internal = ws_defaults.and_then(|d| d.common.strip_internal).unwrap_or(true);
    let inherited_cycles = ws_defaults.and_then(|d| d.common.cycles).unwrap_or(CyclePolicy::Warn);

    let mut discovered_entries: BTreeMap<String, Utf8PathBuf> =
        pkg.as_ref().map_or_default(|p| p.exports_entries.clone());
    // Entries firkin already derives from package.json `exports` need no `[entries]` table.
    let entries_are_derived =
        !discovered_entries.is_empty() && uses_package_json_entries(None, ws_defaults, None, pkg.as_ref());
    // Only entries firkin derives can be published as written; a `main`-derived index is always a barrel entry.
    let module_entries: Vec<String> = if entries_are_derived {
        pkg.as_ref().map_or_default(|p| p.module_entries.iter().cloned().collect())
    } else {
        Vec::new()
    };
    if discovered_entries.is_empty() {
        discovered_entries.insert("index".to_owned(), cwd.join("src/index.ts"));
    }

    let nested_indices = count_nested_index_files_for_entries(cwd, &discovered_entries, &[]);
    print_detected_summary(
        stdout,
        cwd,
        loaded_ts.as_ref().map(|ts| ts.path.as_path()),
        spec_ext,
        &spec_reason,
        strip_internal,
        ws_defaults_owned.as_ref().map(|(p, _)| p.as_path()),
        &discovered_entries,
        &module_entries,
        nested_indices,
    )?;

    let (active_entries, skipped_entries) =
        confirm_entries(cwd, discovered_entries, &module_entries, interactive, prompter)?;

    let directory_module_entries = entries_with_nested_indices(cwd, &active_entries, &skipped_entries);

    let depth = if interactive && !directory_module_entries.is_empty() {
        let items = vec!["directory-modules (recommended)".to_owned(), "recursive".to_owned()];
        let idx = prompter
            .select("Nested index files detected. Stop at module boundaries?", &items, 0)
            .map_err(|detail| FirkinError::PromptAborted { detail })?;
        if idx == 0 { DepthMode::DirectoryModules } else { DepthMode::Recursive }
    } else if !directory_module_entries.is_empty() {
        DepthMode::DirectoryModules
    } else {
        DepthMode::Recursive
    };

    let cycles = if interactive { prompt_cycles(prompter, inherited_cycles)? } else { inherited_cycles };

    let cycles_to_emit = if cycles == inherited_cycles { None } else { Some(cycles) };

    let toml = render_init_toml(
        cwd,
        chosen_tsconfig.as_deref(),
        spec_ext,
        entries_are_derived,
        cycles_to_emit,
        &skipped_entries,
        &active_entries,
        depth,
        &directory_module_entries,
    );

    atomic_write(&target_toml, toml.as_bytes())?;
    let line_count = toml.lines().count();
    write_line(stdout, &format!("wrote firkin.toml ({line_count} lines)"))?;

    let should_generate = interactive
        && prompter.confirm("Generate barrels now?", true).map_err(|detail| FirkinError::PromptAborted { detail })?;

    if should_generate {
        generate_initial_barrels(cwd, &target_toml, ws_defaults_owned.as_ref(), stdout)?;
    }

    write_line(stdout, "help: add `firkin verify` to CI, or run `firkin explain` anytime")?;
    Ok(ExitCode::SUCCESS)
}

#[allow(clippy::too_many_arguments)]
fn print_detected_summary<W: std::io::Write>(
    stdout: &mut W,
    cwd: &Utf8Path,
    tsconfig_path: Option<&Utf8Path>,
    spec_ext: crate::types::ResolvedExtension,
    spec_reason: &str,
    strip_internal: bool,
    ws_config_path: Option<&Utf8Path>,
    discovered_entries: &BTreeMap<String, Utf8PathBuf>,
    module_entries: &[String],
    nested_indices: usize,
) -> Result<()> {
    write_line(stdout, "Detected from project:")?;
    if let Some(ts) = tsconfig_path {
        write_line(stdout, &format!("  tsconfig       {}", rel_display(ts, cwd)))?;
    } else {
        write_line(stdout, "  tsconfig       none")?;
    }
    write_line(stdout, &format!("  specifiers     {spec_ext} ({spec_reason})"))?;
    let internal = if strip_internal { "left out" } else { "kept" };
    write_line(stdout, &format!("  @internal      {internal}"))?;
    if let Some(ws_path) = ws_config_path {
        write_line(stdout, &format!("  workspace      inherits defaults from {}", rel_display(ws_path, cwd)))?;
    }
    for (name, path) in discovered_entries {
        let note = if module_entries.contains(name) { " (module, published as written)" } else { "" };
        write_line(stdout, &format!("  entry          {name} -> {}{note}", rel_display(path, cwd)))?;
    }
    if nested_indices > 0 {
        write_line(stdout, &format!("  nested index   {nested_indices} nested index.ts(x) files under entry dirs"))?;
    }
    Ok(())
}

fn prompt_cycles<P: InitPrompter>(prompter: &mut P, default: CyclePolicy) -> Result<CyclePolicy> {
    let items = vec!["warn (default)".to_owned(), "error (strict CI)".to_owned(), "off".to_owned()];
    let default_idx = match default {
        CyclePolicy::Warn => 0,
        CyclePolicy::Error => 1,
        CyclePolicy::Off => 2,
    };
    let idx = prompter
        .select("How should barrel self-imports and export * cycles be handled?", &items, default_idx)
        .map_err(|detail| FirkinError::PromptAborted { detail })?;
    Ok(match idx {
        1 => CyclePolicy::Error,
        2 => CyclePolicy::Off,
        _ => CyclePolicy::Warn,
    })
}

fn generate_initial_barrels<W: std::io::Write>(
    cwd: &Utf8Path,
    target_toml: &Utf8Path,
    ws_defaults: Option<&(Utf8PathBuf, crate::config::DefaultsToml)>,
    stdout: &mut W,
) -> Result<()> {
    let session = Session::new();
    let plan = session.plan_project(
        cwd,
        ws_defaults.map(|(p, d)| (p.as_path(), d)),
        Some(target_toml),
        &ProjectOverrides::default(),
    )?;
    let results = session.generate_project(&plan, false)?;
    let rendered =
        render_generate(&plan.project_root, &results, &plan.diagnostics, &session.stats(), RenderOptions::default())?;
    write_block(stdout, &rendered)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_init_toml(
    cwd: &Utf8Path,
    chosen_tsconfig: Option<&Utf8Path>,
    spec_ext: crate::types::ResolvedExtension,
    entries_are_derived: bool,
    cycles: Option<CyclePolicy>,
    skipped_entries: &[String],
    active_entries: &BTreeMap<String, Utf8PathBuf>,
    depth: DepthMode,
    directory_module_entries: &[String],
) -> String {
    let mut lines = vec![
        format!("# Derived from tsconfig.json: specifier_extension={spec_ext}"),
        "# Run `firkin explain` to inspect all effective settings.".to_owned(),
        String::new(),
    ];

    if let Some(ts) = chosen_tsconfig
        && ts.file_name() != Some("tsconfig.json")
    {
        lines.push(format!("tsconfig = {}", toml_string(&rel_display(ts, cwd))));
    }
    if let Some(cycles) = cycles {
        lines.push(format!("cycles = {}", toml_string(&cycles.to_string())));
    }
    if !skipped_entries.is_empty() {
        let quoted: Vec<String> = skipped_entries.iter().map(|s| toml_string(s)).collect();
        lines.push(format!("skip = [{}]", quoted.join(", ")));
    }

    let is_default_single_entry =
        active_entries.len() == 1 && active_entries.get("index").is_some_and(|p| rel_display(p, cwd) == "src/index.ts");
    if !is_default_single_entry && !entries_are_derived {
        lines.push(String::new());
        lines.push("[entries]".to_owned());
        for (name, path) in active_entries {
            let key = toml_key(name);
            lines.push(format!("{key} = {}", toml_string(&rel_display(path, cwd))));
        }
    }

    if depth == DepthMode::DirectoryModules {
        for name in directory_module_entries {
            lines.push(String::new());
            lines.push(format!("[entry.{}]", toml_key(name)));
            lines.push(format!("depth = {}", toml_string(&depth.to_string())));
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn maybe_init_workspace_root<P: InitPrompter, W: std::io::Write>(
    cwd: &Utf8Path,
    target_toml: &Utf8Path,
    interactive: bool,
    prompter: &mut P,
    stdout: &mut W,
) -> Result<Option<ExitCode>> {
    let Some(ws) = should_auto_workspace(cwd) else {
        return Ok(None);
    };
    let init_workspace = if interactive {
        prompter
            .confirm(
                &format!(
                    "Workspace root detected ({}). Write workspace root config?",
                    rel_display(&ws.marker_path, cwd)
                ),
                true,
            )
            .map_err(|detail| FirkinError::PromptAborted { detail })?
    } else {
        true
    };
    if !init_workspace {
        return Ok(None);
    }
    let toml = render_workspace_init_toml(&ws.marker_path, cwd);
    atomic_write(target_toml, toml.as_bytes())?;
    write_line(stdout, &format!("Detected workspace root ({})", rel_display(&ws.marker_path, cwd)))?;
    write_line(stdout, &format!("wrote firkin.toml ({} lines)", toml.lines().count()))?;
    write_line(stdout, "help: run `firkin --workspace` or `firkin verify --workspace`")?;
    Ok(Some(ExitCode::SUCCESS))
}

fn render_workspace_init_toml(marker_path: &Utf8Path, cwd: &Utf8Path) -> String {
    format!(
        "# Workspace root configuration (detected {}).\n\
         # Shared settings under [defaults] are inherited by every package in the workspace.\n\
         \n\
         [defaults]\n\
         cycles = \"warn\"\n",
        rel_display(marker_path, cwd),
    )
}

fn toml_string(value: &str) -> String {
    toml::Value::String(value.to_owned()).to_string()
}

fn toml_key(name: &str) -> String {
    if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') && !name.is_empty() {
        name.to_owned()
    } else {
        toml_string(name)
    }
}

fn build_resolved_entries_with_peers(
    cwd: &Utf8Path,
    entries: &BTreeMap<String, Utf8PathBuf>,
    skipped_entries: &[String],
) -> Vec<ResolvedEntry> {
    let mut resolved: Vec<ResolvedEntry> = entries
        .iter()
        .map(|(name, path)| {
            let source_dir = path.parent().filter(|p| !p.as_str().is_empty()).unwrap_or(cwd).to_owned();
            ResolvedEntry {
                name: name.clone(),
                output_path: path.clone(),
                source_dir,
                depth: DepthMode::Recursive,
                exclude_dirs: Vec::new(),
                peer_excluded_subtrees: Vec::new(),
                peer_output_paths: Vec::new(),
                skipped: skipped_entries.contains(name),
            }
        })
        .collect();
    compute_peer_boundaries(&mut resolved);
    resolved
}

fn entries_with_nested_indices(
    cwd: &Utf8Path,
    active_entries: &BTreeMap<String, Utf8PathBuf>,
    skipped_entries: &[String],
) -> Vec<String> {
    build_resolved_entries_with_peers(cwd, active_entries, skipped_entries)
        .into_iter()
        .filter(|entry| !entry.skipped && count_nested_index_files(entry) > 0)
        .map(|entry| entry.name)
        .collect()
}

fn count_nested_index_files_for_entries(
    cwd: &Utf8Path,
    entries: &BTreeMap<String, Utf8PathBuf>,
    skipped_entries: &[String],
) -> usize {
    let mut seen_dirs: Vec<Utf8PathBuf> = Vec::new();
    let mut total = 0usize;
    for entry in build_resolved_entries_with_peers(cwd, entries, skipped_entries) {
        if entry.skipped || seen_dirs.iter().any(|d| d == &entry.source_dir) {
            continue;
        }
        seen_dirs.push(entry.source_dir.clone());
        total += count_nested_index_files(&entry);
    }
    total
}

fn find_candidate_tsconfigs(cwd: &Utf8Path) -> Vec<Utf8PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(cwd) else {
        return found;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if is_tsconfig_filename(name) {
            found.push(cwd.join(name));
        }
    }
    found.sort();
    found
}

fn count_nested_index_files(entry: &ResolvedEntry) -> usize {
    if !entry.source_dir.is_dir() {
        return 0;
    }
    let peer_dirs: Vec<Utf8PathBuf> =
        entry.peer_excluded_subtrees.iter().map(|rel| entry.source_dir.join(rel.as_str())).collect();
    let mut count = 0;
    for walked in WalkBuilder::new(&entry.source_dir)
        .hidden(false)
        .git_ignore(false)
        .filter_entry(move |e| {
            if e.depth() == 0 {
                return true;
            }
            if e.file_name().to_str().is_some_and(|n| DEFAULT_DENY_DIRS.contains(&n)) {
                return false;
            }
            if e.file_type().is_some_and(|ft| ft.is_dir())
                && let Some(dir_path) = Utf8Path::from_path(e.path())
                && peer_dirs.iter().any(|peer| dir_path == peer.as_path())
            {
                return false;
            }
            true
        })
        .build()
        .flatten()
    {
        if walked.depth() <= 1 || !walked.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        if let Some(file_path) = Utf8Path::from_path(walked.path())
            && entry.peer_output_paths.iter().any(|peer| peer == file_path)
        {
            continue;
        }
        if let Some(name) = walked.file_name().to_str()
            && (name == "index.ts" || name == "index.tsx")
        {
            count += 1;
        }
    }
    count
}
