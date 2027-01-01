//! Dependency discovery through the real WESL resolver, including synthesized passes.
use super::*;
use falx_runtime::foundation::binary::{blake3_256, hex_encode};
use std::cell::RefCell;
use wesl::{error::ResolveError, resolver::Resolver};

pub struct ShaderInput {
    pub(super) manifest_text: String,
    pub(super) header: ShaderHeaderV2,
    pub uid: AssetUid,
    pub(super) source_path: String,
    pub(super) wesl_text: String,
}

impl ShaderInput {
    pub fn fingerprint(&self) -> String {
        hex_encode(&blake3_256(
            &[
                blake3_256(self.manifest_text.as_bytes()),
                blake3_256(self.wesl_text.as_bytes()),
            ]
            .concat(),
        ))
    }
}

/// Surface shaders use the falx package. Explicit system passes also allow absolute
/// engine imports. Keep their different shadowing rules when tracking dependencies.
pub struct ShaderModules {
    surface: VirtualResolver<'static>,
    explicit: VirtualResolver<'static>,
    hashes: BTreeMap<String, String>,
}

impl ShaderModules {
    pub fn new(
        root: &Path,
        sources: &ProjectSources,
    ) -> std::result::Result<Self, ShaderCompileDiagnostic> {
        let mut surface = VirtualResolver::new();
        let mut explicit = VirtualResolver::new();
        mount_dir_wesl(
            &root.join(crate::ENGINE_SHADER_DIR),
            PathOrigin::Package("falx".into()),
            &mut surface,
        )
        .map_err(|e| ShaderCompileDiagnostic::new(crate::ENGINE_SHADER_DIR, 1, 1, e.to_string()))?;
        for (path, text) in surface.modules() {
            explicit.add_module(path.clone(), Cow::Owned(text.to_owned()));
            explicit.add_module(
                ModulePath::new(PathOrigin::Absolute, path.components.clone()),
                Cow::Owned(text.to_owned()),
            );
        }
        for (path, bytes) in sources {
            let (Some(stem), Ok(text)) = (path.strip_suffix(".wesl"), std::str::from_utf8(bytes))
            else {
                continue;
            };
            let mount = |origin, name: &str| {
                ModulePath::new(origin, name.split('/').map(str::to_owned).collect())
            };
            explicit.add_module(
                mount(PathOrigin::Absolute, stem),
                Cow::Owned(text.to_owned()),
            );
            let path = match stem.strip_prefix("engine/") {
                Some(rel) => mount(PathOrigin::Package("falx".into()), rel),
                None => mount(PathOrigin::Absolute, stem),
            };
            surface.add_module(path, Cow::Owned(text.to_owned()));
        }
        // Generate and mount virtual `falx::globals` module from optional `settings/shader_globals.toml`
        // (empty placeholder when absent so shaders importing `falx::globals` still resolve).
        let globals_cfg = if let Some(bytes) =
            sources.get(falx_runtime::environment::SHADER_GLOBALS_PATH)
        {
            let text = std::str::from_utf8(bytes).map_err(|e| {
                ShaderCompileDiagnostic::new(
                    falx_runtime::environment::SHADER_GLOBALS_PATH,
                    1,
                    1,
                    format!("invalid UTF-8: {e}"),
                )
            })?;
            let cfg: falx_runtime::environment::ShaderGlobalsConfig =
                toml::from_str(text).map_err(|e| {
                    ShaderCompileDiagnostic::new(
                        falx_runtime::environment::SHADER_GLOBALS_PATH,
                        1,
                        1,
                        format!("invalid shader_globals.toml: {e}"),
                    )
                    .with_source_snippet(text)
                })?;
            cfg.validate().map_err(|e| {
                ShaderCompileDiagnostic::new(
                    falx_runtime::environment::SHADER_GLOBALS_PATH,
                    1,
                    1,
                    e.0,
                )
                .with_source_snippet(text)
            })?;
            cfg
        } else {
            falx_runtime::environment::ShaderGlobalsConfig::default()
        };
        let globals_wesl = globals_cfg.generate_wesl_module();
        let globals_pkg_path = ModulePath::new(PathOrigin::Package("falx".into()), vec!["globals".into()]);
        surface.add_module(globals_pkg_path.clone(), Cow::Owned(globals_wesl.clone()));
        explicit.add_module(globals_pkg_path, Cow::Owned(globals_wesl.clone()));
        explicit.add_module(
            ModulePath::new(PathOrigin::Absolute, vec!["globals".into()]),
            Cow::Owned(globals_wesl),
        );
        let mut hashes = BTreeMap::new();
        for (is_surface, modules) in [(true, &surface), (false, &explicit)] {
            for (path, text) in modules.modules() {
                hashes.insert(
                    module_key(is_surface, path),
                    hex_encode(&blake3_256(text.as_bytes())),
                );
            }
        }
        Ok(Self {
            surface,
            explicit,
            hashes,
        })
    }

    pub fn hash(&self, key: &str) -> Option<&String> {
        self.hashes.get(key)
    }

    pub(super) fn resolver<'a>(
        &'a self,
        surface: bool,
        imports: &'a RefCell<BTreeSet<String>>,
    ) -> TrackingResolver<'a> {
        TrackingResolver {
            surface,
            external: if surface {
                &self.surface
            } else {
                &self.explicit
            },
            generated: VirtualResolver::new(),
            imports,
        }
    }
}

fn module_key(surface: bool, path: &ModulePath) -> String {
    format!("{surface}:{path:?}")
}

pub(super) struct TrackingResolver<'a> {
    surface: bool,
    external: &'a VirtualResolver<'static>,
    generated: VirtualResolver<'static>,
    imports: &'a RefCell<BTreeSet<String>>,
}

impl TrackingResolver<'_> {
    pub(super) fn add_module(&mut self, path: ModulePath, text: Cow<'static, str>) {
        self.generated.add_module(path, text);
    }
}

impl Resolver for TrackingResolver<'_> {
    fn resolve_source<'a>(
        &'a self,
        path: &ModulePath,
    ) -> std::result::Result<Cow<'a, str>, ResolveError> {
        if let Ok(text) = self.generated.get_module(path) {
            return Ok(Cow::Borrowed(text));
        }
        let text = self.external.resolve_source(path)?;
        self.imports
            .borrow_mut()
            .insert(module_key(self.surface, path));
        Ok(text)
    }
}
