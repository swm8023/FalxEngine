//! Asset references are typed zero-based indices. Optional fields use a
//! presence byte. The store and any residency requests belong to the World.
use super::*;
use crate::fileloader::{
    cooked::{ReflectionProbe, UiImageDef, UiImageScaleMode, UiTextAlign, UiTextDef},
    world_format::columns::{Column, References},
};

pub(super) fn asset(deps: &[Dependency], index: u32, kind: ResourceKind) -> Result<AssetUid> {
    let dep = deps
        .get(index as usize)
        .ok_or_else(|| Error(format!("missing dependency {index}")))?;
    if dep.kind != kind {
        return Err(Error(format!(
            "dependency {index}: expected {kind:?}, got {:?}",
            dep.kind
        )));
    }
    Ok(dep.uid)
}

pub(super) trait AssetRow: ComponentFields {
    const WIDTH: Option<usize> = None;
    fn write(&self, out: &mut Writer, file: &impl FileWriter) -> Result<()>;
    fn read(input: &mut Reader<'_>, deps: &[Dependency]) -> Result<Self>;
    fn validate_refs(&self, _: &References<'_>) -> Result<()> {
        Ok(())
    }
}

fn decode<T: AssetRow>(bytes: &[u8], deps: &[Dependency]) -> Result<T> {
    let mut input = Reader::new(bytes);
    let value = T::read(&mut input, deps)?;
    input.done()?;
    Ok(value)
}

fn check<T: AssetRow>(bytes: &[u8], refs: &mut References<'_>) -> Result<()> {
    decode::<T>(bytes, refs.dependencies())?.validate_refs(refs)
}

pub(super) fn read<T: AssetRow>(
    column: &Column<'_>,
    count: usize,
    deps: &[Dependency],
) -> Result<Vec<T>> {
    let read = |row: &[u8]| decode::<T>(row, deps);
    match T::WIDTH {
        Some(width) => column.data.chunks_exact(width).map(read).collect(),
        None => variable_rows(&column.data, count)?.map(read).collect(),
    }
}

impl<T: FalxComponent> FileColumn for T
where
    T::Fields: AssetRow,
{
    const SCHEMA: ColumnSchema = ColumnSchema::new(match T::Fields::WIDTH {
        Some(width) => Encoding::Fixed {
            width,
            validate: check::<T::Fields>,
        },
        None => Encoding::Variable(check::<T::Fields>),
    });

    fn encode(rows: &[&Record], file: &mut impl FileWriter) -> Result<Vec<u8>> {
        if let Some(width) = T::Fields::WIDTH {
            let mut out = Writer(Vec::with_capacity(width * rows.len()));
            for r in rows {
                r.require::<T::Fields>()?.write(&mut out, file)?;
            }
            return Ok(out.0);
        }
        variable(rows, |r| {
            let mut out = Writer::default();
            r.require::<T::Fields>()?.write(&mut out, file)?;
            Ok(out.0)
        })
    }
}

impl AssetRow for UiDocument {
    const WIDTH: Option<usize> = Some(4);
    fn write(&self, out: &mut Writer, file: &impl FileWriter) -> Result<()> {
        out.u32(file.dependency(self.asset)?);
        Ok(())
    }
    fn read(input: &mut Reader<'_>, deps: &[Dependency]) -> Result<Self> {
        Ok(Self {
            asset: asset(deps, input.u32()?, ResourceKind::UiLayout)?,
        })
    }
}

impl AssetRow for Level {
    fn write(&self, out: &mut Writer, file: &impl FileWriter) -> Result<()> {
        out.u32(file.dependency(self.scene)?);
        for layer in &self.data_layers {
            out.string(layer);
        }
        Ok(())
    }
    fn read(input: &mut Reader<'_>, deps: &[Dependency]) -> Result<Self> {
        let scene = asset(deps, input.u32()?, ResourceKind::Scene)?;
        let mut data_layers = Vec::new();
        while input.remaining() > 0 {
            data_layers.push(input.string(input.remaining())?);
        }
        Ok(Self { scene, data_layers })
    }
}

impl AssetRow for CharacterAnimator {
    const WIDTH: Option<usize> = Some(10);

    fn write(&self, out: &mut Writer, file: &impl FileWriter) -> Result<()> {
        out.u32(file.dependency(self.graph)?);
        out.bool(self.root_motion);
        out.u32(self.stride);
        out.bool(self.critical);
        Ok(())
    }

