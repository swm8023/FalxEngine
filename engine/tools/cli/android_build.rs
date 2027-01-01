use crate::{Result, export::Target, project_assets};
use falx_build::{
    project::{ProjectManifest, RenderSettings},
    registry::AssetRegistry,
    store::WorkspaceStore,
};
use falx_runtime::fileloader::{
    shader::Stage,
    shader_v2::{ShaderDomain, ShaderLibraryV2, StageBlob, StageBlobPayload},
    uid::builtin_uids,
};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

const RUST_TARGET: &str = "aarch64-linux-android";
const MIN_SDK: &str = "24";
const TARGET_SDK: &str = "35";
const LIB_NAME: &str = "falx_android";

/// Collects fragment SPIR-V blob indices eligible for offline `spirv-opt -O` on Android:
/// all `ShaderDomain::Surface` shaders (built-in and custom project shaders) plus
/// `deferred_lighting`, avoiding Mali-G710 driver hangs while keeping reflection layouts intact.
fn collect_android_opt_blob_indices(library: &ShaderLibraryV2) -> std::collections::BTreeSet<usize> {
    let mut target_blobs = std::collections::BTreeSet::new();
    for entry in &library.shaders {
        let is_surface = entry.domain == ShaderDomain::Surface
            || entry.uid == builtin_uids::lit_shader()
            || entry.path == project_assets::LIT;
        let is_deferred_lighting = entry.uid == builtin_uids::deferred_lighting_shader()
            || entry.path == "engine/system/deferred-lighting.shader.toml"
            || entry.variants.iter().any(|v| v.role == "tiled_lighting");
        if !is_surface && !is_deferred_lighting {
            continue;
        }
        for variant in &entry.variants {
            for stage in &variant.stages {
                if stage.kind == Stage::Fragment {
                    target_blobs.insert(stage.blob_index as usize);
                }
            }
        }
    }
    target_blobs
}

struct Sdk {
    android_jar: PathBuf,
    tools: PathBuf,
    clang: PathBuf,
    spirv_opt: PathBuf,
}

impl Sdk {
    fn find() -> Result<Self> {
        let sdk = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
            .into_iter()
            .filter_map(env::var_os)
            .map(PathBuf::from)
            .chain(env::var_os("LOCALAPPDATA").map(|path| PathBuf::from(path).join("Android/Sdk")))
            .find(|path| path.is_dir())
            .ok_or("Android SDK not found. Set ANDROID_HOME to the installed SDK")?;
        let android_jar = sdk
            .join("platforms")
            .join(format!("android-{TARGET_SDK}"))
            .join("android.jar");
        if !android_jar.is_file() {
            return Err(format!(
                "Android SDK Platform {TARGET_SDK} is missing from {}",
                sdk.display()
            )
            .into());
        }
        let tools = newest_matching(&sdk.join("build-tools"), |dir| {
            dir.join(executable("aapt2")).is_file()
                && dir.join(executable("zipalign")).is_file()
                && dir.join("lib/apksigner.jar").is_file()
        })
        .ok_or("Android SDK Build-Tools with aapt2, zipalign and apksigner are required")?;
        let host = if cfg!(windows) {
            "windows-x86_64"
        } else if cfg!(target_os = "macos") {
            "darwin-x86_64"
        } else {
            "linux-x86_64"
        };
        let clang_path = |ndk: &Path| {
            ndk.join("toolchains/llvm/prebuilt")
                .join(host)
                .join("bin")
                .join(executable("clang"))
        };
        let ndk = if let Some(path) = env::var_os("ANDROID_NDK_HOME") {
            PathBuf::from(path)
        } else {
            newest_matching(&sdk.join("ndk"), |path| clang_path(path).is_file())
                .ok_or("Android NDK not found. Install it in the SDK or set ANDROID_NDK_HOME")?
        };
        let clang = clang_path(&ndk);
        if !clang.is_file() {
            return Err(format!("Android NDK linker missing: {}", clang.display()).into());
        }
        Ok(Self {
            android_jar,
            tools,
            clang,
            spirv_opt: ndk
                .join("shader-tools")
                .join(host)
                .join(executable("spirv-opt")),
        })
    }

