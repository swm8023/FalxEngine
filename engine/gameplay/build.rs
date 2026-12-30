use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=FALX_GAMEPLAY_SOURCE");
    let path = env::var_os("FALX_GAMEPLAY_SOURCE").map(PathBuf::from).unwrap_or_else(|| {
        let path=PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("empty.rs");
        fs::write(&path,"pub fn create(_: &str) -> Option<Box<dyn falx_runtime::gameplay::GameplayHost>> { None }").unwrap();
        path
    });
    println!("cargo:rerun-if-changed={}", path.display());
    // Standalone script harnesses can still supply a factory-only project.rs.
    println!("cargo:rustc-check-cfg=cfg(falx_project_volumes)");
    if path.with_file_name("volumes.json").is_file() {
        println!("cargo:rustc-cfg=falx_project_volumes");
    }
    println!("cargo:rustc-env=FALX_GAMEPLAY_GENERATED={}", path.display());
}
