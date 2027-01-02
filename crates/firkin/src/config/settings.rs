//! Precedence resolution of project settings across CLI, `firkin.toml`, workspace defaults and tsconfig.

use camino::{Utf8Path, Utf8PathBuf};

use super::entries::resolve_entries;
use super::firkin_toml::{DefaultsToml, FirkinToml};
use super::package_json::{PackageJsonInfo, read_nearest_package_type};
use super::{ProjectOverrides, ScopedOverrides};
use crate::error::Result;
use crate::tsconfig::LoadedTsconfig;
use crate::types::{
    CyclePolicy, DEFAULT_EXCLUDE, FollowPolicy, ProjectSettings, Provenanced, ResolvedExtension, SpecifierExtension,
    TypeFormat, ValueSource,
};

/// Resolves effective [`ProjectSettings`] with full provenance across overrides, project config,
/// workspace defaults, `tsconfig.json`, `package.json`, and built-in defaults.
#[cfg(any(test, feature = "internals"))]
pub fn resolve_project_settings(
    project_root: &Utf8Path,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
    tsconfig: Option<&LoadedTsconfig>,
    pkg_json: Option<&PackageJsonInfo>,
    overrides: &ProjectOverrides,
) -> Result<ProjectSettings> {
    resolve_project_settings_scoped(
        project_root,
        project_toml,
        workspace_defaults,
        tsconfig,
        pkg_json,
        ScopedOverrides { overrides, skip_scope: super::SkipScope::Project },
    )
}

/// [`resolve_project_settings`] with the scope in which override `skip` names are checked.
pub(crate) fn resolve_project_settings_scoped(
    project_root: &Utf8Path,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
    tsconfig: Option<&LoadedTsconfig>,
    pkg_json: Option<&PackageJsonInfo>,
    scoped: ScopedOverrides<'_>,
) -> Result<ProjectSettings> {
    let ScopedOverrides { overrides, skip_scope } = scoped;
    let type_format = resolve_type_format(overrides, project_toml, workspace_defaults);
    let strip_internal = resolve_strip_internal(overrides, project_toml, workspace_defaults);
    let specifier_extension =
        resolve_specifier_extension(project_root, overrides, project_toml, workspace_defaults, tsconfig, pkg_json);
    let cycles = resolve_cycles(overrides, project_toml, workspace_defaults);
    let follow = resolve_follow(project_toml, workspace_defaults);
    let header = resolve_header(overrides, project_toml, workspace_defaults);
    let exclude = resolve_exclude(overrides, project_toml, workspace_defaults);
    let omit = resolve_omit(overrides, project_toml, workspace_defaults);
    let entries = resolve_entries(project_root, project_toml, workspace_defaults, pkg_json, overrides, skip_scope)?;

    Ok(ProjectSettings {
        project_root: project_root.to_owned(),
        tsconfig_path: Provenanced::new(
            tsconfig.map(|ts| ts.path.clone()),
            configured_tsconfig(overrides, project_toml, workspace_defaults)
                .map_or(ValueSource::Default, |configured| configured.source),
        ),
        tsconfig_extends: tsconfig.map_or_else(Vec::new, |ts| ts.extended_paths.clone()),
        type_format,
        strip_internal,
        specifier_extension,
        cycles,
        follow,
        header,
        exclude,
        omit,
        entries,
        enabled: resolve_enabled(overrides, project_toml),
    })
}

/// Returns the `tsconfig` path as written in the most specific layer that sets one. `None` means the nearest
/// `tsconfig.json` applies.
pub(crate) fn configured_tsconfig<'a>(
    overrides: &'a ProjectOverrides,
    project_toml: Option<(&Utf8Path, &'a FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &'a DefaultsToml)>,
) -> Option<Provenanced<&'a str>> {
    if let Some(value) = overrides.tsconfig.as_deref() {
        return Some(Provenanced::new(value, overrides.source.value_source()));
    }
    if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.common.tsconfig.as_deref()
    {
        return Some(Provenanced::new(value, ValueSource::ProjectConfig(path.to_owned())));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.common.tsconfig.as_deref()
    {
        return Some(Provenanced::new(value, ValueSource::WorkspaceDefaults(path.to_owned())));
    }
    None
}

/// Resolves the configured `tsconfig` against `project_root`: an absolute path is kept, a relative one joined.
pub(crate) fn join_configured_tsconfig(project_root: &Utf8Path, configured: &str) -> Utf8PathBuf {
    let path = Utf8Path::new(configured);
    if path.is_absolute() { path.to_path_buf() } else { project_root.join(path) }
}

