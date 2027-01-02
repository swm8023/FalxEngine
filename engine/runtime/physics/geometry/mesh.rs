//! Cook and live edits use exactly the same draw ranges and hull construction.
//! Only local-space collision data survives. Instance scale is applied on demand.
use super::{CollisionMesh, Mode};
use crate::{
    fileloader::{
        cooked::{MAX_COOKED_ENTRY, MAX_SUBMESHES, MeshAsset, SubMesh},
        uid::AssetUid,
    },
    foundation::{
        Error, Result,
        binary::{Reader, Writer, blake3_u64},
        ensure,
    },
};
use glam::Vec3;
use rapier3d::{parry::transformation::try_convex_hull, prelude as rp};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

struct Part {
    vertices: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
}

pub(super) struct Geometry {
    pub uid: AssetUid,
    pub mode: Mode,
    pub version: u64,
    parts: Vec<Part>,
}

impl Geometry {
    fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Writer::default();
        out.bytes(self.uid.as_bytes());
        out.u8(self.mode as u8);
        out.u32(self.parts.len() as u32);
        for part in &self.parts {
            part.write(&mut out)?;
        }
        Ok(out.0)
    }
}

impl Part {
    fn from_ranges(mesh: &MeshAsset, ranges: &[SubMesh], convex: bool) -> Result<Self> {
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        // Weld split UVs/normals by exact position, in stable first-use order.
        let mut indices = HashMap::new();
        for range in ranges {
            let start = range.first_index as usize;
            let count = range.index_count as usize;
            let draw = mesh
                .indices
                .get(start..)
                .and_then(|v| v.get(..count))
                .ok_or_else(|| Error("invalid collision draw range".into()))?;
            let (faces, tail) = draw.as_chunks::<3>();
            ensure(tail.is_empty(), "collision mesh requires triangle lists")?;
            for face in faces {
                let mut points = [Vec3::ZERO; 3];
                for (point, &index) in points.iter_mut().zip(face) {
                    let vertex = index
                        .checked_add_signed(range.base_vertex)
                        .and_then(|i| mesh.vertices.get(i as usize))
                        .ok_or_else(|| Error("collision vertex index out of bounds".into()))?;
                    *point = Vec3::from(vertex.position);
                    ensure(point.is_finite(), "nonfinite collision vertex")?;
                }
                let [a, b, c] = points;
                let normal = (b - a).cross(c - a);
                ensure(normal.is_finite(), "collision triangle overflow")?;
                if normal.length_squared() == 0. {
                    continue;
                }
                let triangle = points.map(|v| {
                    let key = v.to_array().map(|x| if x == 0. { 0 } else { x.to_bits() });
                    *indices.entry(key).or_insert_with(|| {
                        vertices.push(v);
                        (vertices.len() - 1) as u32
                    })
                });
                if !convex {
                    triangles.push(triangle);
                }
            }
        }
        ensure(!vertices.is_empty(), "empty or degenerate collision mesh")?;
        if convex {
            (vertices, triangles) = try_convex_hull(&vertices)
                .map_err(|e| Error(format!("cannot build convex hull: {e:?}")))?;
            Self::check_hull(&vertices, &triangles)?;
        }
        Ok(Self {
            vertices,
            triangles,
        })
    }

    // convex_mesh assumes oriented, closed topology. Reject open edges or a
    // flipped face before entering Parry, including when reading a damaged Cell.
    fn check_hull(vertices: &[Vec3], faces: &[[u32; 3]]) -> Result<()> {
        ensure(
            vertices.len() >= 4 && faces.len() == 2 * vertices.len() - 4,
            "invalid convex hull counts",
        )?;
        let mut open = HashSet::new();
        let origin = vertices[0].as_dvec3();
        let mut volume = 0.;
        for &[i, j, k] in faces {
            for (a, b) in [(i, j), (j, k), (k, i)] {
                ensure(
                    open.remove(&(b, a)) || open.insert((a, b)),
                    "inconsistent hull winding",
                )?;
            }
            let [a, b, c] = [i, j, k].map(|v| vertices[v as usize].as_dvec3() - origin);
            volume += a.dot(b.cross(c));
        }
        ensure(open.is_empty(), "open convex hull")?;
        // Coplanar input can produce a double-sided polygon.
        ensure(
            volume.is_finite() && volume > 0.,
            "convex hull has no volume",
        )
    }

    fn scaled(&self, scale: Vec3, convex: bool) -> Option<rp::SharedShape> {
        let vertices: Vec<_> = self.vertices.iter().map(|v| *v * scale).collect();
        if !vertices.iter().all(|v| v.is_finite()) {
            return None;
        }
        let mirror = scale.is_negative_bitmask().count_ones() % 2 == 1;
        if convex && !mirror {
            return rp::SharedShape::convex_mesh(vertices, &self.triangles);
        }
        let mut triangles = self.triangles.clone();
        if mirror {
            for face in &mut triangles {
                face.swap(1, 2);
            }
        }
        if convex {
            rp::SharedShape::convex_mesh(vertices, &triangles)
        } else {
            rp::SharedShape::trimesh(vertices, triangles).ok()
        }
    }

