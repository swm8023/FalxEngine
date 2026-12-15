//! Extra glTF maps share one read-only buffer. The forward pass already uses all
//! sixteen portable sampled texture slots. Core maps stay on hardware samplers.
use super::*;
use crate::fileloader::cooked::TextureMip;
use crate::fileloader::pbr::{MapInfo, MapSlot, PbrFeatures};

// Include the UID as equal versions can refer to different textures after a slot edit.
const FIRST: usize = MapSlot::Coat as usize;
const COUNT: usize = MapSlot::ALL.len() - FIRST;
pub(super) const HEADER_BYTES: usize = COUNT * 16;
pub(super) type Versions = [Option<(AssetUid, Option<u64>)>; COUNT];

pub(super) fn versions(store: &AssetStore, asset: &MaterialAsset) -> Versions {
    let mut versions = [None; COUNT];
    if let Some(p) = &asset.pbr {
        for (&slot, map) in &p.maps {
            if let Some(uid) = map.texture {
                versions[slot as usize - FIRST] = Some((uid, store.texture_version(uid)));
            }
        }
    }
    versions
}

// Browsers drop the source after upload. Retain just one bounded mip in the
// original compressed format for later extension-map assignments.
pub(super) fn mip(asset: &TextureAssetRef<'_>) -> Option<(CookedPixelFormat, TextureMip)> {
    if asset.dimension != CookedTextureDimension::D2
        || asset.format == CookedPixelFormat::Rgba16Float
    {
        return None;
    }
    const LIMIT: u32 = 512;
    if let Some(m) = asset.mips.iter().find(|m| m.width.max(m.height) <= LIMIT) {
        return Some((
            asset.format,
            TextureMip {
                width: m.width,
                height: m.height,
                data: m.data.to_vec(),
            },
        ));
    }
    // UI textures and explicit no-mip imports can be large. Decode at most
    // one block row at a time to avoid a second full-sized RGBA allocation.
    let m = asset.mips.last()?;
    let width = m.width.min(LIMIT);
    let height = m.height.min(LIMIT);
    let (bw, bh) = asset.format.block_dimensions();
    let stride = (m.width.div_ceil(bw) * asset.format.block_byte_size()) as usize;
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        let sy = (2 * y + 1) * m.height / (2 * height);
        let start = (sy / bh) as usize * stride;
        let row =
            decode_compressed_fallback(&m.data[start..start + stride], m.width, bh, asset.format);
        for x in 0..width {
            let sx = (2 * x + 1) * m.width / (2 * width);
            let index = ((sy % bh * m.width + sx) * 4) as usize;
            data.extend_from_slice(&row[index..index + 4]);
        }
    }
    Some((
        CookedPixelFormat::Rgba8Unorm,
        TextureMip {
            width,
            height,
            data,
        },
    ))
}

// Store all mip levels contiguously, starting at the header's texel offset.
fn append_mips(bytes: &mut Vec<u8>, pixels: &[u8], mut w: usize, mut h: usize) {
    bytes.extend_from_slice(pixels);
    while w > 1 || h > 1 {
        let start = bytes.len() - w * h * 4;
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        for y in 0..nh {
            for x in 0..nw {
                let i = start + (y * 2 * w + x * 2) * 4;
                let dx = if w > 1 { 4 } else { 0 };
                let dy = if h > 1 { w * 4 } else { 0 };
                for k in i..i + 4 {
                    let sum = bytes[k] as u16
                        + bytes[k + dx] as u16
                        + bytes[k + dy] as u16
                        + bytes[k + dx + dy] as u16;
                    bytes.push(((sum + 2) / 4) as u8);
                }
            }
        }
        (w, h) = (nw, nh);
    }
}

