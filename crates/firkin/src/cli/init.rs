//! Minimal-question interactive `firkin init` flow.

use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::process::ExitCode;

use camino::{Utf8Path, Utf8PathBuf};
use dialoguer::{Confirm, MultiSelect, Select};
use ignore::WalkBuilder;

use super::write_line;
use crate::config::{CliOverrides, load_workspace_defaults, read_package_json};
use crate::error::{FirkinError, Result};
use crate::file_io::{atomic_write, rel_display};
use crate::scanner::DEFAULT_DENY_DIRS;
use crate::session::Session;
use crate::tsconfig::{find_nearest_tsconfig, load_tsconfig};
use crate::types::{CyclePolicy, DepthMode};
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
                .map_err(|detail| FirkinError::InvalidConfig { path: target_toml.clone(), detail })?;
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

    let tsconfigs = find_candidate_tsconfigs(cwd);
    let default_tsconfig = tsconfigs
        .iter()
        .find(|p| p.file_name() == Some("tsconfig.build.json"))
        .or_else(|| tsconfigs.iter().find(|p| p.file_name() == Some("tsconfig.json")))
        .or_else(|| tsconfigs.first())
        .cloned()
        .or_else(|| find_nearest_tsconfig(cwd));

    let chosen_tsconfig = if interactive && tsconfigs.len() > 1 {
        let labels: Vec<String> = tsconfigs.iter().map(|p| rel_str(p, cwd)).collect();
        let default_idx = default_tsconfig.as_ref().and_then(|d| tsconfigs.iter().position(|p| p == d)).unwrap_or(0);
        let idx = prompter
            .select("Which tsconfig defines your published files?", &labels, default_idx)
            .map_err(|detail| FirkinError::InvalidConfig { path: cwd.join("firkin.toml"), detail })?;
        tsconfigs.get(idx).cloned()
    } else {
        default_tsconfig
    };

    let loaded_ts = match chosen_tsconfig.as_deref() {
        Some(p) => Some(load_tsconfig(p)?.0),
        None => None,
    };

    let pkg = read_package_json(
        cwd,
        loaded_ts.as_ref().and_then(|t| t.out_dir.as_deref()),
        loaded_ts.as_ref().and_then(|t| t.root_dir.as_deref()),
    )?;

    let (spec_ext, spec_reason) = loaded_ts.as_ref().map_or_else(
        || (crate::types::ResolvedExtension::None, "default".to_owned()),
        |t| t.resolve_specifier_extension(pkg.as_ref().and_then(|p| p.module_type.as_deref())),
    );
    let strip_internal = loaded_ts.as_ref().and_then(|t| t.strip_internal).unwrap_or(false);

    let mut discovered_entries: BTreeMap<String, Utf8PathBuf> =
        pkg.as_ref().map_or_default(|p| p.exports_entries.clone());
    if discovered_entries.is_empty() {
        discovered_entries.insert("index".to_owned(), cwd.join("src/index.ts"));
    }

    let nested_indices = count_nested_index_files_for_entries(cwd, &discovered_entries, &[]);

    write_line(stdout, "Detected from project:")?;
    if let Some(ts) = &loaded_ts {
        write_line(stdout, &format!("  tsconfig       {}", rel_str(&ts.path, cwd)))?;
    } else {
        write_line(stdout, "  tsconfig       none")?;
    }
    write_line(stdout, &format!("  specifiers     {spec_ext} ({spec_reason})"))?;
    write_line(stdout, &format!("  stripInternal  {strip_internal}"))?;
    for (name, path) in &discovered_entries {
        write_line(stdout, &format!("  entry          {name} -> {}", rel_str(path, cwd)))?;
    }
    if nested_indices > 0 {
        write_line(stdout, &format!("  nested index   {nested_indices} nested index.ts(x) files under entry dirs"))?;
    }

    let entry_list: Vec<(String, Utf8PathBuf)> = discovered_entries.into_iter().collect();
    let (active_entries, skipped_entries) = if interactive && entry_list.len() > 1 {
        let labels: Vec<String> = entry_list.iter().map(|(n, p)| format!("{n} -> {}", rel_str(p, cwd))).collect();
        let defaults = vec![true; labels.len()];
        let chosen = prompter
            .multi_select("Confirm barrel entries (uncheck entries managed by another tool)", &labels, &defaults)
            .map_err(|detail| FirkinError::InvalidConfig { path: cwd.join("firkin.toml"), detail })?;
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
    };

    let directory_module_entries = entries_with_nested_indices(cwd, &active_entries, &skipped_entries);

    let depth = if interactive && !directory_module_entries.is_empty() {
        let items = vec!["directory-modules (recommended)".to_owned(), "recursive".to_owned()];
        let idx = prompter
            .select("Nested index files detected. Stop at module boundaries?", &items, 0)
            .map_err(|detail| FirkinError::InvalidConfig { path: cwd.join("firkin.toml"), detail })?;
        if idx == 0 { DepthMode::DirectoryModules } else { DepthMode::Recursive }
    } else if !directory_module_entries.is_empty() {
        DepthMode::DirectoryModules
    } else {
        DepthMode::Recursive
    };

    let cycles = if interactive {
        let items = vec!["warn (default)".to_owned(), "error (strict CI)".to_owned(), "off".to_owned()];
        let idx = prompter
            .select("How should barrel self-imports and export * cycles be handled?", &items, 0)
            .map_err(|detail| FirkinError::InvalidConfig { path: cwd.join("firkin.toml"), detail })?;
        match idx {
            1 => CyclePolicy::Error,
            2 => CyclePolicy::Off,
            _ => CyclePolicy::Warn,
        }
    } else {
        CyclePolicy::Warn
    };

    let toml = render_init_toml(
        cwd,
        chosen_tsconfig.as_deref(),
        spec_ext,
        strip_internal,
        cycles,
        &skipped_entries,
        &active_entries,
        depth,
        &directory_module_entries,
    );

    atomic_write(&target_toml, toml.as_bytes())?;
    let line_count = toml.lines().count();
    write_line(stdout, &format!("wrote firkin.toml ({line_count} lines)"))?;

    let should_generate = if interactive {
        prompter
            .confirm("Generate barrels now?", true)
            .map_err(|detail| FirkinError::InvalidConfig { path: target_toml.clone(), detail })?
    } else {
        false
    };

    if should_generate {
        generate_initial_barrels(cwd, &target_toml, stdout)?;
    }

    write_line(stdout, "help: add `firkin verify` to CI, or run `firkin explain` anytime")?;
    Ok(ExitCode::SUCCESS)
}

