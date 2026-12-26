// Version the shader cook by compiler inputs, independently of the editor executable.
use std::{
    collections::hash_map::DefaultHasher,
    fs,
    hash::{Hash, Hasher},
};

fn main() {
    let mut hash = DefaultHasher::new();
    for path in [
        "lib.rs",
        "v2.rs",
        "v2/inputs.rs",
        "frontend.rs",
        "stripper.rs",
        "synthesize.rs",
        "scope.rs",
        "assets.rs",
        "assets/native.rs",
        "assets/source.rs",
        "assets/reflection.rs",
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
