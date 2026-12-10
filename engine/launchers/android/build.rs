use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=FALX_SPIRV_DIR");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    let directory = env::var_os("FALX_SPIRV_DIR").map(PathBuf::from);
    let library = directory.as_ref().map(|path| path.join("shaders.fshader"));
    if let Some(path) = &library {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    let source = if let Some(path) = library.filter(|path| path.is_file()) {
        format!("const RENDER_SHADERS: Option<&[u8]> = Some(include_bytes!({path:?}));\n")
    } else {
        "const RENDER_SHADERS: Option<&[u8]> = None;\n".to_owned()
    };
    fs::write(out.join("built_shaders.rs"), source).expect("write Android SPIR-V includes");
}
