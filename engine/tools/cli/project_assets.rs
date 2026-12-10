use crate::{
    Result,
    shader_build::{self, ShaderTarget},
};
use falx_editor::project::{MAX_PROJECT_BYTES, Project};
use falx_runtime::{
    fileloader::{
        ObjectData, SceneData,
        assets::{MAX_FILES, MaterialData, RenderAssets, TextureData, valid_asset_path},
        shader::{ShaderArtifact, ShaderLibrary, ShaderRequest},
    },
    foundation::{CameraPose, Transform},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{Cursor, Read},
    path::Path,
    sync::Arc,
};

pub const LIT: &str = "engine/lit.shader.toml";
const TONE_MAP: &str = "engine/tone-map.shader.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SceneSource {
    name: String,
    #[serde(default)]
    camera: CameraSource,
    #[serde(default)]
    objects: Vec<ObjectSource>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CameraSource {
    eye: Option<[f32; 3]>,
    look_at: Option<[f32; 3]>,
    fov_y: Option<f32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Primitive {
    Cube,
    Plane,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ObjectSource {
    id: u32,
    name: String,
    primitive: Primitive,
    position: Option<[f32; 3]>,
    rotation: Option<[f32; 3]>,
    scale: Option<[f32; 3]>,
    color: Option<[f32; 4]>,
    material: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MaterialSource {
    shader: String,
    base_color: Option<[f32; 4]>,
    metallic: Option<f32>,
    roughness: Option<f32>,
    base_color_texture: Option<String>,
}

fn parse<T: serde::de::DeserializeOwned>(path: &str, bytes: &[u8]) -> Result<T> {
    let source = std::str::from_utf8(bytes).map_err(|e| format!("{path}: {e}"))?;
    toml::from_str(source).map_err(|e| format!("{path}: {e}").into())
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(format!("{} exceeds the project source limit", path.display()).into());
    }
    Ok(bytes)
}

fn sources(directory: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut pending = vec![directory.to_owned()];
    let mut visited = HashSet::from([directory.to_owned()]);
    let mut files = BTreeMap::new();
    let mut remaining = MAX_PROJECT_BYTES;
    while let Some(path) = pending.pop() {
        for item in fs::read_dir(path)? {
            let item = item?;
            let name = item.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let kind = item.file_type()?;
            let path = item.path();
            if kind.is_dir() {
                // Junctions and symbolic links may point outside the project.
                let canonical = path.canonicalize()?;
                if canonical.starts_with(directory) && visited.insert(canonical) {
                    pending.push(path);
                }
            } else if kind.is_file() {
                let name = path
                    .strip_prefix(directory)?
                    .to_str()
                    .ok_or("non UTF-8 asset path")?
                    .replace('\\', "/");
                if [".wesl", ".shader.toml", ".material.toml", ".png"]
                    .iter()
                    .any(|suffix| name.ends_with(suffix))
                {
                    if files.len() >= MAX_FILES || !valid_asset_path(&name) {
                        return Err(format!("invalid or excessive project source {name}").into());
                    }
                    let bytes = read(&path, remaining)?;
                    remaining -= bytes.len();
                    files.insert(name, bytes);
                }
            }
        }
    }
    Ok(files)
}

fn decode_png(bytes: &[u8]) -> Result<TextureData> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    decoder.set_limits(png::Limits {
        bytes: MAX_PROJECT_BYTES,
    });
    let mut reader = decoder.read_info()?;
    let length = TextureData::byte_len(reader.info().width, reader.info().height)?;
    let mut buffer = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or("invalid PNG output size")?
    ];
    let info = reader.next_frame(&mut buffer)?;
    let bytes = &buffer[..info.buffer_size()];
    let mut rgba = Vec::with_capacity(length);
    match info.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(bytes),
        png::ColorType::Rgb => {
            for pixel in bytes.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
        }
        png::ColorType::Grayscale => {
            for gray in bytes {
                rgba.extend_from_slice(&[*gray, *gray, *gray, 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for pixel in bytes.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[pixel[0], pixel[0], pixel[0], pixel[1]]);
            }
        }
        png::ColorType::Indexed => return Err("PNG palette could not be expanded".into()),
    }
    Ok(TextureData {
        width: info.width,
        height: info.height,
        rgba,
    })
}