    fn write(&self, out: &mut Writer) -> Result<()> {
        let small = self.vertices.len() <= u16::MAX as usize + 1;
        let size = 8
            + 12 * self.vertices.len() as u64
            + (if small { 6 } else { 12 }) * self.triangles.len() as u64;
        ensure(
            out.0.len() as u64 + size <= MAX_COOKED_ENTRY,
            "oversize collision mesh",
        )?;
        out.u32(self.vertices.len() as u32);
        out.u32(self.triangles.len() as u32);
        for point in &self.vertices {
            for v in point.to_array() {
                out.f32(v);
            }
        }
        for &index in self.triangles.iter().flatten() {
            if small {
                out.u16(index as u16);
            } else {
                out.u32(index);
            }
        }
        Ok(())
    }

    fn read(input: &mut Reader<'_>, convex: bool) -> Result<Self> {
        let n = input.u32()? as usize;
        let m = input.u32()? as usize;
        let small = n <= u16::MAX as usize + 1;
        let len = 12 * n as u64 + (if small { 6 } else { 12 }) * m as u64;
        ensure(
            n >= 3 && m > 0 && len <= input.remaining() as u64,
            "invalid collision counts",
        )?;
        ensure(!convex || (n >= 4 && m == 2 * n - 4), "invalid hull counts")?;
        let mut vertices = Vec::with_capacity(n);
        for _ in 0..n {
            vertices.push(Vec3::new(input.f32()?, input.f32()?, input.f32()?));
        }
        let mut triangles = Vec::with_capacity(m);
        for _ in 0..m {
            let mut face = [0; 3];
            for i in &mut face {
                *i = if small {
                    input.u16()? as u32
                } else {
                    input.u32()?
                };
                ensure((*i as usize) < n, "invalid collision index")?;
            }
            let [a, b, c] = face.map(|i| vertices[i as usize]);
            let normal = (b - a).cross(c - a);
            ensure(
                normal.is_finite() && normal.length_squared() > 0.,
                "invalid collision face",
            )?;
            triangles.push(face);
        }
        if convex {
            Self::check_hull(&vertices, &triangles)?;
        }
        Ok(Self {
            vertices,
            triangles,
        })
    }
}

impl CollisionMesh {
    /// Build a reusable, renderer-independent collider from one geometry payload.
    pub fn cook(uid: AssetUid, mesh: &MeshAsset, mode: Mode) -> Result<Self> {
        ensure(!uid.is_nil(), "missing collision mesh UID")?;
        mesh.validate()?;
        let parts = if mode == Mode::Compound {
            mesh.submeshes
                .iter()
                .enumerate()
                .map(|(i, part)| {
                    Part::from_ranges(mesh, std::slice::from_ref(part), true)
                        .map_err(|e| Error(format!("convex submesh {i}: {e}")))
                })
                .collect::<Result<_>>()?
        } else {
            vec![Part::from_ranges(
                mesh,
                &mesh.submeshes,
                mode == Mode::Hull,
            )?]
        };
        let mut data = Geometry {
            uid,
            mode,
            version: 0,
            parts,
        };
        if mode != Mode::Triangles {
            ensure(
                data.parts
                    .iter()
                    .all(|p| p.scaled(Vec3::ONE, true).is_some()),
                "invalid convex collision topology",
            )?;
        }
        data.version = blake3_u64(&data.encode()?);
        Ok(Self(Arc::new(data)))
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.0.encode()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure(
            bytes.len() as u64 <= MAX_COOKED_ENTRY,
            "oversize collision mesh",
        )?;
        let mut input = Reader::new(bytes);
        let uid = AssetUid(input.fixed()?);
        ensure(!uid.is_nil(), "missing collision mesh UID")?;
        let mode = match input.u8()? {
            0 => Mode::Triangles,
            1 => Mode::Hull,
            2 => Mode::Compound,
            _ => return Err(Error("unknown collision mesh mode".into())),
        };
        let count = input.u32()? as usize;
        ensure(
            count == 1 || (mode == Mode::Compound && (2..=MAX_SUBMESHES).contains(&count)),
            "invalid collision part count",
        )?;
        let parts = (0..count)
            .map(|_| Part::read(&mut input, mode != Mode::Triangles))
            .collect::<Result<_>>()?;
        input.done()?;
        Ok(Self(Arc::new(Geometry {
            uid,
            mode,
            version: blake3_u64(bytes),
            parts,
        })))
    }

    pub fn uid(&self) -> AssetUid {
        self.0.uid
    }

    pub fn version(&self) -> u64 {
        self.0.version
    }

    pub fn shape(&self, scale: Vec3) -> Option<rp::SharedShape> {
        if !scale.is_finite() || scale.abs().min_element() <= 0. {
            return None;
        }
        if self.0.mode == Mode::Compound {
            let parts = self
                .0
                .parts
                .iter()
                .map(|p| Some((rp::Pose::IDENTITY, p.scaled(scale, true)?)))
                .collect::<Option<_>>()?;
            Some(rp::SharedShape::compound(parts))
        } else {
            self.0.parts[0].scaled(scale, self.0.mode == Mode::Hull)
        }
    }
}
