//! Scene registrations shared by the v8 writer and the independent reader.
//!
//! Name, SocketBinding, SkinPart, Pose, visibility, lights, camera, markers,
//! load mode, occluders, reflection and plain UI fields use their declared
//! adapters. CellBox, DataLayers, layout and widget own variable data. The file-local columns
//! below additionally need dependencies, shared tables or placement state.
//! Only Edit keeps source Hierarchy and authored LOD (also used by Levels).

use super::*;
use crate::{
    animation::CharacterAnimator,
    fileloader::{
        cooked::{LightKind, UiBorderDef, UiHitTestMode, UiOutlineDef},
        ecs_asset::ComponentFields,
        uid::{AssetUid, ResourceKind},
        world_format::{
            cell_codec::{Purpose, ResolvedInput},
            column_install::{ColumnAdapter, PreparedColumn, source_values},
            columns::{
                ColumnSchema, Dependency, Encoding, FixedRow, pack_fixed, pack_variable,
                variable_rows,
            },
        },
    },
    foundation::binary::{Reader, Writer},
    residency::AssetLoadMode,
};
use serde::{Serialize, de::DeserializeOwned};

mod assets;
mod models;
mod placement;
pub use models::{SceneLayout, layout};
pub use placement::{PreparedScene, RemapStats, ScenePlacement, StagedScene};

/// The builder owns the index spaces. The component owns the wire format.
pub trait FileWriter {
    fn dependency(&self, uid: AssetUid) -> Result<u32>;
    fn intern(&mut self, key: &'static str, row: Vec<u8>) -> Result<u32>;
    fn input(&self, id: u32) -> Option<&ResolvedInput>;
    fn purpose(&self) -> Purpose;
}

pub trait FileColumn: FalxComponent {
    const SCHEMA: ColumnSchema;
    fn encode(rows: &[&Record], file: &mut impl FileWriter) -> Result<Vec<u8>>;
}

pub trait FileRegistry {
    fn output<T: FileColumn>(&mut self) -> Result<()>;
}

impl FileRegistry for Registry {
    fn output<T: FileColumn>(&mut self) -> Result<()> {
        self.register_schema::<T>(T::SCHEMA)
    }
}

/// Ordinary columns have exactly the same registration on both sides.
pub fn direct_registry() -> Result<Registry> {
    let mut r = Registry::default();
    super::register_builtin_components(&mut r)?;
    // Generated collision payloads only exist in compiled Cells.
    r.register::<crate::physics::geometry::CookedCollision>()?;
    let joint = r.0.get_mut(crate::physics::Joint::KEY).unwrap();
    let schema = ColumnSchema::new(crate::physics::Joint::ENCODING);
    joint.column = Some(schema);
    joint.column_adapter.as_mut().unwrap().schema = schema;
    r.0.retain(|_, d| d.column_adapter.is_some());
    Ok(r)
}

pub fn register_file_columns(r: &mut impl FileRegistry) -> Result<()> {
    r.output::<Hierarchy>()?;
    r.output::<MeshRenderer>()?;
    r.output::<LodSpec>()?;
    r.output::<Lightmap>()?;
    r.output::<Environment>()?;
    r.output::<TransformAnimator>()?;
    r.output::<CharacterAnimator>()?;
    r.output::<Level>()?;
    r.output::<UiDocument>()?;
    r.output::<Behaviors>()?;
    r.output::<Image>()?;
    r.output::<Text>()
}

impl FileColumn for Hierarchy {
    const SCHEMA: ColumnSchema = ColumnSchema::new(Encoding::fixed::<[u32; 2]>());
    fn encode(rows: &[&Record], _: &mut impl FileWriter) -> Result<Vec<u8>> {
        let mut links = Vec::with_capacity(rows.len());
        for row in rows {
            let h = row.require::<Self>()?;
            links.push([h.parent.unwrap_or_default(), h.order]);
        }
        pack_fixed(&links)
    }
}

fn json_bytes(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|e| Error(e.to_string()))
}

fn read_json<T: DeserializeOwned>(row: &[u8]) -> Result<T> {
    serde_json::from_slice(row).map_err(|e| Error(e.to_string()))
}

fn variable(
    rows: &[&Record],
    mut write: impl FnMut(&Record) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    let values = rows.iter().map(|r| write(r)).collect::<Result<Vec<_>>>()?;
    pack_variable(&values.iter().map(Vec::as_slice).collect::<Vec<_>>())
}

/// A single string per row. Offsets delimit the UTF-8 bytes, and each
/// installed component owns its string independently of the source file.
pub(crate) trait StringField: ComponentFields {
    fn text(&self) -> &str;
    fn from_text(value: String) -> Self::Component;

    const UTF8_COLUMN: ColumnAdapter = ColumnAdapter {
        schema: ColumnSchema::new(Encoding::Variable(|row, _| utf8(row).map(drop))),
        encode: |rows| {
            let values = source_values::<Self>(rows)?;
            let text: Vec<_> = values.iter().map(|v| v.text().as_bytes()).collect();
            pack_variable(&text)
        },
        prepare: |column, count| {
            let mut values = Vec::with_capacity(count);
            for row in variable_rows(&column.data, count)? {
                values.push(Self::from_text(utf8(row)?.to_owned()));
            }
            Ok(PreparedColumn::values(values))
        },
    };
}

