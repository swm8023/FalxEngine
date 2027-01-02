// Version the shader cook by compiler inputs, independently of the editor executable.
// Also auto-discover built-in system and internal shader manifests so adding a
// `.shader.toml` under `engine/assets/shaders/{system,internal}/` registers it
// automatically without maintaining a second hardcoded list in `lib.rs`.
use std::{
    collections::hash_map::DefaultHasher,
    env, fs,
    hash::{Hash, Hasher},
    path::Path,
};

fn discover_manifests(dir: &Path, logical_prefix: &str) -> Vec<String> {
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut manifests = Vec::new();
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display())) {
        let entry = entry.unwrap();
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if name.ends_with(".shader.toml") {
            manifests.push(format!("{logical_prefix}/{name}"));
        }
    }
    manifests.sort();
    manifests
}

fn format_const(name: &str, items: &[String]) -> String {
    let mut out = format!("pub const {name}: &[&str] = &[\n");
    for item in items {
        out.push_str(&format!("    {item:?},\n"));
    }
    out.push_str("];\n");
    out
}

fn main() {
    let system_manifests =
        discover_manifests(Path::new("../../assets/shaders/system"), "engine/system");
    let internal_manifests =
        discover_manifests(Path::new("../../assets/shaders/internal"), "engine/internal");

    let out_dir = env::var("OUT_DIR").unwrap();
    let generated = format!(
        "/// Auto-discovered list of built-in engine system/compute/post/skybox/ui manifests.\n{}\n/// Auto-discovered list of built-in internal verification/debug manifests.\n{}",
        format_const("BUILTIN_SYSTEM_SHADERS", &system_manifests),
        format_const("BUILTIN_INTERNAL_SHADERS", &internal_manifests),
    );
    fs::write(Path::new(&out_dir).join("builtin_shaders.rs"), &generated).unwrap();

    let mut hash = DefaultHasher::new();
    generated.hash(&mut hash);
    for path in [
        "lib.rs",
        "v2.rs",
        "v2/inputs.rs",
        "v2/cluster.rs",
        "frontend.rs",
        "stripper.rs",
        "synthesize.rs",
        "scope.rs",
        "assets.rs",
        "assets/native.rs",
        "Cargo.toml",
        "../../../Cargo.lock",
        "../../runtime/fileloader/shader.rs",
        "../../runtime/fileloader/shader_v2.rs",
    ] {
        println!("cargo:rerun-if-changed={path}");
        fs::read(path).unwrap().hash(&mut hash);
    }
    println!(
        "cargo:rustc-env=FALX_SHADER_BUILD_ID={:016x}",
        hash.finish()
    );
}
