use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=FALX_SPIRV_DIR");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    let mut source = String::new();
    let directory = env::var_os("FALX_SPIRV_DIR").map(PathBuf::from);
    let library = directory.as_ref().map(|path| path.join("shaders.fshader"));
    if let Some(path) = &library {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    if let Some(path) = library.filter(|path| path.is_file()) {
        source.push_str(&format!(
            "const RENDER_SHADERS: Option<&[u8]> = Some(include_bytes!({path:?}));\n"
        ));
    } else {
        source.push_str("const RENDER_SHADERS: Option<&[u8]> = None;\n");
    }
    for (name, file) in [
        ("VERTEX", "primitive.vs.spv"),
        ("FRAGMENT", "primitive.fs.spv"),
    ] {
        if let Some(directory) = &directory {
            let path = directory.join(file);
            println!("cargo:rerun-if-changed={}", path.display());
            let bytes =
                fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            assert!(
                bytes.len() >= 20 && bytes.len().is_multiple_of(4),
                "invalid SPIR-V size"
            );
            let words: Vec<_> = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|word| u32::from_le_bytes(*word))
                .collect();
            assert_eq!(words[0], 0x0723_0203, "invalid SPIR-V magic");
            source.push_str(&format!(
                "const {name}: Option<&[u32]> = Some(&{words:?});\n"
            ));
        } else {
            source.push_str(&format!("const {name}: Option<&[u32]> = None;\n"));
        }
    }
    fs::write(out.join("built_shaders.rs"), source).expect("write Android SPIR-V includes");
}
