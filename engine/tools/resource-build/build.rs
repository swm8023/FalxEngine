use std::path::Path;

fn main() {
    // Only the local integration tests read these files. In particular the
    // College Office behavior and HUD are included by rustc at compile time.
    println!("cargo:rerun-if-changed=build.rs");
    let examples = Path::new("../../../examples");
    let available = |file: &str| {
        let path = examples.join(file);
        if path.is_file() {
            println!("cargo:rerun-if-changed={}", path.display());
            true
        } else {
            false
        }
    };
    let hud = available("college-office/assets/ui/roam.ui.toml");
    let college = hud
        && available("college-office/gameplay/roam.rs")
        && available("college-office/gameplay/roam.rs.meta")
        && available("college-office/assets/ui/tour_sc.ttf")
        && available("college-office/assets/ui/tour_sc.ttf.meta");
    let scenes = hud
        && available("gameplay-ui-demo/project.toml")
        && available("small-scene/project.toml")
        && available("pbr/project.toml");
    let documents = scenes
        && college
        && available("shader-material-v2-demo/project.toml")
        && available("world-streaming-demo/project.toml");
    for (name, enabled) in [
        ("local_college_roam", college),
        ("local_scene_examples", scenes),
        ("local_document_examples", documents),
    ] {
        println!("cargo:rustc-check-cfg=cfg({name})");
        if enabled {
            println!("cargo:rustc-cfg={name}");
        }
    }
}