    // Mali-G710 and similar mobile Vulkan drivers can fail or compile slowly inside
    // vkCreateGraphicsPipelines on unoptimized Naga fragment modules. Optimize offline
    // across all Surface shaders (built-in and custom) plus `deferred_lighting`, preserving
    // reflected descriptor layouts.
    fn optimize_shaders(&self, dir: &Path, library: &mut ShaderLibraryV2) -> Result<()> {
        if !self.spirv_opt.is_file() {
            eprintln!("NDK spirv-opt unavailable, using unoptimized Android shaders");
            return Ok(());
        }
        let file = dir.join("android_opt.spv");
        let target_blobs = collect_android_opt_blob_indices(library);
        for blob_idx in target_blobs {
            let Some(blob) = library.blobs.get_mut(blob_idx) else {
                continue;
            };
            if let StageBlobPayload::Spirv(words) = &blob.payload {
                fs::write(
                    &file,
                    words
                        .iter()
                        .flat_map(|w| w.to_le_bytes())
                        .collect::<Vec<_>>(),
                )?;
                command(
                    "optimizing Android SPIR-V shader",
                    Command::new(&self.spirv_opt)
                        .arg("-O")
                        .arg(&file)
                        .arg("-o")
                        .arg(&file),
                )?;
                let bytes = fs::read(&file)?;
                if !bytes.starts_with(&0x07230203_u32.to_le_bytes()) || bytes.len() % 4 != 0 {
                    return Err("invalid spirv-opt output".into());
                }
                let optimized: Vec<u32> = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| u32::from_le_bytes(*b))
                    .collect();
                *blob = StageBlob::from_spirv(optimized);
            }
        }
        Ok(())
    }

    fn build_library(
        &self,
        root: &Path,
        shaders: Option<&Path>,
        enable_profiler: bool,
        binding: Option<&str>,
        source: Option<&Path>,
    ) -> Result<PathBuf> {
        let mut flags = env::var_os("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
        if !flags.is_empty() {
            flags.push("\u{1f}");
        }
        flags.push(format!(
            "-Clink-arg=--target={RUST_TARGET}{MIN_SDK}\u{1f}-Clink-arg=-Wl,-z,max-page-size=16384"
        ));
        let target = crate::web_build::cargo_target_dir(root);
        let mut cmd = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        cmd.current_dir(root)
            .args([
                "build",
                "--locked",
                "--release",
                "--target",
                RUST_TARGET,
                "-p",
                if shaders.is_some() {
                    "falx-android"
                } else {
                    "falx-gameplay"
                },
                "--target-dir",
            ])
            .arg(&target)
            .env("CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER", &self.clang)
            .env("CARGO_ENCODED_RUSTFLAGS", flags)
            .env("CC_aarch64_linux_android", &self.clang)
            .env(
                "CFLAGS_aarch64_linux_android",
                format!("--target={RUST_TARGET}{MIN_SDK}"),
            )
            .env(
                "AR_aarch64_linux_android",
                self.clang.with_file_name(executable("llvm-ar")),
            )
            .env_remove("FALX_SPIRV_DIR");
        if binding.is_some() || shaders.is_none() {
            crate::gameplay::native_cloud_profile(&mut cmd);
        }
        if let Some(dir) = shaders {
            if binding.is_some() {
                cmd.args(["--no-default-features", "--features", "remote-gameplay"]);
            } else {
                cmd.env("FALX_SPIRV_DIR", dir);
            }
        } else {
            // Include the player in the graph. android-activity and JNI enable
            // transitive features that affect Rust type identity inside the SO.
            cmd.args([
                "-p",
                "falx-android",
                "--no-default-features",
                "--features",
                "falx-android/remote-gameplay,falx-gameplay/module,falx-gameplay/wgpu-backend",
            ]);
        }
        crate::export::bind_player(&mut cmd, binding);
        crate::gameplay::configure(&mut cmd, source);
        if enable_profiler {
            cmd.args(["--features", "profiler"]);
        }
        command("building ARM64 Android player", &mut cmd)?;
        Ok(target
            .join(RUST_TARGET)
            .join("release")
            .join(if shaders.is_some() {
                "libfalx_android.so"
            } else {
                "libfalx_gameplay.so"
            }))
    }
}

pub fn gameplay(root: &Path, source: &Path, profiler: bool) -> Result<Vec<u8>> {
    Ok(fs::read(Sdk::find()?.build_library(
        root,
        None,
        profiler,
        None,
        Some(source),
    )?)?)
}

pub fn optimize_shaders(stage: &Path, library: &mut ShaderLibraryV2) -> Result<()> {
    Sdk::find()?.optimize_shaders(stage, library)
}

fn newest_matching(parent: &Path, suitable: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    fs::read_dir(parent)
        .ok()?
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| suitable(path))
        .max_by_key(|path| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .split('.')
                .map(|part| part.parse::<u32>().unwrap_or_default())
                .collect::<Vec<_>>()
        })
}

