//! Precedence resolution of project settings across CLI, `firkin.toml`, workspace defaults and tsconfig.

use camino::{Utf8Path, Utf8PathBuf};

use super::entries::resolve_entries;
use super::firkin_toml::{CommonSettingsToml, DefaultsToml, FirkinToml};
use super::package_json::{PackageJsonInfo, read_nearest_package_type};
use super::{ProjectOverrides, ScopedOverrides};
use crate::error::Result;
use crate::tsconfig::LoadedTsconfig;
use crate::types::{
    CyclePolicy, DEFAULT_EXCLUDE, ProjectSettings, Provenanced, ResolvedExtension, SpecifierExtension, TypeFormat,
    ValueSource,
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
    let layers = file_layers(project_toml, workspace_defaults);
    // Each key is read the same way from the overrides and from every file layer.
    macro_rules! setting {
        ($key:ident) => {
            pick(overrides.$key.as_ref(), overrides, &layers, |common| common.$key.as_ref())
        };
    }
    let type_format = resolved_or(setting!(type_format), TypeFormat::Declaration);
    // tsconfig `stripInternal` only controls `.d.ts` emit; the `@internal` tag itself states the export is not public.
    let strip_internal = resolved_or(setting!(strip_internal), true);
    let specifier_extension = resolve_specifier_extension(
        project_root,
        resolved_or(setting!(specifier_extension), SpecifierExtension::Auto),
        tsconfig,
        pkg_json,
    );
    let cycles = resolved_or(setting!(cycles), CyclePolicy::Warn);
    let header = resolved_or(setting!(header), true);
    let default_exclude = DEFAULT_EXCLUDE.iter().map(|pattern| (*pattern).to_owned()).collect();
    let exclude = resolved_or(setting!(exclude), default_exclude);
    let omit = resolved_or(setting!(omit), Vec::new());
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
        header,
        exclude,
        omit,
        entries,
        enabled: resolve_enabled(overrides, project_toml),
    })
}

/// One `firkin.toml` layer of shared settings, and the provenance its values carry.
struct Layer<'a> {
    path: &'a Utf8Path,
    common: &'a CommonSettingsToml,
    source: fn(Utf8PathBuf) -> ValueSource,
}

/// The file layers a project reads, highest precedence first: the project file, the files it reaches through
/// `extends` from the last back to the base, then workspace `[defaults]`.
fn file_layers<'a>(
    project_toml: Option<(&'a Utf8Path, &'a FirkinToml)>,
    workspace_defaults: Option<(&'a Utf8Path, &'a DefaultsToml)>,
) -> Vec<Layer<'a>> {
    let mut layers = Vec::new();
    if let Some((path, cfg)) = project_toml {
        layers.push(Layer { path, common: &cfg.common, source: ValueSource::ProjectConfig });
        layers.extend(cfg.extended.iter().rev().map(|ext| Layer {
            path: &ext.path,
            common: &ext.common,
            source: ValueSource::ExtendedConfig,
        }));
    }
    if let Some((path, defaults)) = workspace_defaults {
        layers.push(Layer { path, common: &defaults.common, source: ValueSource::WorkspaceDefaults });
    }
    layers
}

/// The override when one is set, else the value of the highest layer that sets the key. Each key is taken whole from
/// one place, so a list replaces every list below it.
fn pick<'a, T: ?Sized>(
    overridden: Option<&'a T>,
    overrides: &ProjectOverrides,
    layers: &[Layer<'a>],
    get: impl Fn(&'a CommonSettingsToml) -> Option<&'a T>,
) -> Option<Provenanced<&'a T>> {
    if let Some(value) = overridden {
        return Some(Provenanced::new(value, overrides.source.value_source()));
    }
    layers
        .iter()
        .find_map(|layer| get(layer.common).map(|value| Provenanced::new(value, (layer.source)(layer.path.to_owned()))))
}

fn resolved_or<T: Clone>(picked: Option<Provenanced<&T>>, default: T) -> Provenanced<T> {
    picked.map_or_else(
        || Provenanced::new(default, ValueSource::Default),
        |p| Provenanced::new(p.value.clone(), p.source),
    )
}

/// Returns the `tsconfig` path as written in the most specific layer that sets one. `None` means the nearest
/// `tsconfig.json` applies.
pub(crate) fn configured_tsconfig<'a>(
    overrides: &'a ProjectOverrides,
    project_toml: Option<(&'a Utf8Path, &'a FirkinToml)>,
    workspace_defaults: Option<(&'a Utf8Path, &'a DefaultsToml)>,
) -> Option<Provenanced<&'a str>> {
    pick(overrides.tsconfig.as_deref(), overrides, &file_layers(project_toml, workspace_defaults), |c| {
        c.tsconfig.as_deref()
    })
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

fn resolve_specifier_extension(
    project_root: &Utf8Path,
    configured: Provenanced<SpecifierExtension>,
    tsconfig: Option<&LoadedTsconfig>,
    pkg_json: Option<&PackageJsonInfo>,
) -> Provenanced<ResolvedExtension> {
    let Provenanced { value: configured, source } = configured;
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