pub fn library(root: &Path, project: &Project, target: ShaderTarget) -> Result<ShaderLibrary> {
    let Some(assets) = &project.scene.assets else {
        return Ok(ShaderLibrary::default());
    };
    let mut requests = vec![ShaderRequest::new(LIT), ShaderRequest::new(TONE_MAP)];
    for material in assets.object_materials.values() {
        let data = &assets.materials[material];
        let request = shader_build::material_request(root, &project.sources, data)
            .map_err(|error| format!("{material}: {error}"))?;
        requests.push(request);
    }
    shader_build::build_assets(root, &project.sources, &requests, target)
}

pub fn verification_shader(root: &Path, target: ShaderTarget) -> Result<Vec<u8>> {
    let library = shader_build::build_assets(
        root,
        &BTreeMap::new(),
        &[ShaderRequest::new("compute-check.shader.toml")],
        target,
    )?;
    let stage = library
        .variants
        .first()
        .and_then(|variant| variant.stages.first())
        .ok_or("missing compute verification stage")?;
    match &stage.artifact {
        ShaderArtifact::Wgsl(source) => Ok(library.sources[source].as_bytes().to_vec()),
        ShaderArtifact::Dxil(bytes) => Ok(bytes.clone()),
        ShaderArtifact::Spirv(words) => {
            Ok(words.iter().flat_map(|word| word.to_le_bytes()).collect())
        }
    }
}

pub fn pack(root: &Path, directory: &Path) -> Result<Project> {
    let directory = directory.canonicalize()?;
    let mut files = sources(&directory)?;
    let manifest = read(&directory.join("project.toml"), MAX_PROJECT_BYTES)?;
    let description: SceneSource = parse("project.toml", &manifest)?;
    files.insert("project.toml".into(), manifest);
    let mut assets = RenderAssets::default();
    let mut objects = Vec::with_capacity(description.objects.len());
    for object in description.objects {
        if let Some(path) = object.material {
            if !assets.materials.contains_key(&path) {
                let bytes = files
                    .get(&path)
                    .ok_or_else(|| format!("object {}: missing material {path}", object.id))?;
                let material: MaterialSource = parse(&path, bytes)?;
                if let Some(texture) = &material.base_color_texture
                    && !assets.textures.contains_key(texture)
                {
                    let bytes = files
                        .get(texture)
                        .ok_or_else(|| format!("{path}: missing base_color_texture {texture}"))?;
                    let data = decode_png(bytes).map_err(|error| format!("{texture}: {error}"))?;
                    assets.textures.insert(texture.clone(), Arc::new(data));
                }
                let defaults = shader_build::material_defaults(root, &files, &material.shader)
                    .map_err(|error| format!("{path}: {error}"))?;
                let data = MaterialData {
                    shader: material.shader,
                    base_color: material.base_color.unwrap_or(defaults.base_color),
                    metallic: material.metallic.unwrap_or(defaults.metallic),
                    roughness: material.roughness.unwrap_or(defaults.roughness),
                    base_color_texture: material.base_color_texture,
                };
                assets.materials.insert(path.clone(), data);
            }
            assets.object_materials.insert(object.id, path);
        }
        objects.push(ObjectData {
            id: object.id,
            primitive: match object.primitive {
                Primitive::Cube => 0,
                Primitive::Plane => 1,
            },
            name: object.name,
            transform: Transform {
                translation: object.position.unwrap_or_default(),
                rotation: object.rotation.unwrap_or_default(),
                scale: object.scale.unwrap_or([1.0; 3]),
            },
            color: object.color.unwrap_or([1.0; 4]),
        });
    }
    let mut camera = CameraPose::default();
    camera.eye = description.camera.eye.unwrap_or(camera.eye);
    camera.look_at = description.camera.look_at.unwrap_or(camera.look_at);
    camera.fov_y = description.camera.fov_y.unwrap_or(camera.fov_y);
    let mut project = Project {
        name: description.name,
        scene: SceneData {
            objects,
            camera,
            assets: Some(Arc::new(assets)),
        },
        sources: Arc::new(files),
    };
    project.scene.validate()?;
    let shaders = library(root, &project, ShaderTarget::Web)?;
    Arc::make_mut(project.scene.assets.as_mut().unwrap()).web_shaders = shaders.encode()?.into();
    project.encode()?;
    Ok(project)
}

pub fn platform_scene(project: &Project, library: Option<&ShaderLibrary>) -> Result<SceneData> {
    let mut scene = project.scene.clone();
    if let Some(assets) = &mut scene.assets {
        Arc::make_mut(assets).web_shaders = match library {
            Some(library) => library.encode()?.into(),
            None => Arc::default(),
        };
    }
    Ok(scene)
}
