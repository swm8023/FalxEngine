use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn track(path: &Path) {
    println!("cargo:rerun-if-changed={}", path.display());
}

fn include_optional_bytes(path: Option<PathBuf>) -> String {
    if let Some(p) = &path {
        track(p);
    }
    path.filter(|p| p.is_file()).map_or_else(
        || "None".into(),
        |p| format!("Some(include_bytes!({p:?}))"),
    )
}

fn main() {
    let directory_variable = if cfg!(feature = "pc-vulkan") {
        "FALX_PC_SPIRV_DIR"
    } else {
        "FALX_DXIL_DIR"
    };
    println!("cargo:rerun-if-env-changed={directory_variable}");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    let directory = env::var_os(directory_variable).map(PathBuf::from);
    let mut source = String::new();

    let render = include_optional_bytes(directory.as_ref().map(|p| p.join("shaders.fshader")));
    source.push_str(&format!(
        "const RENDER_SHADERS: Option<&[u8]> = {render};\n"
    ));

    let compute = include_optional_bytes(directory.as_ref().map(|p| p.join("compute-check.fshader")));
    source.push_str(&format!(
        "const COMPUTE_CHECK_SHADERS: Option<&[u8]> = {compute};\n"
    ));

    let texture = include_optional_bytes(directory.as_ref().map(|p| p.join("texture-check.fshader")));
    source.push_str(&format!(
        "const TEXTURE_CHECK_SHADERS: Option<&[u8]> = {texture};\n"
    ));

    fs::write(out.join("built_shaders.rs"), source).expect("write shader library includes");
}