pub(super) fn pack(cache: &GpuResourceCache, store: &AssetStore, versions: &Versions) -> Vec<u8> {
    // A zero header denotes a not-yet-resident texture. Several properties can
    // reference different channels of one image with different transforms.
    let mut bytes = Vec::new();
    let mut packed = HashMap::new();
    for (slot, entry) in versions.iter().enumerate() {
        let Some((uid, version)) = *entry else {
            continue;
        };
        if bytes.is_empty() {
            bytes.resize(HEADER_BYTES, 0);
        }
        let Some(version) = version else { continue };
        let header = if let Some(&header) = packed.get(&uid) {
            header
        } else {
            let local = store
                .get_texture_by_uid(uid)
                .and_then(|(_, t)| mip(&t.as_borrowed()));
            let resident = cache
                .textures
                .get(&uid)
                .filter(|t| t.version == version)
                .and_then(|t| t.map_mip.as_ref());
            let Some((format, m)) = local.as_ref().or(resident) else {
                continue;
            };
            let header = [bytes.len() as u32 / 4, m.width, m.height, 0];
            let pixels = decode_compressed_fallback(&m.data, m.width, m.height, *format);
            append_mips(&mut bytes, &pixels, m.width as usize, m.height as usize);
            packed.insert(uid, header);
            header
        };
        let base = slot * 16;
        for (i, v) in header.iter().enumerate() {
            bytes[base + i * 4..base + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    bytes
}

pub(super) fn uniform(bytes: &mut Vec<u8>, asset: &MaterialAsset) {
    let defaults = PbrFeatures::default();
    let p = asset.pbr.as_deref().unwrap_or(&defaults);
    let spec = p.specular_color;
    let tint = p.attenuation_color;
    let sheen = p.sheen_color;
    for row in [
        [spec[0], spec[1], spec[2], p.specular],
        [sheen[0], sheen[1], sheen[2], p.sheen_roughness],
        [
            p.iridescence,
            p.iridescence_ior,
            p.thickness_min_nm,
            p.thickness_max_nm,
        ],
        [
            p.anisotropy,
            p.anisotropy_rotation,
            p.retroreflection,
            p.coat_normal_scale,
        ],
        [tint[0], tint[1], tint[2], p.emissive_strength],
        [
            p.ior,
            p.transmission,
            p.thickness,
            p.attenuation_distance.unwrap_or(0.),
        ],
    ] {
        for v in row {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
    let identity = MapInfo::default();
    for slot in MapSlot::ALL {
        let m = p.maps.get(&slot).unwrap_or(&identity);
        let (s, c) = m.rotation.sin_cos();
        let code = |w| match w {
            33071 => 1,
            33648 => 2,
            _ => 0,
        };
        // Bits 0..3 address modes, 4 nearest mag, 5 nearest min, 6 no mips, 7 nearest mip.
        let wrap = code(m.wrap[0])
            + 4 * code(m.wrap[1])
            + 16 * i32::from(m.mag_filter == 9728)
            + 32 * i32::from(matches!(m.min_filter, 9728 | 9984 | 9986))
            + 64 * i32::from(m.min_filter < 9984)
            + 128 * i32::from(matches!(m.min_filter, 9984 | 9985));
        for v in [
            m.scale[0] * c,
            -m.scale[1] * s,
            m.offset[0],
            m.uv as f32,
            m.scale[0] * s,
            m.scale[1] * c,
            m.offset[1],
            wrap as f32,
        ] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layer_mips_are_contiguous_and_stop_at_one_pixel() {
        let mut bytes = vec![0; HEADER_BYTES];
        append_mips(
            &mut bytes,
            &[0, 20, 40, 60, 80, 100, 120, 140].map(|x| [x; 4]).concat(),
            4,
            2,
        );
        assert_eq!(
            &bytes[HEADER_BYTES + 32..],
            &[[50; 4], [90; 4], [70; 4]].concat()
        );
        let mut skinny = Vec::new();
        append_mips(&mut skinny, &[[2; 4], [8; 4], [1; 4]].concat(), 1, 3);
        assert_eq!(&skinny[12..], &[5; 4]);
    }
}