fn generate_initial_barrels<W: std::io::Write>(cwd: &Utf8Path, target_toml: &Utf8Path, stdout: &mut W) -> Result<()> {
    let session = Session::new();
    let ws_defaults = find_workspace_root(cwd).map(|ws| load_workspace_defaults(&ws.root)).transpose()?.flatten();
    let plan = session.plan_project(
        cwd,
        ws_defaults.as_ref().map(|(p, d)| (p.as_path(), d)),
        Some(target_toml),
        &CliOverrides::default(),
    )?;
    let results = session.generate_project(&plan, false)?;
    for r in &results {
        let verb = if r.changed { "wrote" } else { "unchanged" };
        write_line(
            stdout,
            &format!("{verb} {} ({} exports)", rel_display(&r.file, &plan.project_root), r.export_count),
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_init_toml(
    cwd: &Utf8Path,
    chosen_tsconfig: Option<&Utf8Path>,
    spec_ext: crate::types::ResolvedExtension,
    strip_internal: bool,
    cycles: CyclePolicy,
    skipped_entries: &[String],
    active_entries: &BTreeMap<String, Utf8PathBuf>,
    depth: DepthMode,
    directory_module_entries: &[String],
) -> String {
    let mut lines = vec![
        format!("# Derived from tsconfig.json: specifier_extension={spec_ext}, strip_internal={strip_internal}"),
        "# Run `firkin explain` to inspect all effective settings.".to_owned(),
        String::new(),
    ];

    if let Some(ts) = chosen_tsconfig
        && ts.file_name() != Some("tsconfig.json")
    {
        lines.push(format!("tsconfig = \"{}\"", rel_str(ts, cwd)));
    }
    if cycles != CyclePolicy::Warn {
        lines.push(format!("cycles = \"{cycles}\""));
    }
    if !skipped_entries.is_empty() {
        let quoted: Vec<String> = skipped_entries.iter().map(|s| format!("\"{s}\"")).collect();
        lines.push(format!("skip = [{}]", quoted.join(", ")));
    }

    let is_default_single_entry =
        active_entries.len() == 1 && active_entries.get("index").is_some_and(|p| rel_str(p, cwd) == "src/index.ts");
    if !is_default_single_entry {
        lines.push(String::new());
        lines.push("[entries]".to_owned());
        for (name, path) in active_entries {
            let key = toml_key(name);
            lines.push(format!("{key} = \"{}\"", rel_str(path, cwd)));
        }
    }

    if depth == DepthMode::DirectoryModules {
        for name in directory_module_entries {
            lines.push(String::new());
            lines.push(format!("[entry.{}]", toml_key(name)));
            lines.push("depth = \"directory-modules\"".to_owned());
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
            .map_err(|detail| FirkinError::InvalidConfig { path: target_toml.to_owned(), detail })?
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
         [workspace]\n\
         entries = \"config\"\n\
         \n\
         [defaults]\n\
         cycles = \"warn\"\n",
        rel_display(marker_path, cwd),
    )
}

fn toml_key(name: &str) -> String {
    if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') && !name.is_empty() {
        name.to_owned()
    } else {
        format!("\"{name}\"")
    }
}

fn entries_with_nested_indices(
    cwd: &Utf8Path,
    active_entries: &BTreeMap<String, Utf8PathBuf>,
    skipped_entries: &[String],
) -> Vec<String> {
    active_entries
        .iter()
        .filter(|(name, _)| !skipped_entries.contains(name))
        .filter(|(name, path)| {
            let src_dir = path.parent().unwrap_or(cwd);
            let (peer_dirs, peer_files) = peer_exclusions_for_entry(cwd, name, src_dir, active_entries);
            count_nested_index_files(src_dir, &peer_dirs, &peer_files) > 0
        })
        .map(|(name, _)| name.clone())
        .collect()
}

fn count_nested_index_files_for_entries(
    cwd: &Utf8Path,
    entries: &BTreeMap<String, Utf8PathBuf>,
    skipped_entries: &[String],
) -> usize {
    let mut seen_dirs: Vec<Utf8PathBuf> = Vec::new();
    let mut total = 0usize;
    for (name, path) in entries {
        if skipped_entries.contains(name) {
            continue;
        }
        let src_dir = path.parent().unwrap_or(cwd);
        if seen_dirs.iter().any(|d| d == src_dir) {
            continue;
        }
        seen_dirs.push(src_dir.to_owned());
        let (peer_dirs, peer_files) = peer_exclusions_for_entry(cwd, name, src_dir, entries);
        total += count_nested_index_files(src_dir, &peer_dirs, &peer_files);
    }
    total
}

fn peer_exclusions_for_entry<'a>(
    cwd: &'a Utf8Path,
    entry_name: &str,
    src_dir: &Utf8Path,
    all_entries: &'a BTreeMap<String, Utf8PathBuf>,
) -> (Vec<&'a Utf8Path>, Vec<&'a Utf8Path>) {
    let mut peer_dirs = Vec::new();
    let mut peer_files = Vec::new();
    for (other_name, other_path) in all_entries {
        if other_name == entry_name {
            continue;
        }
        let other_dir = other_path.parent().unwrap_or(cwd);
        if other_dir != src_dir && other_dir.starts_with(src_dir) {
            peer_dirs.push(other_dir);
        }
        peer_files.push(other_path.as_path());
    }
    (peer_dirs, peer_files)
}

fn rel_str(path: &Utf8Path, base: &Utf8Path) -> String {
    rel_display(path, base)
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
        let candidate = cwd.join(name);
        if name.starts_with("tsconfig") && candidate.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json")) {
            found.push(candidate);
        }
    }
    found.sort();
    found
}

fn count_nested_index_files(src_dir: &Utf8Path, peer_dirs: &[&Utf8Path], peer_files: &[&Utf8Path]) -> usize {
    if !src_dir.is_dir() {
        return 0;
    }
    let owned_peer_dirs: Vec<Utf8PathBuf> = peer_dirs.iter().map(|p| (*p).to_owned()).collect();
    let mut count = 0;
    for entry in WalkBuilder::new(src_dir)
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
                && owned_peer_dirs.iter().any(|peer| dir_path == peer.as_path())
            {
                return false;
            }
            true
        })
        .build()
        .flatten()
    {
        if entry.depth() <= 1 || !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        if let Some(file_path) = Utf8Path::from_path(entry.path())
            && peer_files.contains(&file_path)
        {
            continue;
        }
        if let Some(name) = entry.file_name().to_str()
            && (name == "index.ts" || name == "index.tsx")
        {
            count += 1;
        }
    }
    count
}