    fn read(input: &mut Reader<'_>, deps: &[Dependency]) -> Result<Self> {
        let actor = Self {
            graph: asset(deps, input.u32()?, ResourceKind::AnimationGraph)?,
            root_motion: input.bool()?,
            stride: input.u32()?,
            critical: input.bool()?,
        };
        ensure(
            actor.stride > 0,
            "character animation requires positive stride",
        )?;
        Ok(actor)
    }
}

impl AssetRow for TransformAnimator {
    const WIDTH: Option<usize> = Some(10);
    fn write(&self, out: &mut Writer, file: &impl FileWriter) -> Result<()> {
        out.u32(file.dependency(self.clip.uid)?);
        out.f32(self.speed);
        out.bool(self.playing);
        out.bool(self.looping);
        Ok(())
    }
    fn read(input: &mut Reader<'_>, deps: &[Dependency]) -> Result<Self> {
        let clip = asset(deps, input.u32()?, ResourceKind::AnimationClip)?;
        let speed = input.f32()?;
        ensure((-4.0..=4.0).contains(&speed), "invalid animation speed")?;
        Ok(AnimatorSpec {
            clip,
            speed,
            playing: input.bool()?,
            looping: input.bool()?,
        }
        .into())
    }
}

impl AssetRow for EnvironmentSpec {
    fn write(&self, out: &mut Writer, file: &impl FileWriter) -> Result<()> {
        out.bool(self.ibl.is_some());
        if let Some(uid) = self.ibl {
            out.u32(file.dependency(uid)?);
        }
        out.f32(self.skybox_intensity);
        out.f32(self.ibl_intensity);
        self.ambient_color.write(out);
        out.f32(self.ambient_intensity);
        out.bool(self.probe.is_some());
        if let Some(probe) = &self.probe {
            probe.position.write(out);
            probe.min.write(out);
            probe.max.write(out);
        }
        Ok(())
    }
    fn read(input: &mut Reader<'_>, deps: &[Dependency]) -> Result<Self> {
        let ibl = if input.bool()? {
            Some(asset(deps, input.u32()?, ResourceKind::Ibl)?)
        } else {
            None
        };
        let skybox_intensity = input.f32()?;
        let ibl_intensity = input.f32()?;
        let ambient_color = FixedRow::read(input)?;
        let ambient_intensity = input.f32()?;
        ensure(
            skybox_intensity >= 0. && ibl_intensity >= 0. && ambient_intensity >= 0.,
            "invalid environment intensity",
        )?;
        let probe = if input.bool()? {
            let probe = ReflectionProbe {
                position: FixedRow::read(input)?,
                min: FixedRow::read(input)?,
                max: FixedRow::read(input)?,
            };
            probe.validate()?;
            Some(probe)
        } else {
            None
        };
        Ok(Self {
            ibl,
            skybox_intensity,
            ibl_intensity,
            ambient_color,
            ambient_intensity,
            probe,
        })
    }
}

impl AssetRow for Lightmap {
    fn write(&self, out: &mut Writer, file: &impl FileWriter) -> Result<()> {
        out.u32(file.dependency(self.texture)?);
        self.uv_transform.write(out);
        out.f32(self.scale);
        out.bool(self.dual_state);
        out.bool(self.baked_model.is_some());
        if let Some(matrix) = self.baked_model {
            matrix.write(out);
        }
        Ok(())
    }
    fn read(input: &mut Reader<'_>, deps: &[Dependency]) -> Result<Self> {
        let value = Self {
            texture: asset(deps, input.u32()?, ResourceKind::Texture)?,
            uv_transform: FixedRow::read(input)?,
            scale: input.f32()?,
            dual_state: input.bool()?,
            baked_model: if input.bool()? {
                Some(FixedRow::read(input)?)
            } else {
                None
            },
        };
        value.validate()?;
        Ok(value)
    }
}

impl AssetRow for Image {
    fn write(&self, out: &mut Writer, file: &impl FileWriter) -> Result<()> {
        out.u32(file.dependency(self.value.texture)?);
        self.value.tint.write(out);
        match self.value.scale_mode {
            UiImageScaleMode::Stretch => out.u8(0),
            UiImageScaleMode::Sliced {
                left,
                right,
                top,
                bottom,
            } => {
                out.u8(1);
                [left, right, top, bottom].write(out);
            }
        }
        Ok(())
    }
    fn read(input: &mut Reader<'_>, deps: &[Dependency]) -> Result<Self> {
        let texture = asset(deps, input.u32()?, ResourceKind::Texture)?;
        let tint = FixedRow::read(input)?;
        let scale_mode = match input.u8()? {
            0 => UiImageScaleMode::Stretch,
            1 => UiImageScaleMode::Sliced {
                left: input.f32()?,
                right: input.f32()?,
                top: input.f32()?,
                bottom: input.f32()?,
            },
            _ => return Err(Error("invalid UI image mode".into())),
        };
        Ok(Self {
            value: UiImageDef {
                texture,
                tint,
                scale_mode,
            },
        })
    }
}

impl AssetRow for Text {
    fn write(&self, out: &mut Writer, file: &impl FileWriter) -> Result<()> {
        let value = &self.value;
        out.string(&value.content);
        out.bool(value.font.is_some());
        if let Some(font) = value.font {
            out.u32(file.dependency(font)?);
        }
        out.f32(value.size);
        out.bool(value.line_height.is_some());
        if let Some(height) = value.line_height {
            out.f32(height);
        }
        value.color.write(out);
        out.u8(match value.align {
            UiTextAlign::Left => 0,
            UiTextAlign::Center => 1,
            UiTextAlign::Right => 2,
        });
        out.bool(value.wrap);
        Ok(())
    }
    fn read(input: &mut Reader<'_>, deps: &[Dependency]) -> Result<Self> {
        let value = UiTextDef {
            content: input.string(input.remaining())?,
            font: if input.bool()? {
                Some(asset(deps, input.u32()?, ResourceKind::Font)?)
            } else {
                None
            },
            size: input.f32()?,
            line_height: if input.bool()? {
                Some(input.f32()?)
            } else {
                None
            },
            color: FixedRow::read(input)?,
            align: match input.u8()? {
                0 => UiTextAlign::Left,
                1 => UiTextAlign::Center,
                2 => UiTextAlign::Right,
                _ => return Err(Error("invalid UI text alignment".into())),
            },
            wrap: input.bool()?,
        };
        Ok(Self { value })
    }
}

impl AssetRow for Behaviors {
    fn write(&self, out: &mut Writer, file: &impl FileWriter) -> Result<()> {
        for binding in &self.bindings {
            out.u32(binding.key);
            out.u32(file.dependency(binding.behavior)?);
            out.bool(binding.enabled);
            // The final Binding owns its dynamic properties. Entity fields
            // remain persistent IDs for Gameplay's placement-local lookup.
            let bytes = json_bytes(&binding.overrides)?;
            out.u32(u32::try_from(bytes.len()).map_err(|_| Error("oversize behavior".into()))?);
            out.bytes(&bytes);
        }
        Ok(())
    }
    fn read(input: &mut Reader<'_>, deps: &[Dependency]) -> Result<Self> {
        let mut bindings = Vec::new();
        let mut keys = BTreeSet::new();
        while input.remaining() != 0 {
            let key = input.u32()?;
            ensure(key != 0 && keys.insert(key), "invalid behavior key")?;
            let behavior = asset(deps, input.u32()?, ResourceKind::Behavior)?;
            let enabled = input.bool()?;
            let size = input.u32()? as usize;
            let overrides = read_json(input.bytes(size)?)?;
            bindings.push(Binding {
                key,
                behavior,
                enabled,
                overrides,
            });
        }
        Ok(Self { bindings })
    }
    fn validate_refs(&self, refs: &References<'_>) -> Result<()> {
        self.visit_references(|id, _| refs.entity(id))
    }
}

impl Behaviors {
    pub(super) fn visit_references(
        &self,
        mut check: impl FnMut(u32, Option<&str>) -> Result<()>,
    ) -> Result<()> {
        fn visit(v: &Value, check: &mut impl FnMut(u32, Option<&str>) -> Result<()>) -> Result<()> {
            match v {
                Value::Object(fields) => {
                    if let Some(id) = v.get("entity").and_then(Value::as_u64) {
                        let id = u32::try_from(id)
                            .map_err(|_| Error("invalid behavior entity".into()))?;
                        check(id, v.get("component").and_then(Value::as_str))?;
                    }
                    for child in fields.values() {
                        visit(child, check)?;
                    }
                }
                Value::Array(items) => {
                    for child in items {
                        visit(child, check)?;
                    }
                }
                _ => {}
            }
            Ok(())
        }
        for binding in &self.bindings {
            for value in binding.overrides.values() {
                visit(value, &mut check)?;
            }
        }
        Ok(())
    }
}
