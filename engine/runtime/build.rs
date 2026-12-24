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
// Keep the original cfg gates local to the runtime build. In particular,
// The parallel flag enables thread-local queues. Cargo controls ECS scheduling.
fn bevy_cfg() {
    println!("cargo:rustc-check-cfg=cfg(docsrs_dep)");
    println!(
        r#"cargo:rustc-check-cfg=cfg(feature, values("std", "alloc", "parallel", "web", "falx_monitor", "futures-lite"))"#
    );
    for flag in ["std", "alloc", "parallel"] {
        println!("cargo:rustc-cfg=feature=\"{flag}\"");
    }
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        println!("cargo:rustc-cfg=feature=\"web\"");
    } else {
        println!(r#"cargo:rustc-cfg=feature="futures-lite""#);
    }
    if cfg!(feature = "ecs-monitor") {
        println!(r#"cargo:rustc-cfg=feature="falx_monitor""#);
    }
}

fn main() {
    bevy_cfg();
    let mut h = DefaultHasher::new();
    let compiler = Command::new(env::var_os("RUSTC").unwrap())
        .arg("-vV")
        .output()
        .unwrap();
    assert!(compiler.status.success());
    compiler.stdout.hash(&mut h);
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("wasm32") {
        cfg!(feature = "multi_threaded").hash(&mut h);
    }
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
    for path in [
        ".",
        "../macros/component",
        "../macros/bevy_ecs_macros/Cargo.toml",
        "../macros/bevy_ecs_macro_logic/Cargo.toml",
        "../macros/bevy_macro_utils/Cargo.toml",
        "../third_party/glam/src",
    ] {
        println!("cargo:rerun-if-changed={path}");
        if Path::new(path).is_dir() {
            sources(Path::new(path), &mut h);
        } else {
            fs::read(path).unwrap().hash(&mut h);
        }
    }
    println!("cargo:rerun-if-changed=../../Cargo.lock");
    fs::read("../../Cargo.lock").unwrap().hash(&mut h);
    println!("cargo:rustc-env=FALX_RUNTIME_BUILD={:016x}", h.finish());
}
