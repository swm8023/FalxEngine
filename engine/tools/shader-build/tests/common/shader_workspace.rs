//! Isolated built-in sources and backend shader caches for offscreen tests.
use std::path::{Path, PathBuf};
pub fn prepare(id: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let scratch = root
        .join("build/verification/gpu-driven-render-v1")
        .join(id);
    for sub in ["system", "surface", "include", "internal"] {
        for file in std::fs::read_dir(root.join("engine/assets/shaders").join(sub)).unwrap() {
            let path = file.unwrap().path();
            if path.is_file() {
                let name = path.file_name().unwrap().to_str().unwrap();
                let dest = scratch.join("engine/assets/shaders").join(sub);
                std::fs::create_dir_all(&dest).unwrap();
                let output = dest.join(name);
                if std::fs::read(&output).ok().as_ref() != Some(&std::fs::read(&path).unwrap()) {
                    std::fs::copy(&path, output).unwrap();
                }
            }
        }
    }
    scratch
}