fn executable(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

fn command(stage: &str, process: &mut Command) -> Result<()> {
    let output = process.output().map_err(|e| format!("{stage}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{stage} ({}): {}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(())
}

fn app_id(name: &str) -> String {
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("org.falxengine.game.p{hash:016x}")
}

fn label_resource(name: &str) -> String {
    let label = name
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    format!("<resources><string name=\"falx_app_name\">&quot;{label}&quot;</string></resources>")
}

fn styles_base_xml() -> &'static str {
    r#"<resources>
    <style name="FalxTheme" parent="@android:style/Theme.NoTitleBar.Fullscreen">
        <item name="android:windowNoTitle">true</item>
        <item name="android:windowFullscreen">true</item>
    </style>
</resources>
"#
}

fn styles_v28_xml() -> &'static str {
    r#"<resources>
    <style name="FalxTheme" parent="@android:style/Theme.NoTitleBar.Fullscreen">
        <item name="android:windowNoTitle">true</item>
        <item name="android:windowFullscreen">true</item>
        <item name="android:windowLayoutInDisplayCutoutMode">shortEdges</item>
    </style>
</resources>
"#
}

fn manifest(name: &str, network: bool) -> String {
    let id = app_id(name);
    let internet_perm = if network {
        "\n    <uses-permission android:name=\"android.permission.INTERNET\"/>"
    } else {
        ""
    };
    format!(
        r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="{id}" android:versionCode="1" android:versionName="1.0">{internet_perm}
    <uses-feature android:name="android.hardware.vulkan.version" android:version="4194304" android:required="true"/>
    <application android:label="@string/falx_app_name" android:hasCode="false" android:debuggable="true" android:extractNativeLibs="false">
        <activity android:name="android.app.NativeActivity" android:exported="true"
            android:theme="@style/FalxTheme"
            android:configChanges="orientation|screenSize|screenLayout|keyboardHidden|density">
            <meta-data android:name="android.app.lib_name" android:value="{LIB_NAME}"/>
            <intent-filter>
                <action android:name="android.intent.action.MAIN"/>
                <category android:name="android.intent.category.LAUNCHER"/>
            </intent-filter>
        </activity>
    </application>
</manifest>
"#
    )
}

fn debug_key(root: &Path, stage: &Path) -> Result<PathBuf> {
    let keys = root.join("build/android-signing");
    fs::create_dir_all(&keys)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(keys.join("key.lock"))?;
    lock.lock()?;
    let key = keys.join("debug.keystore");
    if !key.is_file() {
        let pending = stage.join("debug.keystore");
        command(
            "creating Android debug signing key",
            Command::new(executable("keytool"))
                .args(["-genkeypair", "-keystore"])
                .arg(&pending)
                .args([
                    "-storetype",
                    "PKCS12",
                    "-storepass",
                    "android",
                    "-keypass",
                    "android",
                    "-alias",
                    "androiddebugkey",
                    "-keyalg",
                    "RSA",
                    "-keysize",
                    "2048",
                    "-validity",
                    "10000",
                    "-dname",
                    "CN=Android Debug,O=Android,C=US",
                ]),
        )?;
        fs::rename(pending, &key)?;
    }
    Ok(key)
}

fn assemble_apk(
    base: &Path,
    output: &Path,
    library: &Path,
    paks: &BTreeMap<String, Vec<u8>>,
    boot_json: &[u8],
    profiler_toml: Option<&str>,
) -> Result<()> {
    let mut resources = ZipArchive::new(File::open(base)?)?;
    let mut apk = ZipWriter::new(File::create(output)?);
    for index in 0..resources.len() {
        apk.raw_copy_file(resources.by_index_raw(index)?)?;
    }
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    apk.start_file(format!("lib/arm64-v8a/lib{LIB_NAME}.so"), stored)?;
    io::copy(&mut File::open(library)?, &mut apk)?;
    apk.start_file("assets/boot.json", stored)?;
    apk.write_all(boot_json)?;
    if !paks.is_empty() {
        apk.start_file("assets/paks.json", stored)?;
        apk.write_all(&project_assets::paks_manifest_json(paks))?;
    }
    if let Some(toml) = profiler_toml {
        apk.start_file("assets/profiler.toml", stored)?;
        apk.write_all(toml.as_bytes())?;
    }
    for (pak_name, pak_bytes) in paks {
        apk.start_file(format!("assets/{pak_name}"), stored)?;
        apk.write_all(pak_bytes)?;
    }
    crate::export::add_notices(&mut apk, "assets/")?;
    apk.finish()?;
    Ok(())
}

pub fn bundle_from_store(
    root: &Path,
    stage: &Path,
    store: &dyn WorkspaceStore,
    manifest_info: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
    opts: crate::export::ExportOptions,
) -> Result<Vec<u8>> {
    let sdk = Sdk::find()?;
    let shaders = stage.join("spirv");
    fs::create_dir_all(&shaders)?;
    let project_assets::ExportAssets {
        paks,
        mut library,
        boot_json,
        binding,
    } = project_assets::export_assets(
        root,
        store,
        manifest_info,
        settings,
        registry,
        Target::Android,
        opts.cloud
            .map(|(addr, source)| (addr, crate::native_project::project_id(&source))),
    )?;
    if binding.is_none() {
        sdk.optimize_shaders(&shaders, &mut library)?;
        fs::write(shaders.join("shaders.fshader"), library.encode()?)?;
    }
    let source = if binding.is_none() {
        crate::gameplay::source(root, store, registry)?
    } else {
        None
    };
    let library = sdk.build_library(
        root,
        Some(&shaders),
        opts.profiler,
        binding.as_deref(),
        source.as_deref(),
    )?;
    let manifest_file = stage.join("AndroidManifest.xml");
    let base = stage.join("base.apk");
    let raw = stage.join("raw.apk");
    let aligned = stage.join("aligned.apk");
    let signed = stage.join("signed.apk");
    let resources = stage.join("res");
    let compiled_resources = stage.join("resources.zip");
    fs::create_dir_all(resources.join("values"))?;
    fs::create_dir_all(resources.join("values-v28"))?;
    fs::write(
        resources.join("values/strings.xml"),
        label_resource(&manifest_info.name),
    )?;
    fs::write(resources.join("values/styles.xml"), styles_base_xml())?;
    fs::write(resources.join("values-v28/styles.xml"), styles_v28_xml())?;
    fs::write(
        &manifest_file,
        manifest(&manifest_info.name, opts.profiler || binding.is_some()),
    )?;
    let aapt2 = sdk.tools.join(executable("aapt2"));
    command(
        "compiling Android resources",
        Command::new(&aapt2)
            .arg("compile")
            .arg("--dir")
            .arg(&resources)
            .arg("-o")
            .arg(&compiled_resources),
    )?;
    command(
        "linking Android manifest",
        Command::new(&aapt2)
            .args(["link", "-o"])
            .arg(&base)
            .arg("--manifest")
            .arg(&manifest_file)
            .arg("-I")
            .arg(&sdk.android_jar)
            .args([
                "--min-sdk-version",
                MIN_SDK,
                "--target-sdk-version",
                TARGET_SDK,
            ])
            .arg(&compiled_resources),
    )?;
    let profiler_toml = opts.profiler.then(|| {
        falx_runtime::profiler::remote::ProfilerListenConfig {
            host: "0.0.0.0".into(),
            port: opts
                .profiler_port
                .unwrap_or(falx_runtime::profiler::remote::DEFAULT_PROFILER_PORT),
            enabled: true,
        }
        .to_toml()
    });
    assemble_apk(
        &base,
        &raw,
        &library,
        &paks,
        &boot_json,
        profiler_toml.as_deref(),
    )?;
    let zipalign = sdk.tools.join(executable("zipalign"));
    command(
        "aligning Android APK",
        Command::new(&zipalign)
            .args(["-P", "16", "4"])
            .arg(&raw)
            .arg(&aligned),
    )?;
    let key = debug_key(root, stage)?;
    let signer = sdk.tools.join("lib/apksigner.jar");
    command(
        "signing Android APK",
        Command::new(executable("java"))
            .arg("-jar")
            .arg(&signer)
            .args(["sign", "--ks"])
            .arg(&key)
            .args([
                "--ks-key-alias",
                "androiddebugkey",
                "--ks-pass",
                "pass:android",
                "--key-pass",
                "pass:android",
                "--out",
            ])
            .arg(&signed)
            .arg(&aligned),
    )?;
    command(
        "verifying Android APK signature",
        Command::new(executable("java"))
            .arg("-jar")
            .arg(&signer)
            .arg("verify")
            .arg(&signed),
    )?;
    command(
        "verifying Android APK alignment",
        Command::new(&zipalign)
            .args(["-c", "-P", "16", "4"])
            .arg(&signed),
    )?;
    Ok(fs::read(signed)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_uses_a_stable_package_id_and_escapes_labels() {
        let name = "场景 <A> & \"demo\"";
        let xml = manifest(name, false);
        assert!(!xml.contains("android.permission.INTERNET"));
        let xml_prof = manifest(name, true);
        assert!(xml_prof.contains("android.permission.INTERNET"));
        assert!(xml.contains(&app_id(name)));
        assert!(label_resource(name).contains("场景 &lt;A&gt; &amp;"));
        assert!(xml.contains("@string/falx_app_name"));
        assert_ne!(app_id(name), app_id("another scene"));
        assert!(xml.contains("android.app.NativeActivity"));
        assert!(xml.contains("android:theme=\"@style/FalxTheme\""));
        let base_styles = styles_base_xml();
        assert!(base_styles.contains("FalxTheme"));
        assert!(base_styles.contains("android:windowFullscreen"));
        let v28_styles = styles_v28_xml();
        assert!(v28_styles.contains("android:windowLayoutInDisplayCutoutMode"));
        assert!(v28_styles.contains("shortEdges"));
    }

    #[test]
    fn android_spirv_opt_targets_all_surface_shaders_and_deferred_lighting() {
        use falx_runtime::fileloader::shader_v2::{CompiledStageRef, CompiledVariant, ShaderEntry};
        use falx_runtime::fileloader::uid::AssetUid;

        let mut lib = ShaderLibraryV2::default();
        let make_stage = |lib: &mut ShaderLibraryV2, kind: Stage, tag: u32| CompiledStageRef {
            kind,
            entry: "main".into(),
            blob_index: lib.intern_blob(StageBlob::from_spirv(vec![0x0723_0203, tag])),
            constants: Vec::new(),
            inputs: Vec::new(),
            workgroup_size: [1, 1, 1],
        };
        let lit_vs = make_stage(&mut lib, Stage::Vertex, 1);
        let lit_fs = make_stage(&mut lib, Stage::Fragment, 2);
        let custom_vs = make_stage(&mut lib, Stage::Vertex, 3);
        let custom_fs = make_stage(&mut lib, Stage::Fragment, 4);
        let deferred_vs = make_stage(&mut lib, Stage::Vertex, 5);
        let deferred_fs = make_stage(&mut lib, Stage::Fragment, 6);
        let post_fs = make_stage(&mut lib, Stage::Fragment, 7);

        let mk_var = |role: &str, stages: Vec<CompiledStageRef>| CompiledVariant {
            pass: role.into(),
            role: role.into(),
            variant_key_hash: 0,
            values: BTreeMap::new(),
            bindings: Vec::new(),
            stages,
            capabilities: Default::default(),
            default_render_state: Default::default(),
        };

        lib.shaders.push(ShaderEntry {
            uid: builtin_uids::lit_shader(),
            path: project_assets::LIT.into(),
            name: "StandardLit".into(),
            domain: ShaderDomain::Surface,
            variants: vec![mk_var("forward_opaque", vec![lit_vs, lit_fs.clone()])],
            ..Default::default()
        });
        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.test", "/shaders/custom_toon"),
            path: "assets/shaders/custom_toon.shader.toml".into(),
            name: "CustomToon".into(),
            domain: ShaderDomain::Surface,
            variants: vec![mk_var("forward_opaque", vec![custom_vs, custom_fs.clone()])],
            ..Default::default()
        });
        lib.shaders.push(ShaderEntry {
            uid: builtin_uids::deferred_lighting_shader(),
            path: "engine/system/deferred-lighting.shader.toml".into(),
            name: "DeferredLighting".into(),
            domain: ShaderDomain::System,
            variants: vec![mk_var("tiled_lighting", vec![deferred_vs, deferred_fs.clone()])],
            ..Default::default()
        });
        lib.shaders.push(ShaderEntry {
            uid: builtin_uids::post_ao_shader(),
            path: "engine/system/post-ao.shader.toml".into(),
            name: "PostAo".into(),
            domain: ShaderDomain::PostProcess,
            variants: vec![mk_var("post_ao", vec![post_fs.clone()])],
            ..Default::default()
        });

        let selected = collect_android_opt_blob_indices(&lib);
        assert!(selected.contains(&(lit_fs.blob_index as usize)));
        assert!(selected.contains(&(custom_fs.blob_index as usize)));
        assert!(selected.contains(&(deferred_fs.blob_index as usize)));
        assert!(!selected.contains(&(post_fs.blob_index as usize)));
        assert_eq!(selected.len(), 3, "only fragment blobs of Surface + deferred_lighting");
    }
}
