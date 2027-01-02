mod analyze;
#[cfg(all(test, windows, feature = "driven-verify"))]
mod driven_verify;
mod android_build;
mod animation_thumbnail;
mod export;
mod gameplay;
mod mesh_thumbnail;
mod migrate_animation;
mod migrate_materials;
mod native_project;
mod profiler_bridge;
mod project_assets;
mod project_server;
mod release;
mod retarget;
mod shader_audit;
mod shader_cook;
#[cfg(all(test, windows, feature = "scene-gpu"))]
mod ssr_scene;
mod web_build;

use export::Target;
use falx_runtime::fileloader::cooked::CookedAsset;
use falx_runtime::foundation::log;
use falx_runtime::platform::http_server::StaticServer;
use falx_shader_build as shader_build;
use std::{
    env,
    error::Error,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
    sync::Arc,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Editor,
    Build,
    BuildEditorWin,
    Serve,
    ServeCloud,
    BuildCloud,
    Cook,
    Pack,
    Inspect,
    Export,
    MigrateAnimation,
    MigrateMaterials,
    Retarget,
    ShaderAudit,
    Analyze,
}

#[derive(Debug, PartialEq, Eq)]
struct Options {
    action: Action,
    host: String,
    port: u16,
    read_only: bool,
    debug_editor: bool,
    dry_run: bool,
    json: bool,
    directory: Option<PathBuf>,
    platform: Option<Target>,
    project: Option<PathBuf>,
    output: Option<PathBuf>,
    profile: Option<PathBuf>,
    input: Option<PathBuf>,
    source_mesh: Option<PathBuf>,
    target_mesh: Option<PathBuf>,
    clip_index: usize,
    profiler: bool,
    profiler_port: Option<u16>,
    cloud_server: Option<std::net::SocketAddrV4>,
    help: bool,
}

impl Options {
    fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Self> {
        let mut args = arguments.into_iter().peekable();
        let action = match args.peek().and_then(|value| value.to_str()) {
            Some("editor") => {
                args.next();
                Action::Editor
            }
            Some("build-editor-win") => {
                args.next();
                Action::BuildEditorWin
            }
            Some("build") => {
                args.next();
                Action::Build
            }
            Some("build-cloud") => {
                args.next();
                Action::BuildCloud
            }
            Some("serve-cloud") => {
                args.next();
                Action::ServeCloud
            }
            Some("serve") => {
                args.next();
                Action::Serve
            }
            Some("cook") => {
                args.next();
                Action::Cook
            }
            Some("pack") => {
                args.next();
                Action::Pack
            }
            Some("inspect") => {
                args.next();
                Action::Inspect
            }
            Some("export") => {
                args.next();
                Action::Export
            }
            Some("migrate-animation") => {
                args.next();
                Action::MigrateAnimation
            }
            Some("migrate-materials") => {
                args.next();
                Action::MigrateMaterials
            }
            Some("retarget") => {
                args.next();
                Action::Retarget
            }
            Some("shader-audit") => {
                args.next();
                Action::ShaderAudit
            }
            Some("analyze") => {
                args.next();
                Action::Analyze
            }
            _ => Action::Editor,
        };
        let mut result = Self {
            action,
            host: "0.0.0.0".to_owned(),
            port: 8810,
            read_only: false,
            debug_editor: false,
            dry_run: false,
            json: false,
            directory: None,
            platform: None,
            project: None,
            output: None,
            profile: None,
            input: None,
            source_mesh: None,
            target_mesh: None,
            clip_index: 0,
            profiler: false,
            profiler_port: None,
            cloud_server: None,
            help: false,
        };
        while let Some(argument) = args.next() {
            match argument.to_str() {
                Some("--debug") if action == Action::BuildEditorWin => result.debug_editor = true,
                Some("--dry-run")
                    if matches!(action, Action::MigrateAnimation | Action::MigrateMaterials) =>
                {
                    result.dry_run = true
                }
                Some("--json")
                    if matches!(action, Action::ShaderAudit | Action::Analyze | Action::Retarget) =>
                {
                    result.json = true
                }
                Some("--help" | "-h" | "help") => result.help = true,
                Some("--host")
                    if matches!(action, Action::Editor | Action::Serve | Action::ServeCloud) =>
                {
                    let value = args.next().ok_or("--host requires an address")?;
                    result.host = value.to_str().ok_or("invalid host")?.to_owned();
                }
                Some("--port")
                    if matches!(action, Action::Editor | Action::Serve | Action::ServeCloud) =>
                {
                    let value = args.next().ok_or("--port requires a number")?;
                    result.port = value
                        .to_str()
                        .ok_or("invalid port")?
                        .parse()
                        .map_err(|_| "--port must be between 0 and 65535")?;
                }
                Some("--read-only") if matches!(action, Action::Editor | Action::Serve) => {
                    result.read_only = true;
                }
                Some("--directory")
                    if matches!(
                        action,
                        Action::Serve
                            | Action::BuildEditorWin
                            | Action::ServeCloud
                            | Action::Cook
                            | Action::Pack
                            | Action::Inspect
                            | Action::Export
                            | Action::MigrateAnimation
                            | Action::MigrateMaterials
                            | Action::ShaderAudit
                            | Action::Analyze
                    ) =>
                {
                    result.directory =
                        Some(args.next().ok_or("--directory requires a path")?.into())
                }
                Some("--platform")
                    if matches!(
                        action,
                        Action::Cook
                            | Action::Pack
                            | Action::Inspect
                            | Action::Export
                            | Action::BuildCloud
                            | Action::ShaderAudit
                            | Action::Analyze
                    ) =>
                {
                    let target = args
                        .next()
                        .ok_or("--platform requires web, dx12, vulkan or android")?;
                    result.platform = Some(Target::parse(
                        target.to_str().ok_or("invalid export target")?,
                    )?);
                }
                Some("--project")
                    if matches!(
                        action,
                        Action::Editor
                            | Action::Serve
                            | Action::BuildCloud
                            | Action::Cook
                            | Action::Pack
                            | Action::Inspect
                            | Action::Export
                            | Action::MigrateAnimation
                            | Action::MigrateMaterials
                            | Action::Retarget
                            | Action::ShaderAudit
                            | Action::Analyze
                    ) =>
                {
                    result.project = Some(args.next().ok_or("--project requires a path")?.into())
                }
                Some("--output")
                    if matches!(action, Action::Export | Action::Pack | Action::Retarget) =>
                {
                    result.output = Some(args.next().ok_or("--output requires a path")?.into())
                }
                Some("--profile") if action == Action::Retarget => {
                    result.profile = Some(args.next().ok_or("--profile requires a path")?.into())
                }
                Some("--input") if action == Action::Retarget => {
                    result.input = Some(args.next().ok_or("--input requires a path")?.into())
                }
                Some("--source-mesh") if action == Action::Retarget => {
                    result.source_mesh =
                        Some(args.next().ok_or("--source-mesh requires a path")?.into())
                }
                Some("--target-mesh") if action == Action::Retarget => {
                    result.target_mesh =
                        Some(args.next().ok_or("--target-mesh requires a path")?.into())
                }
                Some("--clip-index") if action == Action::Retarget => {
                    let value = args.next().ok_or("--clip-index requires a number")?;
                    result.clip_index = value
                        .to_str()
                        .ok_or("invalid --clip-index")?
                        .parse()
                        .map_err(|_| "--clip-index must be a non-negative integer")?;
                }
                Some("--cloud-server") if action == Action::Export => {
                    let value = args
                        .next()
                        .ok_or("--cloud-server requires a project server")?;
                    let addr = falx_runtime::fileloader::cloud::parse_origin(
                        value.to_str().ok_or("invalid --cloud-server")?,
                    )?;
                    if addr.ip().is_loopback() {
                        eprintln!(
                            "Warning: loopback points to the player device or Web host. Use a LAN address for other devices."
                        );
                    }
                    result.cloud_server = Some(addr);
                }
                Some("--profiler") if action == Action::Export => {
                    result.profiler = true;
                }
                Some("--profiler-port") if action == Action::Export => {
                    let value = args
                        .next()
                        .ok_or("--profiler-port requires a port number")?;
                    result.profiler_port = Some(
                        value
                            .to_str()
                            .ok_or("invalid --profiler-port")?
                            .parse()
                            .map_err(|_| "--profiler-port must be between 0 and 65535")?,
                    );
                }
                _ if action == Action::MigrateAnimation
                    && !argument.to_string_lossy().starts_with('-')
                    && result.project.is_none()
                    && result.directory.is_none() =>
                {
                    result.project = Some(PathBuf::from(argument.as_os_str()));
                }
                _ => return Err(format!("unknown argument: {}", argument.to_string_lossy()).into()),
            }
        }
        let project_path = || result.project.as_ref().or(result.directory.as_ref());
        if action == Action::BuildCloud
            && !result.help
            && (result.platform.is_none() || result.project.is_none())
        {
            return Err(
                "build-cloud requires --project <dir|zip> --platform <web|dx12|vulkan|android>"
                    .into(),
            );
        }
        if action == Action::ServeCloud && !result.help && result.directory.is_none() {
            return Err("serve-cloud requires --directory <deployment dir>".into());
        }
        if action == Action::Export
            && !result.help
            && (result.platform.is_none() || project_path().is_none() || result.output.is_none())
        {
            return Err("export requires --platform <web|dx12|vulkan|android> --project <dir|zip> --output <game.zip|game.apk>".into());
        }
        if !result.help && action == Action::Cook && project_path().is_none() {
            return Err(
                "cook requires --directory <project dir> [--platform <web|dx12|vulkan|android>]"
                    .into(),
            );
        }
        if !result.help
            && action == Action::Pack
            && (project_path().is_none() || result.output.is_none())
        {
            return Err(
                "pack requires --directory <project dir> --output <out dir or .fpak> [--platform <web|dx12|vulkan|android>]".into(),
            );
        }
        if !result.help && action == Action::Inspect && project_path().is_none() {
            return Err(
                "inspect requires --project <dir|zip> [--platform <web|dx12|vulkan|android>]"
                    .into(),
            );
        }
        if !result.help && action == Action::MigrateAnimation && project_path().is_none() {
            return Err("migrate-animation requires <project-or-file> [--dry-run]".into());
        }
        if !result.help && action == Action::MigrateMaterials && project_path().is_none() {
            return Err("migrate-materials requires --project <dir> [--dry-run]".into());
        }
        if !result.help
            && action == Action::Retarget
            && (result.profile.is_none() || result.input.is_none() || result.output.is_none())
        {
            return Err(
                "retarget requires --profile <p.retarget.json> --input <clip> --output <out.anim.toml> [--source-mesh <m>] [--target-mesh <m>] [--project <dir>] [--clip-index N] [--json]"
                    .into(),
            );
        }
        if !result.help && action == Action::ShaderAudit && project_path().is_none() {
            return Err(
                "shader-audit requires --project <dir|zip> [--platform <web|dx12|vulkan|android>] [--json]"
                    .into(),
            );
        }
        if !result.help && action == Action::Analyze && project_path().is_none() {
            return Err(
                "analyze requires --project <dir|zip> [--platform <web|dx12|vulkan|android>] [--json]"
                    .into(),
            );
        }
        Ok(result)
    }

