//! Relative import specifier extension style derived from `module`, `moduleResolution` and the package type.

use super::LoadedTsconfig;
use crate::types::ResolvedExtension;

fn describe_package_type(package_type: Option<&str>) -> String {
    package_type
        .map_or_else(|| "no package.json type (CommonJS)".to_owned(), |kind| format!("package.json type=\"{kind}\""))
}

impl LoadedTsconfig {
    /// Derives the relative specifier extension style and a human-readable provenance reason.
    ///
    /// `package_type` is the `"type"` field from the nearest `package.json`, if any.
    ///
    /// # Examples
    /// ```no_run
    /// # use camino::Utf8Path;
    /// # use firkin::tsconfig::load_tsconfig;
    /// let (config, _) = load_tsconfig(Utf8Path::new("/project/tsconfig.json"))?;
    /// let (_ext, _reason) = config.resolve_specifier_extension(Some("module"));
    /// # Ok::<(), firkin::FirkinError>(())
    /// ```
    pub fn resolve_specifier_extension(&self, package_type: Option<&str>) -> (ResolvedExtension, String) {
        let is_esm = package_type == Some("module");

        if let Some(mr) = &self.module_resolution {
            match mr.to_ascii_lowercase().as_str() {
                "node16" | "node18" | "node20" | "nodenext" => {
                    if is_esm {
                        (ResolvedExtension::Js, format!("moduleResolution={mr} with package.json type=\"module\""))
                    } else {
                        let pkg = describe_package_type(package_type);
                        (ResolvedExtension::None, format!("moduleResolution={mr} with {pkg}"))
                    }
                }
                "bundler" | "node" | "node10" | "classic" => {
                    (ResolvedExtension::None, format!("moduleResolution={mr} allows extensionless specifiers"))
                }
                other => {
                    (ResolvedExtension::None, format!("moduleResolution={other} defaults to extensionless specifiers"))
                }
            }
        } else if let Some(module) = &self.module {
            match module.to_ascii_lowercase().as_str() {
                "node16" | "node18" | "node20" | "nodenext" => {
                    if is_esm {
                        (
                            ResolvedExtension::Js,
                            format!(
                                "module={module} (implies moduleResolution={module}) with package.json type=\"module\""
                            ),
                        )
                    } else {
                        let pkg = describe_package_type(package_type);
                        (ResolvedExtension::None, format!("module={module} with {pkg}"))
                    }
                }
                other => (
                    ResolvedExtension::None,
                    format!("module={other} with unset moduleResolution allows extensionless specifiers"),
                ),
            }
        } else {
            (
                ResolvedExtension::None,
                "moduleResolution unset (defaults to esnext, extensionless specifiers)".to_owned(),
            )
        }
    }
}
