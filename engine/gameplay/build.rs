use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=FALX_GAMEPLAY_SOURCE");
    let path = env::var_os("FALX_GAMEPLAY_SOURCE").map(PathBuf::from).unwrap_or_else(|| {
        let path=PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("empty.rs");
        fs::write(&path,"pub fn create(_: &str) -> Option<Box<dyn falx_runtime::gameplay::GameplayHost>> { None }").unwrap();
        path
    });
    println!("cargo:rerun-if-changed={}", path.display());
    println!("cargo:rustc-env=FALX_GAMEPLAY_GENERATED={}", path.display());
}
