//! Orthographic software rasterizer for editor thumbnails, including headless servers.
use falx_build::import_texture::downsample_rgba8;
use falx_runtime::{
    fileloader::{
        cooked::{AlphaMode, MaterialAsset, MeshAsset},
        uid::AssetUid,
    },
    foundation::math::{Vec2, Vec3},
};
use std::collections::BTreeMap;

pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Texture {
    pub fn sample(&self, uv: Vec2) -> (Vec3, f32) {
        let coord = |t: f32, size: u32| ((t.rem_euclid(1.) * size as f32) as u32).min(size - 1);
        let i = ((coord(uv.y, self.height) * self.width + coord(uv.x, self.width)) * 4) as usize;
        let p = &self.rgba[i..i + 4];
        (
            Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32) / 255.,
            p[3] as f32 / 255.,
        )
    }
}

pub struct Surface {
    pub material: MaterialAsset,
    pub albedo: Option<Texture>,
    pub emissive: Option<Texture>,
}

impl Surface {
    pub fn emission(&self, uv: Vec2) -> Vec3 {
        let strength = self
            .material
            .pbr
            .as_ref()
            .map_or(1., |p| p.emissive_strength);
        let factor = Vec3::from_array(self.material.emissive_factor) * strength;
        if let Some(map) = &self.emissive {
            let (color, _) = map.sample(uv);
            // Use the same approximate sRGB decoding as thumbnail albedo.
            factor * color * color
        } else {
            factor
        }
    }

    fn shade(&self, uv: Vec2, n: Vec3, vertex: [f32; 4]) -> Option<[u8; 4]> {
        let mat = &self.material;
        let mut base = Vec3::new(mat.base_color[0], mat.base_color[1], mat.base_color[2]);
        base *= Vec3::new(vertex[0], vertex[1], vertex[2]);
        let mut alpha = mat.base_color[3] * vertex[3];
        if let Some(map) = &self.albedo {
            let (color, opacity) = map.sample(uv);
            base *= color * color;
            alpha *= opacity;
        }
        if (mat.alpha_mode == AlphaMode::Mask && alpha < mat.alpha_cutoff)
            || (mat.alpha_mode == AlphaMode::Blend && alpha < 0.05)
        {
            return None;
        }
        let key = n.dot(Vec3::new(-0.48, 0.72, 0.50)).max(0.);
        let rim = (1. - n.z.abs()).powi(3);
        let spec = n
            .dot(Vec3::new(-0.27, 0.40, 0.875))
            .max(0.)
            .powf(6. + 72. * (1. - mat.roughness));
        let color = base * (0.32 + key * 0.72)
            + self.emission(uv)
            + Vec3::splat(spec * (0.08 + 0.24 * mat.metallic) + rim * 0.09);
        let color = if mat.pbr.as_ref().is_some_and(|p| p.unlit) {
            base
        } else {
            color
        };
        let [r, g, b] = color.to_array().map(|c| (c.sqrt() * 255.) as u8);
        Some([r, g, b, 255])
    }
}

