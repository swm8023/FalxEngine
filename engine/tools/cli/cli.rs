mod android_build;
mod export;
mod project_assets;
mod web_build;

use export::Target;
use falx_editor::project::Project;
use falx_runtime::foundation::log;
use falx_runtime::platform::http_server as server;
use falx_shader_build as shader_build;
use std::{env, error::Error, ffi::OsString, fs, path::PathBuf, process::ExitCode};
type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Editor,
    Build,
    Serve,
    Export,
    Pack,
    Inspect,
}

#[derive(Debug, PartialEq, Eq)]
struct Options {
    action: Action,
    port: u16,
    directory: Option<PathBuf>,
    platform: Option<Target>,
    project: Option<PathBuf>,
    output: Option<PathBuf>,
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
            Some("build") => {
                args.next();
                Action::Build
            }
            Some("serve") => {
                args.next();
                Action::Serve
            }
            Some("export") => {
                args.next();
                Action::Export
            }
            Some("pack") => {
                args.next();
                Action::Pack
            }
            Some("inspect") => {
                args.next();
                Action::Inspect
            }
            _ => Action::Editor,
        };
        let mut result = Self {
            action,
            port: 8810,
            directory: None,
            platform: None,
            project: None,
            output: None,
            help: false,
        };
        while let Some(argument) = args.next() {
            match argument.to_str() {
                Some("--help" | "-h" | "help") => result.help = true,
                Some("--port") if matches!(action, Action::Editor | Action::Serve) => {
                    let value = args.next().ok_or("--port requires a number")?;
                    result.port = value
                        .to_str()
                        .ok_or("invalid port")?
                        .parse()
                        .map_err(|_| "--port must be between 0 and 65535")?;
                }
                Some("--directory") if matches!(action, Action::Serve | Action::Pack) => {
                    result.directory =
                        Some(args.next().ok_or("--directory requires a path")?.into())
                }
                Some("--platform") if matches!(action, Action::Export | Action::Inspect) => {
                    let target = args
                        .next()
                        .ok_or("--platform requires web, dx12 or android")?;
                    result.platform = Some(Target::parse(
                        target.to_str().ok_or("invalid export target")?,
                    )?);
                }
                Some("--project") if matches!(action, Action::Export | Action::Inspect) => {
                    result.project = Some(args.next().ok_or("--project requires a path")?.into())
                }
                Some("--output") if matches!(action, Action::Export | Action::Pack) => {
                    result.output = Some(args.next().ok_or("--output requires a path")?.into())
                }
                _ => return Err(format!("unknown argument: {}", argument.to_string_lossy()).into()),
            }
        }
        if action == Action::Export
            && !result.help
            && (result.platform.is_none() || result.project.is_none() || result.output.is_none())
        {
            return Err("export requires --platform <web|dx12|vulkan|android> --project <project.falx> --output <game.zip|game.apk>".into());
        }
        if !result.help
            && action == Action::Pack
            && (result.directory.is_none() || result.output.is_none())
        {
            return Err(
                "pack requires --directory <project directory> --output <project.falx>".into(),
            );
        }
        if !result.help && action == Action::Inspect && result.project.is_none() {
            return Err(
                "inspect requires --project <project.falx> [--platform <web|dx12|vulkan|android>]"
                    .into(),
            );
        }
        Ok(result)
    }
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|path| path.join("engine").is_dir() && path.join("Cargo.toml").is_file())
        .expect("CLI belongs to the FalxEngine workspace")
        .to_owned()
}

fn run() -> Result<()> {
    let options = Options::parse(env::args_os().skip(1))?;
    if options.help {
        println!(
            "Falx CLI\n\n  cargo run                           Build and start the local editor\n  cargo run -- editor [--port 8810]    Build and start the local editor\n  cargo run -- build                   Build Web editor files\n  cargo run -- serve --directory DIR   Serve a static directory\n  cargo run -- pack --directory DIR --output <project.falx>\n  cargo run -- inspect --project <project.falx> [--platform <web|dx12|vulkan|android>]\n  cargo run -- export --platform <web|dx12|vulkan|android> --project <project.falx> --output <game.zip|game.apk>\n\nUse --port 0 to choose an available local port."
        );
        return Ok(());
    }
    let root = workspace_root();
    let editor_directory = root.join("dist/editor");
    match options.action {
        Action::Pack => {
            let project = project_assets::pack(&root, &options.directory.unwrap())?;
            let output = options.output.unwrap();
            export::save(&output, &project.encode()?)?;
            println!("Packed project to {}", output.display());
        }
        Action::Inspect => {
            let project = Project::decode(&fs::read(options.project.unwrap())?)?;
            let target = options.platform.unwrap_or(Target::Web);
            let library = project_assets::library(&root, &project, target.shader_target())?;
            println!(
                "{target_name}: {count} shader variants",
                target_name = target.name(),
                count = library.variants.len()
            );
            for item in &library.variants {
                println!("{} / {} {:?}", item.shader, item.pass, item.values);
            }
        }
        Action::Export => {
            let target = options.platform.unwrap();
            let project = Project::decode(&fs::read(options.project.unwrap())?)?;
            let output = options.output.unwrap();
            let bytes = export::bundle(&root, target, &project)
                .map_err(|e| format!("{} export failed: {e}", target.name()))?;
            export::save(&output, &bytes)?;
            println!("Exported {} game to {}", target.name(), output.display());
        }
        Action::Build => web_build::editor(&root)?,
        Action::Serve => {
            server::serve(&options.directory.unwrap_or(editor_directory), options.port)?
        }
        Action::Editor => {
            web_build::editor(&root)?;
            let server = server::StaticServer::bind(&editor_directory, options.port)?;
            println!(
                "Serving {} at http://{}",
                editor_directory.display(),
                server.address()
            );
            server.run_editor(move |route, bytes| export::request(&root, route, &bytes))?;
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
    fn export_requires_a_target_project_and_output() {
        let options = args(&[
            "export",
            "--platform",
            "dx12",
            "--project",
            "game.falx",
            "--output",
            "game.zip",
        ])
        .unwrap();
        assert_eq!(options.platform, Some(Target::Dx12));
        assert_eq!(options.project, Some(PathBuf::from("game.falx")));
        assert_eq!(options.output, Some(PathBuf::from("game.zip")));
        let apk = args(&[
            "export",
            "--platform",
            "android",
            "--project",
            "game.falx",
            "--output",
            "game.apk",
        ])
        .unwrap();
        assert_eq!(apk.platform, Some(Target::Android));
        let vulkan = args(&[
            "export",
            "--platform",
            "vulkan",
            "--project",
            "game.falx",
            "--output",
            "game.zip",
        ])
        .unwrap();
        assert_eq!(vulkan.platform, Some(Target::Vulkan));
        assert!(args(&["export", "--platform", "web"]).is_err());
        assert!(args(&["export", "--platform", "unknown"]).is_err());
    }
}
