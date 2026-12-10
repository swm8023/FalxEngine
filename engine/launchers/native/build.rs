use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn track(path: &Path) {
    println!("cargo:rerun-if-changed={}", path.display());
}

fn stage(path: &Path) -> String {
    track(path);
    assert!(path.is_file(), "missing offline shader {}", path.display());
    if cfg!(feature = "pc-vulkan") {
        let bytes = fs::read(path).expect("read offline SPIR-V");
        let (words, remainder) = bytes.as_chunks::<4>();
        assert!(
            words.len() >= 5 && remainder.is_empty(),
            "invalid SPIR-V size in {}",
            path.display()
        );
        let words: Vec<_> = words.iter().copied().map(u32::from_le_bytes).collect();
        assert_eq!(
            words[0],
            0x0723_0203,
            "invalid SPIR-V magic in {}",
            path.display()
        );
        format!("&{words:?}")
    } else {
        format!("include_bytes!({path:?})")
    }
}

fn main() {
    let (directory_variable, extension, fragment_suffix) = if cfg!(feature = "pc-vulkan") {
        ("FALX_PC_SPIRV_DIR", "spv", "fs")
    } else {
        ("FALX_DXIL_DIR", "dxil", "ps")
    };
    println!("cargo:rerun-if-env-changed={directory_variable}");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    let directory = env::var_os(directory_variable).map(PathBuf::from);
    let mut source = String::new();

    let library = directory.as_ref().map(|path| path.join("shaders.fshader"));
    if let Some(path) = &library {
        track(path);
    }
    let library = library.filter(|path| path.is_file()).map_or_else(
        || "None".into(),
        |path| format!("Some(include_bytes!({path:?}))"),
    );
    source.push_str(&format!(
        "const RENDER_SHADERS: Option<&[u8]> = {library};\n"
    ));

    let compute = directory.as_ref().map_or_else(
        || "None".into(),
        |path| {
            format!(
                "Some({})",
                stage(&path.join(format!("compute-check.{extension}")))
            )
        },
    );
    source.push_str(&format!(
        "const COMPUTE_CHECK: Option<&EmbeddedStage> = {compute};\n"
    ));

    for (name, shader) in [
        ("PRIMITIVE", "primitive"),
        ("TEXTURE_CHECK", "texture-check"),
    ] {
        let stages = directory.as_ref().map_or_else(
            || "None".into(),
            |path| {
                let vertex = stage(&path.join(format!("{shader}.vs.{extension}")));
                let fragment = stage(&path.join(format!("{shader}.{fragment_suffix}.{extension}")));
                format!("Some(({vertex}, {fragment}))")
            },
        );
        source.push_str(&format!(
            "const {name}: Option<(&EmbeddedStage, &EmbeddedStage)> = {stages};\n"
        ));
    }
    fs::write(out.join("built_shaders.rs"), source).expect("write shader stage includes");
}