fn utf8(row: &[u8]) -> Result<&str> {
    std::str::from_utf8(row).map_err(|_| Error("invalid UTF-8".into()))
}

pub(crate) trait OwnedRow: ComponentFields<Component = Self> + FalxComponent {
    fn check(&self) -> Result<()> {
        Ok(())
    }
}
impl OwnedRow for Layout {}
impl OwnedRow for Widget {}
impl OwnedRow for DataLayers {}
impl OwnedRow for CellBox {
    fn check(&self) -> Result<()> {
        self.validate()
    }
}
impl OwnedRow for PostProcessStack {
    fn check(&self) -> Result<()> {
        self.validate()
    }
}

/// Offset-delimited typed data for the nested UI definitions and lists.
/// Deserialize straight to the final component, without a reflection map.
pub(crate) const fn owned<T: OwnedRow>() -> ColumnAdapter {
    ColumnAdapter {
        schema: ColumnSchema::new(Encoding::Variable(|row, _| read_json::<T>(row)?.check())),
        encode: |rows| variable(rows, |r| json_bytes(&r.require::<T>()?)),
        prepare: |column, count| {
            let values = variable_rows(&column.data, count)?
                .map(read_json::<T>)
                .collect::<Result<Vec<_>>>()?;
            Ok(PreparedColumn::values(values))
        },
    }
}

macro_rules! byte_enum {
    ($ty:ty, $($tag:literal => $variant:ident),+) => {
        impl FixedRow for $ty {
            const WIDTH: usize = 1;
            fn write(&self, out: &mut Writer) {
                out.u8(match self { $(Self::$variant => $tag,)+ });
            }
            fn read(input: &mut Reader<'_>) -> Result<Self> {
                match input.u8()? {
                    $($tag => Ok(Self::$variant),)+
                    v => Err(Error(format!("invalid {} tag {v}", stringify!($ty)))),
                }
            }
        }
    };
}
byte_enum!(VolumeFalloff, 0 => Smoothstep, 1 => Linear, 2 => Quadratic);
byte_enum!(VolumeShapeKind, 0 => Global, 1 => Box, 2 => Sphere);
byte_enum!(LightKind, 0 => Directional, 1 => Point, 2 => Spot, 3 => Rect);
byte_enum!(UiHitTestMode, 0 => Auto, 1 => Block, 2 => PassThrough, 3 => Ignore);
byte_enum!(AssetLoadMode, 0 => Auto, 1 => AlwaysResident, 2 => OnDemand);
byte_enum!(LodMetric, 0 => Distance, 1 => ScreenSize);
byte_enum!(crate::render::skinning::SkinMode, 0 => Linear, 1 => DualQuaternion);
byte_enum!(crate::physics::BodyKind, 0 => Static, 1 => Dynamic, 2 => Kinematic);
byte_enum!(crate::physics::JointType, 0 => Fixed, 1 => Spherical, 2 => Revolute,
    3 => Prismatic, 4 => Rope, 5 => Spring);
byte_enum!(crate::physics::ColliderShape, 0 => Box, 1 => Sphere, 2 => Capsule,
    3 => Cylinder, 4 => ConvexHull, 5 => TriMesh);

impl FixedRow for Option<i32> {
    const WIDTH: usize = 5;
    fn write(&self, out: &mut Writer) {
        out.bool(self.is_some());
        out.i32(self.unwrap_or_default());
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        let present = input.bool()?;
        let value = input.i32()?;
        ensure(present || value == 0, "unexpected stacking index")?;
        Ok(present.then_some(value))
    }
}

impl FixedRow for UiBorderDef {
    const WIDTH: usize = 48;
    fn write(&self, out: &mut Writer) {
        self.width.write(out);
        self.color.write(out);
        self.radius.write(out);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            width: FixedRow::read(input)?,
            color: FixedRow::read(input)?,
            radius: FixedRow::read(input)?,
        })
    }
}

impl FixedRow for UiOutlineDef {
    const WIDTH: usize = 24;
    fn write(&self, out: &mut Writer) {
        out.f32(self.width);
        out.f32(self.offset);
        self.color.write(out);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            width: input.f32()?,
            offset: input.f32()?,
            color: FixedRow::read(input)?,
        })
    }
}

impl LightSpec {
    pub(crate) fn valid_column(&self) -> bool {
        self.intensity.is_finite()
            && self.intensity >= 0.0
            && self.range.is_finite()
            && self.range > 0.0
            && (0.0..=10000.).contains(&self.source_radius)
            && self
                .rect_size
                .into_iter()
                .all(|v| (0.001..=10000.).contains(&v))
            && (0.0..=1.0).contains(&self.baked_diffuse)
            && (0.0..=1.0).contains(&self.flicker)
    }
}

impl CameraSpec {
    pub(super) fn valid_column(&self) -> bool {
        self.camera_pose().valid() && self.exposure.is_finite() && self.exposure > 0.
    }
}

impl PlanarReflection {
    pub(super) fn valid_column(&self) -> bool {
        self.validate().is_ok()
    }
}

impl BakedLightOccluder {
    pub(super) fn valid_column(&self) -> bool {
        self.valid_shape()
            && [
                self.weight,
                self.lightmap_strength,
                self.irradiance_strength,
            ]
            .into_iter()
            .all(|v| (0.0..=1.).contains(&v))
    }
}