fn resolve_enabled(overrides: &ProjectOverrides, project_toml: Option<(&Utf8Path, &FirkinToml)>) -> Provenanced<bool> {
    if let Some(value) = overrides.enabled {
        return Provenanced::new(value, overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.enabled
    {
        return Provenanced::new(value, ValueSource::ProjectConfig(path.to_owned()));
    }
    Provenanced::new(true, ValueSource::Default)
}

fn resolve_type_format(
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<TypeFormat> {
    if let Some(value) = overrides.type_format {
        return Provenanced::new(value, overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.common.type_format
    {
        return Provenanced::new(value, ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.common.type_format
    {
        return Provenanced::new(value, ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    Provenanced::new(TypeFormat::Declaration, ValueSource::Default)
}

fn resolve_strip_internal(
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<bool> {
    if let Some(value) = overrides.strip_internal {
        return Provenanced::new(value, overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.common.strip_internal
    {
        return Provenanced::new(value, ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.common.strip_internal
    {
        return Provenanced::new(value, ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    // tsconfig `stripInternal` only controls `.d.ts` emit; the `@internal` tag itself states the export is not public.
    Provenanced::new(true, ValueSource::Default)
}

fn resolve_specifier_extension(
    project_root: &Utf8Path,
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
    tsconfig: Option<&LoadedTsconfig>,
    pkg_json: Option<&PackageJsonInfo>,
) -> Provenanced<ResolvedExtension> {
    let (configured, source) = if let Some(value) = overrides.specifier_extension {
        (value, overrides.source.value_source())
    } else if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.common.specifier_extension
    {
        (value, ValueSource::ProjectConfig(path.to_owned()))
    } else if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.common.specifier_extension
    {
        (value, ValueSource::WorkspaceDefaults(path.to_owned()))
    } else {
        (SpecifierExtension::Auto, ValueSource::Default)
    };

    match configured {
        SpecifierExtension::None => Provenanced::new(ResolvedExtension::None, source),
        SpecifierExtension::Js => Provenanced::new(ResolvedExtension::Js, source),
        SpecifierExtension::Ts => Provenanced::new(ResolvedExtension::Ts, source),
        SpecifierExtension::Auto => {
            let ancestor_pkg_type = if pkg_json.is_none() { read_nearest_package_type(project_root) } else { None };
            let pkg_type = pkg_json.map_or(ancestor_pkg_type.as_deref(), |pkg| pkg.module_type.as_deref());
            match tsconfig {
                Some(ts) => {
                    let (ext, detail) = ts.resolve_specifier_extension(pkg_type);
                    Provenanced::new(ext, ValueSource::Tsconfig(detail))
                }
                None => Provenanced::new(ResolvedExtension::None, ValueSource::Default),
            }
        }
    }
}

fn resolve_cycles(
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<CyclePolicy> {
    if let Some(value) = overrides.cycles {
        return Provenanced::new(value, overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.common.cycles
    {
        return Provenanced::new(value, ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.common.cycles
    {
        return Provenanced::new(value, ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    Provenanced::new(CyclePolicy::Warn, ValueSource::Default)
}

/// `follow` is a file setting only; no CLI flag or plugin option sets it.
fn resolve_follow(
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<FollowPolicy> {
    if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.common.follow
    {
        return Provenanced::new(value, ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.common.follow
    {
        return Provenanced::new(value, ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    Provenanced::new(FollowPolicy::Never, ValueSource::Default)
}

fn resolve_header(
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<bool> {
    if let Some(value) = overrides.header {
        return Provenanced::new(value, overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(value) = cfg.common.header
    {
        return Provenanced::new(value, ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(value) = defaults.common.header
    {
        return Provenanced::new(value, ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    Provenanced::new(true, ValueSource::Default)
}

fn resolve_exclude(
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<Vec<String>> {
    if let Some(list) = &overrides.exclude {
        return Provenanced::new(list.clone(), overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(list) = &cfg.common.exclude
    {
        return Provenanced::new(list.clone(), ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(list) = &defaults.common.exclude
    {
        return Provenanced::new(list.clone(), ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    Provenanced::new(DEFAULT_EXCLUDE.iter().map(|pattern| (*pattern).to_owned()).collect(), ValueSource::Default)
}

fn resolve_omit(
    overrides: &ProjectOverrides,
    project_toml: Option<(&Utf8Path, &FirkinToml)>,
    workspace_defaults: Option<(&Utf8Path, &DefaultsToml)>,
) -> Provenanced<Vec<String>> {
    if let Some(list) = &overrides.omit {
        return Provenanced::new(list.clone(), overrides.source.value_source());
    }
    if let Some((path, cfg)) = project_toml
        && let Some(list) = &cfg.common.omit
    {
        return Provenanced::new(list.clone(), ValueSource::ProjectConfig(path.to_owned()));
    }
    if let Some((path, defaults)) = workspace_defaults
        && let Some(list) = &defaults.common.omit
    {
        return Provenanced::new(list.clone(), ValueSource::WorkspaceDefaults(path.to_owned()));
    }
    Provenanced::new(Vec::new(), ValueSource::Default)
}