pub fn render(
    mesh: &MeshAsset,
    size: u32,
    mut surface: impl FnMut(AssetUid) -> Option<Surface>,
) -> Vec<u8> {
    let side = size * 2;
    let pixels = (side * side) as usize;
    let mut rgba = [18, 21, 28, 255].repeat(pixels);
    let mut depth = vec![f32::NEG_INFINITY; pixels];
    let forward = Vec3::new(0.42, 0.29, 1.).normalize();
    let right = Vec3::Y.cross(forward).normalize();
    let up = forward.cross(right);
    let view = |v: Vec3| Vec3::new(right.dot(v), up.dot(v), forward.dot(v));
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = -lo;
    let mut points: Vec<_> = mesh
        .vertices
        .iter()
        .map(|v| {
            let p = view(Vec3::from_array(v.position));
            lo = lo.min(p);
            hi = hi.max(p);
            p
        })
        .collect();
    let scale = side as f32 * 0.86 / (hi - lo).truncate().max_element().max(1e-8);
    for p in &mut points {
        *p -= (lo + hi) * 0.5;
        p.x = side as f32 * 0.5 + p.x * scale;
        p.y = side as f32 * 0.5 - p.y * scale;
    }
    let fallback = Surface {
        material: MaterialAsset {
            base_color: [0.52, 0.56, 0.62, 1.],
            ..MaterialAsset::default_pbr()
        },
        albedo: None,
        emissive: None,
    };
    let mut surfaces = BTreeMap::new();
    for part in &mesh.submeshes {
        let mat = part
            .default_material
            .and_then(|uid| surfaces.entry(uid).or_insert_with(|| surface(uid)).as_ref())
            .unwrap_or(&fallback);
        let start = part.first_index as usize;
        for tri in mesh.indices[start..start + part.index_count as usize].chunks_exact(3) {
            let ids =
                [tri[0], tri[1], tri[2]].map(|i| (i as i64 + part.base_vertex as i64) as usize);
            if ids.iter().any(|&i| i >= points.len()) {
                continue;
            }
            let [a, b, c] = ids.map(|i| points[i]);
            let ab = (b - a).truncate();
            let ac = (c - a).truncate();
            let area = ab.perp_dot(ac);
            if !area.is_finite() || area.abs() < 1e-6 {
                continue;
            }
            let min = a.min(b).min(c);
            let max = a.max(b).max(c);
            let normals = ids.map(|i| view(Vec3::from_array(mesh.vertices[i].normal)));
            let colors = ids.map(|i| mesh.vertices[i].color);
            let uvs = ids.map(|i| Vec2::from_array(mesh.vertices[i].uv));
            for y in (min.y as u32)..(max.y.ceil() as u32).min(side) {
                for x in (min.x as u32)..(max.x.ceil() as u32).min(side) {
                    let ap = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - a.truncate();
                    let v = ap.perp_dot(ac) / area;
                    let w = ab.perp_dot(ap) / area;
                    let u = 1. - v - w;
                    if u < 0. || v < 0. || w < 0. {
                        continue;
                    }
                    let i = (y * side + x) as usize;
                    let z = u * a.z + v * b.z + w * c.z;
                    if z <= depth[i] {
                        continue;
                    }
                    let n = (normals[0] * u + normals[1] * v + normals[2] * w).normalize_or_zero();
                    let uv = uvs[0] * u + uvs[1] * v + uvs[2] * w;
                    let color = std::array::from_fn(|k| {
                        colors[0][k] * u + colors[1][k] * v + colors[2][k] * w
                    });
                    if let Some(pixel) = mat.shade(uv, if n.z < 0. { -n } else { n }, color) {
                        depth[i] = z;
                        rgba[i * 4..i * 4 + 4].copy_from_slice(&pixel);
                    }
                }
            }
        }
    }
    downsample_rgba8(&rgba, side, side, size, size, true)
}

#[test]
fn thumbnails_use_geometry_and_fit_the_frame() {
    use falx_build::import_gltf::{builtin_cube_mesh, builtin_sphere_mesh};
    let cube = render(&builtin_cube_mesh(), 64, |_| None);
    let sphere = render(&builtin_sphere_mesh(12, 20), 64, |_| None);
    assert_ne!(cube, sphere);
    for image in [cube, sphere] {
        let middle = (32 * 64 + 32) * 4;
        assert_ne!(image[..4], image[middle..middle + 4]);
        assert!(image[..64 * 4].chunks_exact(4).all(|p| p == &image[..4]));
    }
}

#[test]
fn emission_is_modulated_by_texture_and_wraps_with_mesh_uvs() {
    let mut surface = Surface {
        material: MaterialAsset {
            emissive_factor: [1., 0.5, 0.],
            ..MaterialAsset::default_pbr()
        },
        albedo: None,
        emissive: None,
    };
    assert_eq!(surface.emission(Vec2::ZERO), Vec3::new(1., 0.5, 0.));
    surface.emissive = Some(Texture {
        width: 2,
        height: 1,
        rgba: vec![0, 0, 0, 255, 0, 255, 255, 255],
    });
    assert_eq!(surface.emission(Vec2::ZERO), Vec3::ZERO);
    assert_eq!(
        surface.emission(Vec2::new(-0.25, 0.)),
        Vec3::new(0., 0.5, 0.)
    );
}
