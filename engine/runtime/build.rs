use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    process::Command,
};
fn sources(path: &Path, h: &mut DefaultHasher) {
    let mut entries: Vec<_> = fs::read_dir(path)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for entry in entries {
        if entry.is_dir() {
            sources(&entry, h);
        } else if matches!(
            entry.extension().and_then(|s| s.to_str()),
            Some("rs" | "toml")
        ) {
            entry.hash(h);
            fs::read(entry).unwrap().hash(h);
        }
    }
}
fn main() {
    let mut h = DefaultHasher::new();
    let compiler = Command::new(env::var_os("RUSTC").unwrap())
        .arg("-vV")
        .output()
        .unwrap();
    assert!(compiler.status.success());
    compiler.stdout.hash(&mut h);
    for key in [
        "TARGET",
        "CARGO_CFG_TARGET_FEATURE",
        "CARGO_CFG_PANIC",
        "OPT_LEVEL",
        "DEBUG",
        "CARGO_ENCODED_RUSTFLAGS",
    ] {
        env::var_os(key).hash(&mut h);
    }
    for path in [".", "../macros/component", "../third_party/glam/src"] {
        println!("cargo:rerun-if-changed={path}");
        sources(Path::new(path), &mut h);
    }
    println!("cargo:rerun-if-changed=../../Cargo.lock");
    fs::read("../../Cargo.lock").unwrap().hash(&mut h);
    println!("cargo:rustc-env=FALX_RUNTIME_BUILD={:016x}", h.finish());
}