    fn project_source(&self) -> PathBuf {
        self.project
            .clone()
            .or_else(|| self.directory.clone())
            .expect("validated project source")
    }
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|path| path.join("engine").is_dir() && path.join("Cargo.toml").is_file())
        .expect("CLI belongs to the FalxEngine workspace")
        .to_owned()
}

fn resolve_editor_project(root: &PathBuf, explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    if let Ok(cwd) = env::current_dir()
        && cwd.join("project.toml").is_file()
    {
        return Ok(cwd);
    }
    let sample = root.join("examples/small-scene");
    if sample.join("project.toml").is_file() {
        return Ok(sample);
    }
    Err(
        "no project found: pass --project <dir> or run inside a directory containing project.toml"
            .into(),
    )
}

fn run() -> Result<()> {
    let options = Options::parse(env::args_os().skip(1))?;
    if options.help {
        println!(
            "Falx CLI\n\n  cargo run --release --locked -- [--project DIR] [--host 0.0.0.0] [--port 8810] [--read-only]  Build and serve the static editor\n  cargo run --release --locked -- editor [--project DIR] [--host 0.0.0.0] [--port 8810] [--read-only]  Same as the default command\n  cargo run --release --locked -- build-editor-win [--debug] [--directory DIR]                                     Build Windows x64 Editor (Release by default)\n  cargo run --release --locked -- build                                                           Build production editor files in dist/editor\n  cargo run --release --locked -- serve [--project DIR] [--directory DIR] [--host 0.0.0.0] [--port 8810] [--read-only]  Serve an existing build\n  cargo run --release --locked -- build-cloud --project DIR --platform <web|dx12|vulkan|android>\n  cargo run --release --locked -- serve-cloud --directory DIR [--host 0.0.0.0] [--port 8810]\n  cargo run --release --locked -- cook --directory DIR [--platform <web|dx12|vulkan|android>]\n  cargo run --release --locked -- pack --directory DIR --output <dir|game.fpak> [--platform <web|dx12|vulkan|android>]\n  cargo run --release --locked -- inspect --project <dir|zip> [--platform <web|dx12|vulkan|android>]\n  cargo run --release --locked -- export --platform <web|dx12|vulkan|android> --project <dir|zip> --output <game.zip|game.apk> [--cloud-server http://LAN-IP:8810]\n  cargo run --release --locked -- migrate-animation <project-or-file> [--dry-run]\n  cargo run --release --locked -- migrate-materials --project DIR [--dry-run]\n  cargo run --release --locked -- retarget --profile FILE --input FILE --output FILE [--source-mesh FILE] [--target-mesh FILE] [--project DIR] [--clip-index N] [--json]\n  cargo run --release --locked -- shader-audit --project <dir|zip> [--platform <web|dx12|vulkan|android>] [--json]\n\nUse --port 0 to choose an available local port."
        );
        return Ok(());
    }
    // A deployment may contain only the copied CLI executable and a release directory.
    let root = match options.action {
        Action::ServeCloud => options.directory.as_deref().unwrap().canonicalize()?,
        _ => workspace_root(),
    };
    let editor_directory = root.join("dist/editor");
    match options.action {
        Action::MigrateAnimation => {
            let source = options.project_source();
            let report = migrate_animation::migrate_animation_target(&source, options.dry_run)?;
            let mode = if options.dry_run { " [dry-run]" } else { "" };
            println!(
                "Animation migration{mode}: scanned={}, migrated={}, unchanged={}",
                report.scanned, report.migrated, report.unchanged
            );
            for p in &report.migrated_paths {
                println!("  migrated: {p}");
            }
        }
        Action::MigrateMaterials => {
            let source = options.project_source();
            let report = migrate_materials::migrate_project_materials(&source, options.dry_run)?;
            let mode = if options.dry_run { " [dry-run]" } else { "" };
            println!(
                "Material migration{mode}: scanned={}, migrated={}, already_v2={}",
                report.scanned, report.migrated, report.already_v2
            );
            for p in &report.migrated_paths {
                println!("  migrated: {p}");
            }
            if !report.legacy_shaders.is_empty() {
                println!("Legacy 1.0 custom shaders requiring single-file 2.0 .wesl upgrade:");
                for s in &report.legacy_shaders {
                    println!("  legacy shader: {s}");
                }
            }
        }
        Action::Retarget => {
            let retarget_options = retarget::RetargetOptions {
                profile: options.profile.expect("validated --profile"),
                input: options.input.expect("validated --input"),
                output: options.output.expect("validated --output"),
                source_mesh: options.source_mesh,
                target_mesh: options.target_mesh,
                project: options.project.or(options.directory),
                clip_index: options.clip_index,
                json: options.json,
            };
            retarget::run_retarget(&retarget_options)?;
        }
        Action::ShaderAudit => {
            let source = options.project_source();
            let target = options.platform.unwrap_or(Target::Web);
            let audit = shader_audit::audit_project_shaders(&root, &source, target)?;
            print!("{}", shader_audit::format_audit_report(&audit, options.json)?);
        }
        Action::Analyze => {
            let source = options.project_source();
            let target = options.platform.unwrap_or(Target::Web);
            let report = analyze::analyze_project_path(&source, target)?;
            print!("{}", analyze::format_analysis_report(&report, options.json)?);
        }
        Action::Cook => {
            let source = options.project_source();
            let target = options.platform.unwrap_or(Target::Web);
            let loaded = project_assets::load_project_store(&source)?;
            let (cooked, stats) = project_assets::cook_store_project(
                loaded.store.as_ref(),
                &loaded.manifest,
                &loaded.registry,
                target.cook_platform(),
            )?;
            println!(
                "Cooked {} assets for {} (cache hits: {}, misses: {})",
                cooked.len(),
                target.name(),
                stats.cache_hits,
                stats.cache_misses
            );
        }
        Action::Pack => {
            let source = options.project_source();
            let target = options.platform.unwrap_or(Target::Web);
            let output = options.output.unwrap();
            let loaded = project_assets::load_project_store(&source)?;
            let (paks, _) = project_assets::build_paks_from_store(
                &root,
                loaded.store.as_ref(),
                &loaded.manifest,
                &loaded.settings,
                &loaded.registry,
                target,
            )?;
            if output.extension().and_then(|e| e.to_str()) == Some("fpak") && paks.len() == 1 {
                let (_, bytes) = paks.into_iter().next().unwrap();
                export::save(&output, &bytes)?;
                println!("Packed 1 .fpak v3 to {}", output.display());
            } else {
                fs::create_dir_all(&output)?;
                for (name, bytes) in &paks {
                    export::save(&output.join(name), bytes)?;
                }
                export::save(
                    &output.join("paks.json"),
                    &project_assets::paks_manifest_json(&paks),
                )?;
                println!(
                    "Packed {} .fpak v3 file(s) for {} to {}",
                    paks.len(),
                    target.name(),
                    output.display()
                );
            }
        }
        Action::Inspect => {
            let source = options.project_source();
            let target = options.platform.unwrap_or(Target::Web);
            let loaded = project_assets::load_project_store(&source)?;
            let (cooked, stats) = project_assets::cook_store_project(
                loaded.store.as_ref(),
                &loaded.manifest,
                &loaded.registry,
                target.cook_platform(),
            )?;
            let library = project_assets::project_shader_library_v2_from_store(
                &root,
                loaded.store.as_ref(),
                &loaded.registry,
                target,
                None,
            )?;
            println!("Project: {} ({})", loaded.manifest.name, target.name());
            println!(
                "Assets: {} registered, {} cooked (hits: {}, misses: {})",
                loaded.registry.records.len(),
                cooked.len(),
                stats.cache_hits,
                stats.cache_misses
            );
            for (uid, asset) in &cooked {
                let pkg = loaded
                    .registry
                    .get(*uid)
                    .map(|r| r.package_path.as_str())
                    .unwrap_or("<builtin>");
                if let CookedAsset::Texture(tex) = asset {
                    println!(
                        "  texture {} ({:?} {}x{} mips={})",
                        pkg,
                        tex.format,
                        tex.width,
                        tex.height,
                        tex.mips.len()
                    );
                }
            }
            let total_variants: usize = library.shaders.iter().map(|s| s.variants.len()).sum();
            println!(
                "{target_name}: {} shaders, {total_variants} variants, {} unique blobs",
                library.shaders.len(),
                library.blobs.len(),
                target_name = target.name(),
            );
            for entry in &library.shaders {
                for item in &entry.variants {
                    println!("  {} / {} ({}) {:?}", entry.path, item.pass, item.role, item.values);
                }
            }
        }
        Action::BuildCloud => {
            let source = options.project_source().canonicalize()?;
            let target = options.platform.unwrap();
            let loaded = project_assets::load_project_store(&source)?;
            let dir = export::build_cloud(
                &root,
                &source,
                target,
                loaded.store.as_ref(),
                &loaded.manifest,
                &loaded.settings,
                &loaded.registry,
            )?;
            println!("Cloud resources ({}) at {}", target.name(), dir.display());
        }
        Action::Export => {
            let source = options.project_source();
            let target = options.platform.unwrap();
            let output = options.output.unwrap();
            let loaded = project_assets::load_project_store(&source)?;
            let bytes = export::bundle_from_store_with_options(
                &root,
                target,
                loaded.store.as_ref(),
                &loaded.manifest,
                &loaded.settings,
                &loaded.registry,
                export::ExportOptions {
                    profiler: options.profiler,
                    profiler_port: options.profiler_port,
                    cloud: options.cloud_server.map(|addr| {
                        (
                            addr,
                            source.canonicalize().unwrap_or_else(|_| source.clone()),
                        )
                    }),
                },
            )
            .map_err(|e| format!("{} export failed: {e}", target.name()))?;
            export::save(&output, &bytes)?;
            println!("Exported {} game to {}", target.name(), output.display());
            if options.cloud_server.is_some() {
                println!(
                    "Cloud resources at {}",
                    release::directory(&source).display()
                );
            }
        }
        Action::Build => web_build::editor(&root, &editor_directory)?,
        Action::BuildEditorWin => {
            if !cfg!(all(windows, target_arch = "x86_64")) {
                return Err("building FalxEditor requires a Windows x64 host".into());
            }
            gameplay::windows_editor(&root, options.debug_editor, options.directory)?;
        }
        Action::ServeCloud => {
            let dir = root;
            let server = StaticServer::bind_addr(&options.host, options.port, &dir)?;
            println!(
                "Serving cloud objects at http://{} from {}",
                server.address(),
                dir.display()
            );
            io::stdout().flush()?;
            server.run_router(move |req| falx_runtime::fileloader::release::route(&dir, &req))?;
        }
        Action::Editor | Action::Serve => {
            let build = options.action == Action::Editor;
            let project_opt = if build {
                Some(resolve_editor_project(&root, options.project)?)
            } else if options.directory.is_some() {
                options.project
            } else {
                resolve_editor_project(&root, options.project).ok()
            };
            let static_dir = options.directory.unwrap_or(editor_directory);
            // Reserve the requested port before touching an existing editor build.
            if build {
                fs::create_dir_all(&static_dir)?;
            }
            let server = StaticServer::bind_addr(&options.host, options.port, &static_dir)?;
            if build {
                web_build::editor(&root, &static_dir)?;
            }
            let addr = server.address();
            let display_host = if addr.ip().is_unspecified() {
                "127.0.0.1".to_owned()
            } else {
                addr.ip().to_string()
            };
            if let Some(proj_dir) = project_opt {
                let proj_srv = Arc::new(project_server::ProjectServer::open(
                    root,
                    proj_dir,
                    options.read_only,
                )?);
                println!(
                    "Serving Falx Editor ({}, {} assets) at http://{display_host}:{} (bound {addr})",
                    proj_srv.project_root().display(),
                    proj_srv.asset_count(),
                    addr.port()
                );
                io::stdout().flush()?;
                server.run_router_with_ws(
                    move |req| proj_srv.route(req),
                    |path| path == "/api/profiler/ws",
                    profiler_bridge::handle_editor_ws,
                )?;
            } else {
                println!(
                    "Serving {} at http://{display_host}:{} (bound {addr})",
                    static_dir.display(),
                    addr.port()
                );
                io::stdout().flush()?;
                server.run()?;
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    log::init(log::Config::default());
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Falx CLI: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Result<Options> {
        Options::parse(values.iter().map(OsString::from))
    }

    #[test]
    fn command_defaults_and_server_options() {
        assert_eq!(args(&[]).unwrap().action, Action::Editor);
        assert_eq!(args(&["build"]).unwrap().action, Action::Build);
        let options = args(&["serve", "--directory", "my game", "--port", "0"]).unwrap();
        assert_eq!(options.directory, Some(PathBuf::from("my game")));
        assert_eq!(options.port, 0);
        for invalid in [
            &["--port", "65536"][..],
            &["--port"],
            &["--directory"],
            &["unknown"],
            &["build", "--directory", "game"],
        ] {
            assert!(args(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn cook_pack_inspect_and_export_arguments_validate() {
        let cook = args(&[
            "cook",
            "--directory",
            "examples/small-scene",
            "--platform",
            "vulkan",
        ])
        .unwrap();
        assert_eq!(cook.action, Action::Cook);
        assert_eq!(cook.platform, Some(Target::Vulkan));

        let pack = args(&[
            "pack",
            "--directory",
            "examples/small-scene",
            "--output",
            "build/paks",
            "--platform",
            "dx12",
        ])
        .unwrap();
        assert_eq!(pack.action, Action::Pack);
        assert_eq!(pack.platform, Some(Target::Dx12));

        let inspect = args(&[
            "inspect",
            "--project",
            "examples/small-scene",
            "--platform",
            "android",
        ])
        .unwrap();
        assert_eq!(inspect.action, Action::Inspect);
        assert_eq!(inspect.platform, Some(Target::Android));

        let options = args(&[
            "export",
            "--platform",
            "dx12",
            "--project",
            "examples/small-scene",
            "--output",
            "game.zip",
        ])
        .unwrap();
        assert_eq!(options.platform, Some(Target::Dx12));
        assert_eq!(options.project, Some(PathBuf::from("examples/small-scene")));
        assert_eq!(options.output, Some(PathBuf::from("game.zip")));

        assert!(args(&["export", "--platform", "web"]).is_err());
        assert!(args(&["export", "--platform", "unknown"]).is_err());
        assert!(args(&["cook"]).is_err());
        assert!(args(&["pack", "--directory", "x"]).is_err());
        assert!(args(&["inspect"]).is_err());
    }

    #[test]
    fn cloud_resource_build_is_independent_of_player_export() {
        assert!(args(&["build-cloud", "--platform", "web", "--project", "demo"]).is_ok());
        assert!(args(&["build-cloud", "--platform", "web"]).is_err());
        assert!(args(&["build-cloud", "--project", "demo"]).is_err());
        assert!(
            args(&[
                "build-cloud",
                "--project",
                "demo",
                "--platform",
                "web",
                "--cloud-server",
                "localhost"
            ])
            .is_err()
        );
    }

    #[test]
    fn deployment_commands_require_explicit_inputs() {
        assert!(args(&["serve-cloud", "--directory", "deploy", "--port", "0"]).is_ok());
        assert!(args(&["serve-cloud"]).is_err());
        assert!(args(&["serve-cloud", "--project", "demo"]).is_err());
        assert!(args(&["serve-cloud", "--directory", "deploy", "--read-only"]).is_err());
    }

    #[test]
    fn cloud_export_requires_a_valid_project_origin() {
        for platform in ["dx12", "vulkan", "web", "android"] {
            let parse = |address: &str| {
                args(&[
                    "export",
                    "--project",
                    "examples/small-scene",
                    "--platform",
                    platform,
                    "--output",
                    "game",
                    "--cloud-server",
                    address,
                ])
            };
            assert!(parse("http://192.168.1.100:8810").is_ok());
            for bad in ["", "0.0.0.0", "host/path", "127.0.0.1:0", "8.8.8.8"] {
                assert!(parse(bad).is_err(), "{bad}");
            }
        }
        assert!(args(&["editor", "--cloud-server", "localhost"]).is_err());
    }

    #[test]
    fn migrate_animation_arguments_validate() {
        let positional = args(&["migrate-animation", "examples/demo"]).unwrap();
        assert_eq!(positional.action, Action::MigrateAnimation);
        assert_eq!(positional.project, Some(PathBuf::from("examples/demo")));
        assert!(!positional.dry_run);

        let dry = args(&[
            "migrate-animation",
            "assets/hero.animgraph.json",
            "--dry-run",
        ])
        .unwrap();
        assert_eq!(dry.action, Action::MigrateAnimation);
        assert_eq!(
            dry.project,
            Some(PathBuf::from("assets/hero.animgraph.json"))
        );
        assert!(dry.dry_run);

        let dry_first = args(&["migrate-animation", "--dry-run", "examples/demo"]).unwrap();
        assert_eq!(dry_first.action, Action::MigrateAnimation);
        assert_eq!(dry_first.project, Some(PathBuf::from("examples/demo")));
        assert!(dry_first.dry_run);

        let flagged = args(&[
            "migrate-animation",
            "--project",
            "examples/demo",
            "--dry-run",
        ])
        .unwrap();
        assert_eq!(flagged.action, Action::MigrateAnimation);
        assert_eq!(flagged.project, Some(PathBuf::from("examples/demo")));
        assert!(flagged.dry_run);

        let dir_flagged = args(&["migrate-animation", "--directory", "examples/demo"]).unwrap();
        assert_eq!(dir_flagged.action, Action::MigrateAnimation);
        assert_eq!(dir_flagged.directory, Some(PathBuf::from("examples/demo")));

        assert!(args(&["migrate-animation"]).is_err());
        assert!(args(&["migrate-animation", "a", "b"]).is_err());
        assert!(args(&["migrate-animation", "a", "--unknown"]).is_err());
        assert!(args(&["migrate-animation", "--help"]).unwrap().help);
    }

    #[test]
    fn load_project_rejects_missing_directory_and_legacy_files() {
        assert!(
            project_assets::load_project_store(std::path::Path::new("no-such-project-dir"))
                .is_err()
        );
    }

    fn make_png(width: u32, height: u32, mut pixel_fn: impl FnMut(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&pixel_fn(x, y));
            }
        }
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, width, height);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(&rgba).unwrap();
        }
        out
    }

    fn make_octa_pillar_mesh(
        name: &str,
        radius: f32,
        height: f32,
    ) -> falx_runtime::fileloader::cooked::MeshAsset {
        use falx_runtime::fileloader::cooked::{MeshAsset, MeshVertex, SubMesh};
        let segs = 12_u32;
        let half_h = height * 0.5;
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        // Side faces
        for i in 0..segs {
            let a0 = (i as f32 / segs as f32) * std::f32::consts::TAU;
            let a1 = ((i + 1) as f32 / segs as f32) * std::f32::consts::TAU;
            let (s0, c0) = a0.sin_cos();
            let (s1, c1) = a1.sin_cos();
            let u0 = i as f32 / segs as f32;
            let u1 = (i + 1) as f32 / segs as f32;
            let base = vertices.len() as u32;
            let n0 = [c0, 0.0, s0];
            let n1 = [c1, 0.0, s1];
            let t0 = [-s0, 0.0, c0, 1.0];
            let t1 = [-s1, 0.0, c1, 1.0];
            vertices.push(MeshVertex {
                color: [1.; 4],
                extra_uv: [0.; 4],
                position: [c0 * radius, -half_h, s0 * radius],
                normal: n0,
                tangent: t0,
                uv: [u0, 1.0],
                lightmap_uv: [0.; 2],
            });
            vertices.push(MeshVertex {
                color: [1.; 4],
                extra_uv: [0.; 4],
                position: [c1 * radius, -half_h, s1 * radius],
                normal: n1,
                tangent: t1,
                uv: [u1, 1.0],
                lightmap_uv: [0.; 2],
            });
            vertices.push(MeshVertex {
                color: [1.; 4],
                extra_uv: [0.; 4],
                position: [c1 * radius, half_h, s1 * radius],
                normal: n1,
                tangent: t1,
                uv: [u1, 0.0],
                lightmap_uv: [0.; 2],
            });
            vertices.push(MeshVertex {
                color: [1.; 4],
                extra_uv: [0.; 4],
                position: [c0 * radius, half_h, s0 * radius],
                normal: n0,
                tangent: t0,
                uv: [u0, 0.0],
                lightmap_uv: [0.; 2],
            });
            indices.extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
        }
        // Top & bottom caps
        for (sign, y) in [(1.0_f32, half_h), (-1.0_f32, -half_h)] {
            let center = vertices.len() as u32;
            vertices.push(MeshVertex {
                color: [1.; 4],
                extra_uv: [0.; 4],
                position: [0.0, y, 0.0],
                normal: [0.0, sign, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
                uv: [0.5, 0.5],
                lightmap_uv: [0.; 2],
            });
            for i in 0..=segs {
                let a = (i as f32 / segs as f32) * std::f32::consts::TAU;
                let (s, c) = a.sin_cos();
                vertices.push(MeshVertex {
                    color: [1.; 4],
                    extra_uv: [0.; 4],
                    position: [c * radius, y, s * radius],
                    normal: [0.0, sign, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                    uv: [0.5 + 0.5 * c, 0.5 + 0.5 * s],
                    lightmap_uv: [0.; 2],
                });
            }
            for i in 0..segs {
                let a = center + 1 + i;
                let b = center + 2 + i;
                if sign > 0.0 {
                    indices.extend_from_slice(&[center, b, a]);
                } else {
                    indices.extend_from_slice(&[center, a, b]);
                }
            }
        }
        let aabb_min = [-radius, -half_h, -radius];
        let aabb_max = [radius, half_h, radius];
        MeshAsset {
            hybrid: None,
            binding: None,
            morph_targets: None,
            vertices,
            indices: indices.clone(),
            submeshes: vec![SubMesh {
                slot_id: "main".into(),
                name: name.into(),
                first_index: 0,
                index_count: indices.len() as u32,
                base_vertex: 0,
                default_material: None,
                aabb_min,
                aabb_max,
            }],
            aabb_min,
            aabb_max,
        }
    }

    fn make_uv_sphere_mesh(name: &str, radius: f32) -> falx_runtime::fileloader::cooked::MeshAsset {
        use falx_runtime::fileloader::cooked::{MeshAsset, MeshVertex, SubMesh};
        let rings = 14_u32;
        let sectors = 24_u32;
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        for r in 0..=rings {
            let v = r as f32 / rings as f32;
            let phi = v * std::f32::consts::PI;
            let (sp, cp) = phi.sin_cos();
            for s in 0..=sectors {
                let u = s as f32 / sectors as f32;
                let theta = u * std::f32::consts::TAU;
                let (st, ct) = theta.sin_cos();
                let nx = sp * ct;
                let ny = cp;
                let nz = sp * st;
                vertices.push(MeshVertex {
                    color: [1.; 4],
                    extra_uv: [0.; 4],
                    position: [nx * radius, ny * radius, nz * radius],
                    normal: [nx, ny, nz],
                    tangent: [-st, 0.0, ct, 1.0],
                    uv: [u, v],
                    lightmap_uv: [0.; 2],
                });
            }
        }
        let stride = sectors + 1;
        for r in 0..rings {
            for s in 0..sectors {
                let a = r * stride + s;
                let b = (r + 1) * stride + s;
                let c = (r + 1) * stride + s + 1;
                let d = r * stride + s + 1;
                indices.extend_from_slice(&[a, d, b, b, d, c]);
            }
        }
        let aabb_min = [-radius, -radius, -radius];
        let aabb_max = [radius, radius, radius];
        MeshAsset {
            hybrid: None,
            binding: None,
            morph_targets: None,
            vertices,
            indices: indices.clone(),
            submeshes: vec![SubMesh {
                slot_id: "main".into(),
                name: name.into(),
                first_index: 0,
                index_count: indices.len() as u32,
                base_vertex: 0,
                default_material: None,
                aabb_min,
                aabb_max,
            }],
            aabb_min,
            aabb_max,
        }
    }

    #[test]
    #[ignore = "run explicitly to regenerate examples/pbr and examples/small-scene on disk"]
    fn regenerate_example_projects() {
        use falx_build::{
            cook::cook_record_uncached,
            ibl::generate_studio_hdr,
            import_gltf::{build_sample_glb, builtin_cube_mesh},
            material_v2::convert_v1_material_toml_to_v2,
            mesh_source::{encode_model, geometry_model, model_path},
            meta::CookPlatform,
            project::{
                AnimatorToml, CameraToml, EnvironmentToml, LightToml, MaterialToml,
                MeshRendererToml, ProjectManifest, RenderSettings, SceneTemplate, SceneToml,
            },
            registry::{AssetRegistry, scan_workspace},
            store::MemoryWorkspaceStore,
        };
        use falx_runtime::fileloader::{
            cooked::{AlphaMode, CookedAsset, LightKind, MaterialOverride},
            uid::{AssetUid, builtin_uids},
        };
        use std::collections::BTreeMap;

        // These examples use one range per geometry. A GLB's slot ID can be its
        // original material UID, even when an instance supplies a different material.
        fn generate_meshes(
            files: &mut BTreeMap<String, Vec<u8>>,
            registry: &AssetRegistry,
            imported: &[AssetUid],
        ) -> BTreeMap<AssetUid, String> {
            let store = MemoryWorkspaceStore::from_files(std::mem::take(files));
            let mut slots = BTreeMap::new();
            let builtins = [
                builtin_uids::cube_mesh(),
                builtin_uids::sphere_mesh(),
                builtin_uids::plane_mesh(),
            ];
            for uid in builtins.into_iter().chain(imported.iter().copied()) {
                let record = registry.get(uid).unwrap();
                let CookedAsset::Mesh(mesh) =
                    cook_record_uncached(&store, record, CookPlatform::Pc).unwrap()
                else {
                    panic!("expected mesh {uid}");
                };
                let model = geometry_model(uid, &mesh.geometry_info()).unwrap();
                assert_eq!(model.slots.len(), 1, "expected one material slot on {uid}");
                slots.insert(uid, model.slots[0].id.clone());
                files.insert(model_path(uid), encode_model(&model).unwrap());
            }
            files.extend(store.into_files());
            slots
        }

        fn renderer(
            slots: &BTreeMap<AssetUid, String>,
            mesh: AssetUid,
            material: AssetUid,
            cast_shadow: bool,
            receive_shadow: bool,
        ) -> MeshRendererToml {
            MeshRendererToml {
                mesh,
                material_overrides: vec![MaterialOverride {
                    slot: slots[&mesh].clone(),
                    lod: None,
                    material,
                }],
                cast_shadow,
                receive_shadow,
                render_layer_mask: 1,
            }
        }

        let root = workspace_root();

        // 1. Migrate examples/pbr/
        {
            let pbr_dir = root.join("examples/pbr");
            let tiles_png = fs::read(pbr_dir.join("assets/textures/tiles.png"))
                .or_else(|_| fs::read(pbr_dir.join("textures/tiles.png")))
                .expect("read existing tiles.png");
            let mut files = BTreeMap::<String, Vec<u8>>::new();
            files.insert("assets/textures/tiles.png".into(), tiles_png);
            let (reg, _) = scan_workspace(&mut files).unwrap();
            let slots = generate_meshes(&mut files, &reg, &[]);
            let tiles_uid = reg.resolve_path("/assets/textures/tiles").unwrap();

            let mat_polished =
                AssetUid::deterministic("falx.example.pbr", "/assets/materials/polished_copper");
            let mat_rough =
                AssetUid::deterministic("falx.example.pbr", "/assets/materials/rough_copper");
            let mat_ceramic =
                AssetUid::deterministic("falx.example.pbr", "/assets/materials/ceramic");
            let mat_tiles = AssetUid::deterministic("falx.example.pbr", "/assets/materials/tiles");
            let mat_ground =
                AssetUid::deterministic("falx.example.pbr", "/assets/materials/ground");
            let scene_uid = AssetUid::deterministic("falx.example.pbr", "/assets/scenes/main");

            let make_mat = |uid, base_color, metallic, roughness, base_color_texture| {
                convert_v1_material_toml_to_v2(&MaterialToml {
                    pbr: None,
                    uid,
                    shader: builtin_uids::lit_shader(),
                    base_color,
                    emissive_factor: [0.0; 3],
                    metallic,
                    roughness,
                    normal_scale: 1.0,
                    occlusion_strength: 1.0,
                    alpha_mode: AlphaMode::Opaque,
                    alpha_cutoff: 0.5,
                    double_sided: false,
                    uv_transform: [1., 1., 0., 0.],
                    sheen: 0.,
                    translucency: 0.,
                    clearcoat: 0.,
                    coat_roughness: 0.22,
                    emissive_animation: None,
                    detail: None,
                    transmission: None,
                    base_color_texture,
                    normal_texture: None,
                    metallic_roughness_texture: None,
                    occlusion_texture: None,
                    emissive_texture: None,
                })
            };

            files.insert(
                "assets/materials/polished-copper.material.toml".into(),
                make_mat(mat_polished, [0.95, 0.50, 0.32, 1.0], 1.0, 0.15, None)
                    .to_toml_bytes()
                    .unwrap(),
            );
            files.insert(
                "assets/materials/rough-copper.material.toml".into(),
                make_mat(mat_rough, [0.95, 0.50, 0.32, 1.0], 1.0, 0.70, None)
                    .to_toml_bytes()
                    .unwrap(),
            );
            files.insert(
                "assets/materials/ceramic.material.toml".into(),
                make_mat(mat_ceramic, [0.05, 0.26, 0.72, 1.0], 0.0, 0.33, None)
                    .to_toml_bytes()
                    .unwrap(),
            );
            files.insert(
                "assets/materials/tiles.material.toml".into(),
                make_mat(mat_tiles, [1.0, 1.0, 1.0, 1.0], 0.0, 0.58, Some(tiles_uid))
                    .to_toml_bytes()
                    .unwrap(),
            );
            files.insert(
                "assets/materials/ground.material.toml".into(),
                make_mat(mat_ground, [0.18, 0.22, 0.25, 1.0], 0.0, 0.85, None)
                    .to_toml_bytes()
                    .unwrap(),
            );

            let scene = SceneToml::new(
                scene_uid,
                "Falx PBR Materials".into(),
                vec![
                    SceneTemplate {
                        id: 1,
                        parent: None,
                        name: "Polished Copper".into(),
                        position: [-2.2, 0.65, 0.0],
                        rotation: [0.0, 0.32, 0.0],
                        scale: [1.2, 1.2, 1.2],
                        visible: true,
                        mesh_renderer: Some(renderer(
                            &slots,
                            builtin_uids::cube_mesh(),
                            mat_polished,
                            true,
                            true,
                        )),
                        light: None,
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 2,
                        parent: None,
                        name: "Rough Copper".into(),
                        position: [-0.73, 0.65, 0.0],
                        rotation: [0.0, 0.32, 0.0],
                        scale: [1.2, 1.2, 1.2],
                        visible: true,
                        mesh_renderer: Some(renderer(
                            &slots,
                            builtin_uids::cube_mesh(),
                            mat_rough,
                            true,
                            true,
                        )),
                        light: None,
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 3,
                        parent: None,
                        name: "Blue Ceramic".into(),
                        position: [0.73, 0.65, 0.0],
                        rotation: [0.0, 0.32, 0.0],
                        scale: [1.2, 1.2, 1.2],
                        visible: true,
                        mesh_renderer: Some(renderer(
                            &slots,
                            builtin_uids::cube_mesh(),
                            mat_ceramic,
                            true,
                            true,
                        )),
                        light: None,
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 4,
                        parent: None,
                        name: "Printed Tiles".into(),
                        position: [2.2, 0.65, 0.0],
                        rotation: [0.0, 0.32, 0.0],
                        scale: [1.2, 1.2, 1.2],
                        visible: true,
                        mesh_renderer: Some(renderer(
                            &slots,
                            builtin_uids::cube_mesh(),
                            mat_tiles,
                            true,
                            true,
                        )),
                        light: None,
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 5,
                        parent: None,
                        name: "Ground".into(),
                        position: [0.0, 0.0, 0.0],
                        rotation: [0.0, 0.0, 0.0],
                        scale: [10.0, 1.0, 8.0],
                        visible: true,
                        mesh_renderer: Some(renderer(
                            &slots,
                            builtin_uids::plane_mesh(),
                            mat_ground,
                            false,
                            true,
                        )),
                        light: None,
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 6,
                        parent: None,
                        name: "Sun Light".into(),
                        position: [0.0, 6.0, 0.0],
                        rotation: [-0.85, -0.5, 0.0],
                        scale: [1.0, 1.0, 1.0],
                        visible: true,
                        mesh_renderer: None,
                        light: Some(LightToml {
                            kind: LightKind::Directional,
                            color: [1.0, 0.96, 0.90],
                            intensity: 3.0,
                            range: 30.0,
                            inner_cone: 0.3,
                            outer_cone: 0.6,
                            cast_shadow: true,
                            shadow_bias: 0.002,
                            source_radius: 0.,
                            rect_size: [1., 1.],
                            baked_diffuse: 0.,
                            flicker: 0.,
                        }),
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 7,
                        parent: None,
                        name: "Main Camera".into(),
                        position: [3.6, 3.25, 8.0],
                        rotation: [0.0, 0.0, 0.0],
                        scale: [1.0, 1.0, 1.0],
                        visible: true,
                        mesh_renderer: None,
                        light: None,
                        camera: Some(CameraToml {
                            eye: [3.6, 3.25, 8.0],
                            look_at: [0.0, 0.5, 0.0],
                            fov_y: 0.72,
                            near: 0.1,
                            far: 120.0,
                            exposure: 1.0,
                            is_main: true,
                        }),
                        environment: None,
                        animator: None,
                    },
                ],
            );
            files.insert(
                "assets/scenes/main.scene.toml".into(),
                scene.to_toml_bytes().unwrap(),
            );
            files.insert(
                "project.toml".into(),
                ProjectManifest {
                    name: "Falx PBR Materials".into(),
                    engine_version: "0.2".into(),
                    entry_scene: scene_uid,
                    editor_startup_scene: None,
                    default_environment: None,
                    default_font: None,
                }
                .to_toml_bytes()
                .unwrap(),
            );
            files.insert(
                "settings/render.toml".into(),
                RenderSettings::default().to_toml_bytes().unwrap(),
            );
            files.insert(
                "gameplay/README.txt".into(),
                b"Place Rust gameplay files here. Each .rs file must define a public Behavior implementing Default and GameplayHost.\n".to_vec(),
            );

            // Clean old flat layout in examples/pbr
            let _ = fs::remove_dir_all(pbr_dir.join("materials"));
            let _ = fs::remove_dir_all(pbr_dir.join("textures"));
            for (rel, bytes) in files {
                let full = pbr_dir.join(&rel);
                if let Some(p) = full.parent() {
                    fs::create_dir_all(p).unwrap();
                }
                fs::write(full, bytes).unwrap();
            }
        }

        // 2. Generate examples/small-scene/
        {
            let dir = root.join("examples/small-scene");
            let _ = fs::remove_dir_all(&dir);
            let mut files = BTreeMap::<String, Vec<u8>>::new();

            // 5 procedural 64x64 PBR PNG textures
            let stone_albedo = make_png(64, 64, |x, y| {
                let mortar = (x % 16 == 0) || (y % 16 == 0);
                let checker = ((x / 16) + (y / 16)) % 2 == 0;
                if mortar {
                    [78, 82, 90, 255]
                } else if checker {
                    [196, 178, 152, 255]
                } else {
                    [166, 150, 128, 255]
                }
            });
            let stone_normal = make_png(64, 64, |x, y| {
                let bx = x % 16;
                let by = y % 16;
                let nx: f32 = if bx == 1 {
                    0.35
                } else if bx == 15 {
                    -0.35
                } else {
                    0.0
                };
                let ny: f32 = if by == 1 {
                    0.35
                } else if by == 15 {
                    -0.35
                } else {
                    0.0
                };
                let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
                [
                    ((nx * 0.5 + 0.5) * 255.0) as u8,
                    ((ny * 0.5 + 0.5) * 255.0) as u8,
                    ((nz * 0.5 + 0.5) * 255.0) as u8,
                    255,
                ]
            });
            let stone_mr = make_png(64, 64, |x, y| {
                let mortar = (x % 16 == 0) || (y % 16 == 0);
                let rough = if mortar { 235 } else { 118 };
                let metal = if mortar { 10 } else { 42 };
                // glTF metallicRoughness: G = roughness, B = metallic
                [0, rough, metal, 255]
            });
            let stone_ao = make_png(64, 64, |x, y| {
                let bx = x % 16;
                let by = y % 16;
                let edge = bx == 0 || by == 0 || bx == 15 || by == 15;
                let v = if edge { 148 } else { 244 };
                [v, v, v, 255]
            });
            let accent_emissive = make_png(64, 64, |x, y| {
                let band = (22..=42).contains(&y) && ((x / 8) % 2 == 0);
                if band {
                    [80, 220, 255, 255]
                } else {
                    [18, 42, 64, 255]
                }
            });

            files.insert("assets/textures/stone_albedo.png".into(), stone_albedo);
            files.insert("assets/textures/stone_normal.png".into(), stone_normal);
            files.insert("assets/textures/stone_mr.png".into(), stone_mr);
            files.insert("assets/textures/stone_ao.png".into(), stone_ao);
            files.insert(
                "assets/textures/accent_emissive.png".into(),
                accent_emissive,
            );

            // Studio HDRI environment
            files.insert("assets/env/studio.hdr".into(), generate_studio_hdr(64, 32));

            // Multi-mesh GLB with TRS turntable animation
            let pedestal_mesh = make_octa_pillar_mesh("pedestal", 0.95, 1.0);
            let sculpture_mesh = make_uv_sphere_mesh("sculpture", 0.62);
            let beacon_mesh = builtin_cube_mesh();
            let pavilion_glb = build_sample_glb(
                &[
                    ("pedestal", &pedestal_mesh, Some(0)),
                    ("sculpture", &sculpture_mesh, Some(1)),
                    ("beacon", &beacon_mesh, Some(2)),
                ],
                &[
                    ("stone_slot", [0.85, 0.82, 0.78, 1.0], 0.05, 0.65),
                    ("gold_slot", [0.98, 0.78, 0.34, 1.0], 0.95, 0.16),
                    ("beacon_slot", [0.22, 0.72, 0.95, 1.0], 0.25, 0.35),
                ],
                Some(1),
            );
            files.insert("assets/models/pavilion.glb".into(), pavilion_glb);

            // Auto-generate all .meta files with per-platform compression rules
            let (reg, created) = scan_workspace(&mut files).unwrap();
            assert_eq!(created.len(), 7);

            let albedo_uid = reg.resolve_path("/assets/textures/stone_albedo").unwrap();
            let normal_uid = reg.resolve_path("/assets/textures/stone_normal").unwrap();
            let mr_uid = reg.resolve_path("/assets/textures/stone_mr").unwrap();
            let ao_uid = reg.resolve_path("/assets/textures/stone_ao").unwrap();
            let emissive_uid = reg
                .resolve_path("/assets/textures/accent_emissive")
                .unwrap();
            let env_uid = reg.resolve_path("/assets/env/studio").unwrap();
            let pedestal_uid = reg
                .resolve_path("/assets/models/pavilion.pedestal")
                .unwrap();
            let sculpture_uid = reg
                .resolve_path("/assets/models/pavilion.sculpture")
                .unwrap();
            let beacon_uid = reg.resolve_path("/assets/models/pavilion.beacon").unwrap();
            let slots =
                generate_meshes(&mut files, &reg, &[pedestal_uid, sculpture_uid, beacon_uid]);
            let anim_uid = reg
                .resolve_path("/assets/models/pavilion.turntable")
                .unwrap();

            // Materials referencing textures by UID ONLY
            let mat_stone =
                AssetUid::deterministic("falx.example.small", "/assets/materials/carved_stone");
            let mat_gold =
                AssetUid::deterministic("falx.example.small", "/assets/materials/polished_gold");
            let mat_emissive =
                AssetUid::deterministic("falx.example.small", "/assets/materials/emissive_beacon");
            let mat_floor =
                AssetUid::deterministic("falx.example.small", "/assets/materials/floor_slate");

            files.insert(
                "assets/materials/carved_stone.material.toml".into(),
                convert_v1_material_toml_to_v2(&MaterialToml {
                    pbr: None,
                    uid: mat_stone,
                    shader: builtin_uids::lit_shader(),
                    base_color: [1.0, 1.0, 1.0, 1.0],
                    emissive_factor: [0.0; 3],
                    metallic: 1.0,
                    roughness: 1.0,
                    normal_scale: 1.0,
                    occlusion_strength: 1.0,
                    alpha_mode: AlphaMode::Opaque,
                    alpha_cutoff: 0.5,
                    double_sided: false,
                    uv_transform: [1., 1., 0., 0.],
                    sheen: 0.,
                    translucency: 0.,
                    clearcoat: 0.,
                    coat_roughness: 0.22,
                    emissive_animation: None,
                    detail: None,
                    transmission: None,
                    base_color_texture: Some(albedo_uid),
                    normal_texture: Some(normal_uid),
                    metallic_roughness_texture: Some(mr_uid),
                    occlusion_texture: Some(ao_uid),
                    emissive_texture: None,
                })
                .to_toml_bytes()
                .unwrap(),
            );
            files.insert(
                "assets/materials/polished_gold.material.toml".into(),
                convert_v1_material_toml_to_v2(&MaterialToml {
                    pbr: None,
                    uid: mat_gold,
                    shader: builtin_uids::lit_shader(),
                    base_color: [0.98, 0.78, 0.34, 1.0],
                    emissive_factor: [0.0; 3],
                    metallic: 0.96,
                    roughness: 0.16,
                    normal_scale: 1.0,
                    occlusion_strength: 1.0,
                    alpha_mode: AlphaMode::Opaque,
                    alpha_cutoff: 0.5,
                    double_sided: false,
                    uv_transform: [1., 1., 0., 0.],
                    sheen: 0.,
                    translucency: 0.,
                    clearcoat: 0.,
                    coat_roughness: 0.22,
                    emissive_animation: None,
                    detail: None,
                    transmission: None,
                    base_color_texture: None,
                    normal_texture: None,
                    metallic_roughness_texture: None,
                    occlusion_texture: None,
                    emissive_texture: None,
                })
                .to_toml_bytes()
                .unwrap(),
            );
            files.insert(
                "assets/materials/emissive_beacon.material.toml".into(),
                convert_v1_material_toml_to_v2(&MaterialToml {
                    pbr: None,
                    uid: mat_emissive,
                    shader: builtin_uids::lit_shader(),
                    base_color: [0.85, 0.94, 1.0, 1.0],
                    emissive_factor: [1.8, 2.2, 2.6],
                    metallic: 0.25,
                    roughness: 0.32,
                    normal_scale: 1.0,
                    occlusion_strength: 1.0,
                    alpha_mode: AlphaMode::Opaque,
                    alpha_cutoff: 0.5,
                    double_sided: false,
                    uv_transform: [1., 1., 0., 0.],
                    sheen: 0.,
                    translucency: 0.,
                    clearcoat: 0.,
                    coat_roughness: 0.22,
                    emissive_animation: None,
                    detail: None,
                    transmission: None,
                    base_color_texture: Some(albedo_uid),
                    normal_texture: None,
                    metallic_roughness_texture: None,
                    occlusion_texture: None,
                    emissive_texture: Some(emissive_uid),
                })
                .to_toml_bytes()
                .unwrap(),
            );
            files.insert(
                "assets/materials/floor_slate.material.toml".into(),
                convert_v1_material_toml_to_v2(&MaterialToml {
                    pbr: None,
                    uid: mat_floor,
                    shader: builtin_uids::lit_shader(),
                    base_color: [0.34, 0.38, 0.44, 1.0],
                    emissive_factor: [0.0; 3],
                    metallic: 0.08,
                    roughness: 0.72,
                    normal_scale: 0.7,
                    occlusion_strength: 1.0,
                    alpha_mode: AlphaMode::Opaque,
                    alpha_cutoff: 0.5,
                    double_sided: false,
                    uv_transform: [1., 1., 0., 0.],
                    sheen: 0.,
                    translucency: 0.,
                    clearcoat: 0.,
                    coat_roughness: 0.22,
                    emissive_animation: None,
                    detail: None,
                    transmission: None,
                    base_color_texture: Some(albedo_uid),
                    normal_texture: Some(normal_uid),
                    metallic_roughness_texture: None,
                    occlusion_texture: Some(ao_uid),
                    emissive_texture: None,
                })
                .to_toml_bytes()
                .unwrap(),
            );

            let scene_uid = AssetUid::deterministic("falx.example.small", "/assets/scenes/main");
            let scene = SceneToml::new(
                scene_uid,
                "Falx Small Scene Showcase".into(),
                vec![
                    SceneTemplate {
                        id: 1,
                        parent: None,
                        name: "Studio Environment".into(),
                        position: [0.0; 3],
                        rotation: [0.0; 3],
                        scale: [1.0; 3],
                        visible: true,
                        mesh_renderer: None,
                        light: None,
                        camera: None,
                        environment: Some(EnvironmentToml {
                            ibl: Some(env_uid),
                            skybox_intensity: 1.0,
                            ibl_intensity: 1.15,
                            ambient_color: [0.12, 0.14, 0.18],
                            ambient_intensity: 0.18,
                            probe: None,
                        }),
                        animator: None,
                    },
                    SceneTemplate {
                        id: 2,
                        parent: None,
                        name: "Sun Key Light".into(),
                        position: [0.0, 7.0, 0.0],
                        rotation: [-0.95, -0.58, 0.0],
                        scale: [1.0; 3],
                        visible: true,
                        mesh_renderer: None,
                        light: Some(LightToml {
                            kind: LightKind::Directional,
                            color: [1.0, 0.95, 0.88],
                            intensity: 3.2,
                            range: 40.0,
                            inner_cone: 0.3,
                            outer_cone: 0.6,
                            cast_shadow: true,
                            shadow_bias: 0.002,
                            source_radius: 0.,
                            rect_size: [1., 1.],
                            baked_diffuse: 0.,
                            flicker: 0.,
                        }),
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 3,
                        parent: None,
                        name: "Warm Point Accent".into(),
                        position: [2.4, 2.1, 1.9],
                        rotation: [0.0; 3],
                        scale: [1.0; 3],
                        visible: true,
                        mesh_renderer: None,
                        light: Some(LightToml {
                            kind: LightKind::Point,
                            color: [1.0, 0.62, 0.28],
                            intensity: 6.5,
                            range: 9.0,
                            inner_cone: 0.3,
                            outer_cone: 0.6,
                            cast_shadow: false,
                            shadow_bias: 0.002,
                            source_radius: 0.,
                            rect_size: [1., 1.],
                            baked_diffuse: 0.,
                            flicker: 0.,
                        }),
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 4,
                        parent: None,
                        name: "Cool Spot Rim".into(),
                        position: [-2.8, 3.2, 2.2],
                        rotation: [-0.65, 0.72, 0.0],
                        scale: [1.0; 3],
                        visible: true,
                        mesh_renderer: None,
                        light: Some(LightToml {
                            kind: LightKind::Spot,
                            color: [0.35, 0.74, 1.0],
                            intensity: 8.0,
                            range: 12.0,
                            inner_cone: 0.25,
                            outer_cone: 0.62,
                            cast_shadow: false,
                            shadow_bias: 0.002,
                            source_radius: 0.,
                            rect_size: [1., 1.],
                            baked_diffuse: 0.,
                            flicker: 0.,
                        }),
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 5,
                        parent: None,
                        name: "Main Camera".into(),
                        position: [4.2, 3.3, 6.4],
                        rotation: [0.0; 3],
                        scale: [1.0; 3],
                        visible: true,
                        mesh_renderer: None,
                        light: None,
                        camera: Some(CameraToml {
                            eye: [4.2, 3.3, 6.4],
                            look_at: [0.0, 1.1, 0.0],
                            fov_y: 0.72,
                            near: 0.1,
                            far: 150.0,
                            exposure: 1.05,
                            is_main: true,
                        }),
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 6,
                        parent: None,
                        name: "Courtyard Floor".into(),
                        position: [0.0, 0.0, 0.0],
                        rotation: [0.0; 3],
                        scale: [12.0, 1.0, 12.0],
                        visible: true,
                        mesh_renderer: Some(renderer(
                            &slots,
                            builtin_uids::plane_mesh(),
                            mat_floor,
                            false,
                            true,
                        )),
                        light: None,
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 7,
                        parent: None,
                        name: "Stone Pedestal".into(),
                        position: [0.0, 0.5, 0.0],
                        rotation: [0.0; 3],
                        scale: [1.0; 3],
                        visible: true,
                        mesh_renderer: Some(renderer(&slots, pedestal_uid, mat_stone, true, true)),
                        light: None,
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 8,
                        parent: Some(7),
                        name: "Sculpture Pivot".into(),
                        position: [0.0, 1.25, 0.0],
                        rotation: [0.0; 3],
                        scale: [1.0; 3],
                        visible: true,
                        mesh_renderer: None,
                        light: None,
                        camera: None,
                        environment: None,
                        animator: Some(AnimatorToml {
                            clip: anim_uid,
                            playing: true,
                            looping: true,
                            speed: 1.0,
                        }),
                    },
                    SceneTemplate {
                        id: 9,
                        parent: Some(8),
                        name: "sculpture".into(),
                        position: [0.0, 0.0, 0.0],
                        rotation: [0.0; 3],
                        scale: [1.0; 3],
                        visible: true,
                        mesh_renderer: Some(renderer(&slots, sculpture_uid, mat_gold, true, true)),
                        light: None,
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 10,
                        parent: Some(9),
                        name: "Beacon Crown".into(),
                        position: [0.85, 0.35, 0.0],
                        rotation: [0.0, 0.4, 0.35],
                        scale: [0.36, 0.36, 0.36],
                        visible: true,
                        mesh_renderer: Some(renderer(
                            &slots,
                            beacon_uid,
                            mat_emissive,
                            true,
                            false,
                        )),
                        light: None,
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 11,
                        parent: None,
                        name: "West Stone Column".into(),
                        position: [-2.4, 0.9, -1.1],
                        rotation: [0.0, 0.25, 0.0],
                        scale: [0.65, 1.8, 0.65],
                        visible: true,
                        mesh_renderer: Some(renderer(&slots, pedestal_uid, mat_stone, true, true)),
                        light: None,
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                    SceneTemplate {
                        id: 12,
                        parent: None,
                        name: "East Gold Column".into(),
                        position: [2.4, 0.9, -1.1],
                        rotation: [0.0, -0.25, 0.0],
                        scale: [0.65, 1.8, 0.65],
                        visible: true,
                        mesh_renderer: Some(renderer(&slots, pedestal_uid, mat_gold, true, true)),
                        light: None,
                        camera: None,
                        environment: None,
                        animator: None,
                    },
                ],
            );
            files.insert(
                "assets/scenes/main.scene.toml".into(),
                scene.to_toml_bytes().unwrap(),
            );
            files.insert(
                "project.toml".into(),
                ProjectManifest {
                    name: "Falx Small Scene".into(),
                    engine_version: "0.2".into(),
                    entry_scene: scene_uid,
                    editor_startup_scene: None,
                    default_environment: Some(env_uid),
                    default_font: None,
                }
                .to_toml_bytes()
                .unwrap(),
            );
            let mut settings = RenderSettings::default();
            settings.pak_groups.insert(
                "shared".into(),
                vec!["/assets/textures/".into(), "/assets/env/".into()],
            );
            files.insert(
                "settings/render.toml".into(),
                settings.to_toml_bytes().unwrap(),
            );
            files.insert(
                "gameplay/README.txt".into(),
                b"Place Rust gameplay files here. Each .rs file must define a public Behavior implementing Default and GameplayHost.\n"
                    .to_vec(),
            );

            for (rel, bytes) in files {
                let full = dir.join(&rel);
                if let Some(p) = full.parent() {
                    fs::create_dir_all(p).unwrap();
                }
                fs::write(full, bytes).unwrap();
            }
        }
    }

    #[test]
    fn workspace_examples_load_cook_with_platform_compression_and_pack_multi_fpak() {
        use falx_build::meta::CookPlatform;
        use falx_runtime::fileloader::cooked::CookedPixelFormat;

        let root = workspace_root();

        // A worktree does not contain the ignored local projects. Use a
        // verification copy when supplied, but always cook both real fixtures.
        let examples = std::env::var_os("FALX_TEST_EXAMPLES_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("examples"));
        let pbr = project_assets::load_project_store(&examples.join("pbr")).unwrap();
        let (pbr_cooked, _) = project_assets::cook_store_project(
            pbr.store.as_ref(),
            &pbr.manifest,
            &pbr.registry,
            CookPlatform::Pc,
        )
        .unwrap();
        assert!(pbr_cooked.len() >= 6);

        // Verify examples/small-scene across PC (BC), Android (ASTC), and Web + multi-.fpak!
        let small = project_assets::load_project_store(&examples.join("small-scene")).unwrap();
        let (pc_cooked, _) = project_assets::cook_store_project(
            small.store.as_ref(),
            &small.manifest,
            &small.registry,
            CookPlatform::Pc,
        )
        .unwrap();
        assert!(pc_cooked.values().any(|a| matches!(
            a,
            CookedAsset::Texture(t) if t.format == CookedPixelFormat::Bc7RgbaUnormSrgb
        )));
        assert!(pc_cooked.values().any(|a| matches!(
            a,
            CookedAsset::Texture(t) if t.format == CookedPixelFormat::Bc5RgUnorm
        )));

        let (android_cooked, _) = project_assets::cook_store_project(
            small.store.as_ref(),
            &small.manifest,
            &small.registry,
            CookPlatform::Android,
        )
        .unwrap();
        assert!(android_cooked.values().any(|a| matches!(
            a,
            CookedAsset::Texture(t) if t.format == CookedPixelFormat::Astc4x4UnormSrgb
        )));

        let (paks, library) = project_assets::build_paks_from_store(
            &root,
            small.store.as_ref(),
            &small.manifest,
            &small.settings,
            &small.registry,
            Target::Web,
        )
        .unwrap();
        assert!(paks.contains_key("shared.fpak"));
        assert!(paks.contains_key("game.fpak"));
        let total_variants: usize = library.shaders.iter().map(|s| s.variants.len()).sum();
        assert!(total_variants >= 5);
    }

    #[test]
    fn post_graph_roles_are_in_the_editor_library() {
        let lib = project_assets::editor_shader_library_v2(&workspace_root()).unwrap();
        for role in [
            "pre_depth_opaque",
            "pre_depth_mask",
            "pre_depth_planar_opaque",
            "pre_depth_planar_mask",
            "velocity_opaque",
            "velocity_skinned_opaque",
            "velocity_mask",
            "tiled_lighting",
            "post_ao",
            "post_denoise",
            "post_scatter",
            "post_fog",
            "post_taa",
            "post_histogram",
            "post_adapt",
            "post_lens",
            "post_bokeh",
            "post_dof",
            "post_motion",
            "post_bright",
            "post_down",
            "post_up",
            "post_color",
            "post_final",
        ] {
            assert!(
                lib.shaders
                    .iter()
                    .any(|s| s.variants.iter().any(|v| v.role == role)),
                "missing {role}"
            );
        }
    }

    #[test]
    fn project_custom_shader_compiles_for_web_vulkan_and_editor_compile_endpoint() {
        let root = workspace_root();
        let mut proj = falx_editor::project::DirectoryProject::new("CustomShaderTest");
        let custom_uid = falx_runtime::fileloader::uid::AssetUid::deterministic(
            "falx.shader",
            "/assets/shaders/stylized",
        );

        let shader_toml = format!(
            "uid = \"{}\"\nname = \"TiengenStylized\"\nsource = \"stylized.wesl\"\n",
            custom_uid.to_canonical()
        );
        let custom_wesl = r#"
import falx::surface::{FragmentIn, SurfaceData, default_surface};

@shader(shading_model(default_lit), blend(opaque), cull(back), depth_write(true))
@material_params
struct MaterialParams {
    /// 基础色 | group: 表面 | order: 10
    @default(vec4(1.0, 0.9, 0.8, 1.0))
    @color
    base_color: vec4<f32>,

    /// 粗糙度 | group: 表面 | order: 20
    @default(0.5)
    @range(0.04, 1.0)
    roughness: f32,
};

/// 反照率贴图 | group: 贴图 | order: 20
@material_texture
@srgb
@default_tex(white)
@bind_keyword(USE_ALBEDO)
@sampler(linear_repeat)
var albedo_map: texture_2d<f32>;

/// 启用贴图 | group: 贴图 | order: 10
@keyword
override USE_ALBEDO: bool = false;

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    var c = mat.base_color;
    if (USE_ALBEDO) {
        c *= textureSample(albedo_map, sampler_linear_repeat, in_f.uv0);
    }
    s.base_color = c.rgb;
    s.alpha = c.a;
    s.roughness = mat.roughness;
    return s;
}
"#;

        proj.files.insert(
            "assets/shaders/stylized.shader.toml".into(),
            shader_toml.into_bytes(),
        );
        proj.files.insert(
            "assets/shaders/stylized.wesl".into(),
            custom_wesl.as_bytes().to_vec(),
        );
        proj.rescan().unwrap();

        let mat_uid =
            falx_editor::asset_ops::create_material_asset(&mut proj, "materials", "custom_mat")
                .unwrap();
        let mut mat = falx_editor::asset_ops::read_material_toml(&proj, mat_uid).unwrap();
        mat.shader = Some(custom_uid);
        falx_editor::asset_ops::update_material_asset(&mut proj, mat_uid, mat).unwrap();

        let store = falx_build::store::MemoryWorkspaceStore::from_files(proj.files.clone());
        let web_lib = project_assets::project_shader_library_v2_from_store(
            &root,
            &store,
            &proj.registry,
            Target::Web,
            None,
        )
        .unwrap();
        let web_entry = web_lib
            .shaders
            .iter()
            .find(|s| s.uid == custom_uid)
            .expect("missing custom shader entry in Web FLXSHD02");
        assert_eq!(web_entry.path, "assets/shaders/stylized.shader.toml");
        assert!(
            web_entry.variants.iter().any(|v| v.role == "forward_opaque"),
            "compiled Web library must contain custom shader forward_opaque variants"
        );
        assert!(
            web_entry
                .variants
                .iter()
                .any(|v| v.pass == "gbuffer" && v.role == "deferred"),
            "compiled Web library must contain auto-synthesized deferred gbuffer variants"
        );

        let vk_lib = project_assets::project_shader_library_v2_from_store(
            &root,
            &store,
            &proj.registry,
            Target::Vulkan,
            Some(proj.settings.lighting_path),
        )
        .unwrap();
        let vk_entry = vk_lib
            .shaders
            .iter()
            .find(|s| s.uid == custom_uid)
            .expect("missing custom shader entry in Vulkan FLXSHD02");
        assert!(
            vk_entry.variants.iter().any(|v| v.role == "forward_opaque"),
            "compiled Vulkan library must contain custom shader forward_opaque variants"
        );
        assert!(vk_lib.ui_schemas.is_none(), "release Vulkan build must strip UI schemas");
    }

    #[test]
    fn project_shader_library_includes_skinning_for_web_and_vulkan() {
        let root = workspace_root();
        let proj = falx_editor::project::DirectoryProject::new("SkinningShaderTest");
        let store = falx_build::store::MemoryWorkspaceStore::from_files(proj.files.clone());
        for target in [Target::Web, Target::Vulkan] {
            let lib = project_assets::project_shader_library_v2_from_store(
                &root,
                &store,
                &proj.registry,
                target,
                Some(proj.settings.lighting_path),
            )
            .unwrap();
            let skin = lib
                .shaders
                .iter()
                .flat_map(|s| s.variants.iter())
                .find(|v| v.role == "skinning")
                .unwrap_or_else(|| panic!("missing skinning variant for {target:?}"));
            assert!(
                skin.stages
                    .iter()
                    .any(|s| s.kind == falx_runtime::fileloader::shader::Stage::Compute),
                "skinning variant for {target:?} must have a compute stage"
            );
        }
    }

    #[test]
    #[ignore = "requires DXC from the Windows SDK or FALX_DXC"]
    fn project_shader_library_includes_skinning_for_dx12() {
        let root = workspace_root();
        let proj = falx_editor::project::DirectoryProject::new("SkinningShaderDx12Test");
        let store = falx_build::store::MemoryWorkspaceStore::from_files(proj.files.clone());
        let lib = project_assets::project_shader_library_v2_from_store(
            &root,
            &store,
            &proj.registry,
            Target::Dx12,
            Some(proj.settings.lighting_path),
        )
        .unwrap();
        let skin = lib
            .shaders
            .iter()
            .flat_map(|s| s.variants.iter())
            .find(|v| v.role == "skinning")
            .expect("missing skinning variant for Dx12");
        assert!(skin.stages.iter().any(|s| {
            s.kind == falx_runtime::fileloader::shader::Stage::Compute
                && matches!(
                    lib.blobs.get(s.blob_index as usize).map(|b| &b.payload),
                    Some(falx_runtime::fileloader::shader_v2::StageBlobPayload::Dxil(bytes))
                        if bytes.starts_with(b"DXBC")
                )
        }));
    }
}
