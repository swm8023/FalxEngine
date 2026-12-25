use super::super::ENGINE_SHADER_DIR;
use super::Sources;
use crate::Result;
use falx_runtime::fileloader::shader::ShaderDependency;
use std::{borrow::Cow, fs, path::Path};
use wesl::{
    CompileOptions, Compiler,
    resolver::VirtualResolver,
    syntax::{ModulePath, PathOrigin},
};

const MAX_SHADER_BYTES: usize = 4 * 1024 * 1024;

pub(super) fn normalize(path: &str) -> Result<String> {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(format!("shader path escapes its root: {path}").into());
                }
            }
            part if part.contains(['\\', ':', '\0']) => {
                return Err(format!("invalid shader path: {path}").into());
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Err(format!("empty shader path: {path}").into());
    }
    Ok(parts.join("/"))
}

pub(super) fn resolve(parent: &str, path: &str) -> Result<String> {
    if let Some(absolute) = path.strip_prefix('/') {
        return normalize(absolute);
    }
    let dir = parent.rsplit_once('/').map_or("", |(dir, _)| dir);
    let resolved = normalize(&format!("{dir}/{path}"))?;
    if parent.starts_with("engine/") && !resolved.starts_with("engine/") {
        return Err(format!("{parent}: shader path escapes the engine root: {path}").into());
    }
    Ok(resolved)
}

pub(super) fn read_source(root: &Path, sources: &Sources, path: &str) -> Result<String> {
    if let Some(relative) = path.strip_prefix("engine/") {
        let direct = root.join(ENGINE_SHADER_DIR).join(relative);
        if direct.is_file() {
            return fs::read_to_string(&direct)
                .map_err(|error| format!("{}: {error}", direct.display()).into());
        }
        for bucket in ["surface", "system", "internal", "include"] {
            let candidate = root.join(ENGINE_SHADER_DIR).join(bucket).join(relative);
            if candidate.is_file() {
                return fs::read_to_string(&candidate)
                    .map_err(|error| format!("{}: {error}", candidate.display()).into());
            }
        }
        return fs::read_to_string(&direct)
            .map_err(|error| format!("{}: {error}", direct.display()).into());
    }
    let bytes = sources
        .get(path)
        .ok_or_else(|| format!("missing project shader source {path}"))?;
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|error| format!("{path}: {error}").into())
}

fn module_path(path: &str, origin: PathOrigin) -> Result<ModulePath> {
    let stem = path
        .strip_suffix(".wesl")
        .ok_or_else(|| format!("{path}: shader source must use .wesl"))?;
    let components = if stem == "package" {
        Vec::new()
    } else {
        stem.split('/').map(str::to_owned).collect()
    };
    Ok(ModulePath::new(origin, components))
}

fn mount_engine(root: &Path, origin: PathOrigin, sources: &mut VirtualResolver<'_>) -> Result<()> {
    let folder = root.join(ENGINE_SHADER_DIR);
    if !folder.try_exists()? {
        return Ok(());
    }
    let mut pending = vec![folder.clone()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "wesl") {
                let relative = path
                    .strip_prefix(&folder)?
                    .to_str()
                    .ok_or("non UTF-8 shader path")?;
                let relative = relative.replace('\\', "/");
                let text = fs::read_to_string(&path)?;
                check_size(&relative, &text)?;
                if let Some(inc_rel) = relative.strip_prefix("include/") {
                    sources.add_module(module_path(inc_rel, origin.clone())?, Cow::Owned(text.clone()));
                }
                sources.add_module(module_path(&relative, origin.clone())?, Cow::Owned(text));
            }
        }
    }
    Ok(())
}

fn check_size(path: &str, text: &str) -> Result<()> {
    if text.len() > MAX_SHADER_BYTES {
        return Err(format!("{path}: shader source exceeds 4 MiB").into());
    }
    Ok(())
}

pub(super) struct LinkedShader {
    path: String,
    pub(super) text: String,
    pub(super) dependencies: Vec<ShaderDependency>,
}

impl LinkedShader {
    pub(super) fn load(root: &Path, sources: &Sources, path: &str) -> Result<Self> {
        let engine_entry = path.strip_prefix("engine/");
        let main = module_path(engine_entry.unwrap_or(path), PathOrigin::Absolute)?;
        let mut resolver = VirtualResolver::new();
        if engine_entry.is_some() {
            mount_engine(root, PathOrigin::Absolute, &mut resolver)?;
            mount_engine(root, PathOrigin::Package("falx".into()), &mut resolver)?;
        } else {
            for (path, bytes) in sources.iter().filter(|(path, _)| path.ends_with(".wesl")) {
                let text =
                    std::str::from_utf8(bytes).map_err(|error| format!("{path}: {error}"))?;
                check_size(path, text)?;
                resolver.add_module(
                    module_path(path, PathOrigin::Absolute)?,
                    Cow::Borrowed(text),
                );
            }
            mount_engine(root, PathOrigin::Package("falx".into()), &mut resolver)?;
        }
        let options = CompileOptions {
            // Shader descriptions refer to entry-module declarations by name.
            keep_main: true,
            ..Default::default()
        };
        let mut linked = Compiler::new_with_resolver(options, &resolver)
            .compile_module(&main)
            .map_err(|error| format!("{path}: {error}"))?;
        // Imported WESL modules can arrive in different orders across builds. Normalize
        // before generating WGSL or native code so unchanged shaders keep their digest.
        linked.syntax.sort_declarations();
        let text = linked.to_string();
        check_size(path, &text)?;
        let mut dependencies = Vec::new();
        for module in linked.modules {
            let prefix = if engine_entry.is_some() || module.path.origin.is_package() {
                "engine/"
            } else {
                ""
            };
            let stem = if module.path.components.is_empty() {
                "package".into()
            } else {
                module.path.components.join("/")
            };
            let shader_path = format!("{prefix}{stem}.wesl");
            let source = resolver.get_module(&module.path)?;
            dependencies.push(ShaderDependency::new(&shader_path, source.as_bytes()));
        }
        dependencies.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Self {
            path: path.into(),
            text,
            dependencies,
        })
    }

    pub(super) fn validate(&self) -> Result<(naga::Module, naga::valid::ModuleInfo)> {
        let module = naga::front::wgsl::parse_str(&self.text).map_err(|error| {
            format!(
                "{} (linked WGSL): {}",
                self.path,
                error.emit_to_string(&self.text)
            )
        })?;
        let info = validator().validate(&module).map_err(|error| {
            format!(
                "{} (linked WGSL): {}",
                self.path,
                error.emit_to_string(&self.text)
            )
        })?;
        Ok((module, info))
    }
}

pub(super) fn validator() -> naga::valid::Validator {
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
}
