//! Model and material tables contain portable values, never World slots.
//! An instance carries two file indices, its layer mask and two shadow bits.
use super::assets::asset;
use super::*;
use crate::{
    fileloader::{
        cooked::{MAX_SUBMESHES, MaterialSlot},
        world_format::{
            cell_codec::{ModelTableEntry, RuleTableEntry},
            columns::{CellColumns, References, SharedSchema},
        },
    },
    foundation::binary::sha256,
    scene::streaming::lod_cut::rules::LodRule,
};

const MODELS: &str = "models";
const OVERRIDES: &str = "overrides";
const RULES: &str = "rules";
const GROUPS: &str = "groups";
const NONE: u32 = u32::MAX;

fn index(i: u32) -> Option<u32> {
    (i != NONE).then_some(i)
}

fn read_list<T>(
    r: &mut Reader<'_>,
    limit: usize,
    mut read: impl FnMut(&mut Reader<'_>) -> Result<T>,
) -> Result<Vec<T>> {
    let count = r.u32()? as usize;
    ensure(
        count <= limit && count <= r.remaining(),
        "invalid table item count",
    )?;
    (0..count).map(|_| read(r)).collect()
}

fn write_slots(out: &mut Writer, file: &impl FileWriter, slots: &[MaterialSlot]) -> Result<()> {
    out.u32(slots.len() as u32);
    for slot in slots {
        out.string(&slot.id);
        out.string(&slot.display_name);
        out.u32(
            slot.default_material
                .map(|v| file.dependency(v))
                .transpose()?
                .unwrap_or(NONE),
        );
    }
    Ok(())
}

fn read_slots(input: &mut Reader<'_>, deps: &[Dependency]) -> Result<Vec<MaterialSlot>> {
    read_list(input, MAX_SUBMESHES * 256, |r| {
        Ok(MaterialSlot {
            id: r.string(256)?,
            display_name: r.string(r.remaining())?,
            default_material: index(r.u32()?)
                .map(|i| asset(deps, i, ResourceKind::Material))
                .transpose()?,
        })
    })
}

fn write_model(model: &ModelTableEntry, file: &impl FileWriter) -> Result<Vec<u8>> {
    let mut out = Writer::default();
    let m = &model.definition;
    out.bytes(m.uid.as_bytes());
    out.bytes(&sha256(model.version.as_bytes()));
    m.aabb_min.write(&mut out);
    m.aabb_max.write(&mut out);
    write_slots(&mut out, file, &m.slots)?;
    out.u32(m.levels.len() as u32);
    for level in &m.levels {
        out.u32(file.dependency(level.geometry)?);
        out.u32(level.ranges.len() as u32);
        for slot in &level.ranges {
            out.string(slot);
        }
        write_slots(&mut out, file, &level.exceptions)?;
    }
    out.f32(m.lod.lod_range.unwrap_or(0.));
    write_rule(&mut out, &RuleTableEntry::from_defaults(&m.lod));
    if !m.cluster_rendering {
        out.bool(false);
    }
    Ok(out.0)
}

fn read_model(row: &[u8], deps: &[Dependency]) -> Result<(u64, MeshDefinition)> {
    let mut r = Reader::new(row);
    let uid = AssetUid(r.fixed()?);
    // Match the World revision used by source/file model hot replacement.
    let version = r.u64()?;
    r.bytes(24)?;
    let aabb_min = FixedRow::read(&mut r)?;
    let aabb_max = FixedRow::read(&mut r)?;
    let slots = read_slots(&mut r, deps)?;
    let levels = read_list(&mut r, 256, |r| {
        Ok(MeshLevel {
            geometry: asset(deps, r.u32()?, ResourceKind::Mesh)?,
            ranges: read_list(r, MAX_SUBMESHES, |r| r.string(256))?,
            exceptions: read_slots(r, deps)?,
        })
    })?;
    let range = r.f32()?;
    let rule = read_rule(&mut r)?;
    // Older model rows end after the rule. New rows only append the opt-out.
    let cluster_rendering = r.remaining() == 0 || r.bool()?;
    r.done()?;
    let lod = MeshLodDefaults {
        lod_range: (range != 0.).then_some(range),
        metric: rule.metric,
        entry_lod: rule.entry,
        hysteresis_ratio: rule.hysteresis,
        preload_margin_ratio: rule.preload,
        thresholds: rule.thresholds,
    };
    let model = MeshDefinition {
        uid,
        cluster_rendering,
        aabb_min,
        aabb_max,
        slots,
        levels,
        lod,
    };
    model.validate("model table", 0)?;
    Ok((version, model))
}

fn write_overrides(values: &[MaterialOverride], file: &impl FileWriter) -> Result<Vec<u8>> {
    let mut out = Writer::default();
    for value in values {
        out.string(&value.slot);
        out.u32(file.dependency(value.material)?);
        out.bool(value.lod.is_some());
        if let Some(lod) = value.lod {
            out.u8(lod);
        }
    }
    Ok(out.0)
}

fn read_overrides(row: &[u8], deps: &[Dependency]) -> Result<Vec<MaterialOverride>> {
    let mut r = Reader::new(row);
    let mut spec = MeshRendererSpec::new(AssetUid::NIL);
    while r.remaining() > 0 {
        spec.material_overrides.push(MaterialOverride {
            slot: r.string(256)?,
            material: asset(deps, r.u32()?, ResourceKind::Material)?,
            lod: if r.bool()? { Some(r.u8()?) } else { None },
        });
    }
    ensure(!spec.material_overrides.is_empty(), "empty override list")?;
    spec.validate()?;
    Ok(spec.material_overrides)
}

pub(super) struct Renderer {
    pub model: u32,
    pub overrides: Option<u32>,
    pub layer: u32,
    pub cast: bool,
    pub receive: bool,
}

impl Renderer {
    pub const WIDTH: usize = 14;
    pub fn read(row: &[u8]) -> Result<Self> {
        let mut r = Reader::new(row);
        Ok(Self {
            model: r.u32()?,
            overrides: index(r.u32()?),
            layer: r.u32()?,
            cast: r.bool()?,
            receive: r.bool()?,
        })
    }
}

impl FileColumn for MeshRenderer {
    const SCHEMA: ColumnSchema = ColumnSchema {
        encoding: Encoding::Fixed {
            width: Renderer::WIDTH,
            validate: |row, refs| {
                let value = Renderer::read(row)?;
                refs.shared(MODELS, value.model)?;
                if let Some(i) = value.overrides {
                    refs.shared(OVERRIDES, i)?;
                }
                Ok(())
            },
        },
        shared: &[
            SharedSchema {
                key: MODELS,
                encoding: Encoding::Variable(|row, refs| {
                    let model = read_model(row, refs.dependencies())?;
                    if let Some(out) = refs.shared_output::<Tables>() {
                        out.models.push(model);
                    }
                    Ok(())
                }),
            },
            SharedSchema {
                key: OVERRIDES,
                encoding: Encoding::Variable(|row, refs| {
                    let overrides = read_overrides(row, refs.dependencies())?;
                    if let Some(out) = refs.shared_output::<Tables>() {
                        out.overrides.push(overrides);
                    }
                    Ok(())
                }),
            },
        ],
    };
    fn encode(rows: &[&Record], file: &mut impl FileWriter) -> Result<Vec<u8>> {
        let mut out = Writer(Vec::with_capacity(Renderer::WIDTH * rows.len()));
        let mut models = BTreeMap::new();
        for row in rows {
            let spec = row.require::<MeshRendererSpec>()?;
            let i = match models.entry(spec.mesh) {
                std::collections::btree_map::Entry::Occupied(e) => *e.get(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    let model = file
                        .input(row.id)
                        .and_then(|v| v.model.as_deref())
                        .ok_or_else(|| {
                            Error(format!("entity {}: missing model {}", row.id, spec.mesh))
                        })?;
                    let bytes = write_model(model, file)?;
                    *e.insert(file.intern(MODELS, bytes)?)
                }
            };
            let list = if spec.material_overrides.is_empty() {
                NONE
            } else {
                file.intern(OVERRIDES, write_overrides(&spec.material_overrides, file)?)?
            };
            out.u32(i);
            out.u32(list);
            out.u32(spec.render_layer_mask);
            out.bool(spec.cast_shadow);
            out.bool(spec.receive_shadow);
        }
        Ok(out.0)
    }
}

fn write_rule(out: &mut Writer, rule: &RuleTableEntry) {
    rule.metric.write(out);
    out.u8(rule.entry);
    out.f32(rule.hysteresis);
    out.f32(rule.preload);
    out.u32(rule.thresholds.len() as u32);
    for &value in &rule.thresholds {
        out.f32(value);
    }
}

fn read_rule(r: &mut Reader<'_>) -> Result<RuleTableEntry> {
    Ok(RuleTableEntry {
        metric: FixedRow::read(r)?,
        entry: r.u8()?,
        hysteresis: r.f32()?,
        preload: r.f32()?,
        thresholds: read_list(r, 256, |r| r.f32())?,
    })
}

fn rule_row(row: &[u8]) -> Result<RuleTableEntry> {
    let mut r = Reader::new(row);
    let value = read_rule(&mut r)?;
    r.done()?;
    Ok(value)
}

fn intern_rule(file: &mut impl FileWriter, rule: &RuleTableEntry) -> Result<u32> {
    let mut out = Writer::default();
    write_rule(&mut out, rule);
    file.intern(RULES, out.0)
}

/// A single tier has no cut unless distance or group membership gates it.
/// Level-only anchors consume their authored parameters in LevelSystem.
fn selected(model: Option<&MeshDefinition>, range: Option<f32>, member: bool, proxy: bool) -> bool {
    member || proxy || model.is_some_and(|m| m.levels.len() > 1 || range.is_some())
}

/// Split only when the final ECS component sets differ. In Edit an inherited
/// column must not become a saved override on capture.
#[derive(PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub struct SceneLayout {
    main: bool,
    selection: bool,
    member: bool,
    proxy: bool,
    fixed: bool,
    authored: bool,
}

impl SceneLayout {
    pub fn emits(&self, key: &str) -> bool {
        key != LodSpec::KEY || self.selection || self.authored
    }
}

pub fn layout(
    row: &Record,
    input: Option<&ResolvedInput>,
    purpose: Purpose,
) -> Result<SceneLayout> {
    let lod = row.read::<LodSpec>()?;
    let model = input.and_then(|v| v.model.as_ref()).map(|m| &m.definition);
    let member = lod.as_ref().is_some_and(|l| l.parent_group.is_some());
    let proxy = lod.as_ref().is_some_and(|l| l.represents_group.is_some());
    let selection = selected(model, input.and_then(|v| v.range), member, proxy);
    let authored =
        lod.is_some() && (purpose == Purpose::Edit || row.components.contains_key(Level::KEY));
    Ok(SceneLayout {
        main: row.read::<CameraSpec>()?.is_some_and(|c| c.is_main),
        selection,
        member,
        proxy,
        fixed: (selection || row.components.contains_key(Level::KEY))
            && lod.as_ref().is_some_and(|l| l.bounds_override.is_some()),
        authored,
    })
}

// Flags describe only this LOD column. The source range and the explicit
// rule bit remain independent even for a byte-identical default rule.
const CUSTOM: u8 = 1;
const MEMBER: u8 = 2;
const PROXY: u8 = 4;
const FIXED: u8 = 8;
const SOURCE: u8 = 16;
const RANGE: u8 = 32;
const SPLIT: u8 = 64;

impl FileColumn for LodSpec {
    const SCHEMA: ColumnSchema = ColumnSchema {
        encoding: Encoding::Variable(|row, refs| Selection::read(row, Some(refs)).map(drop)),
        shared: &[
            SharedSchema {
                key: RULES,
                encoding: Encoding::Variable(|row, refs| {
                    let value = rule_row(row)?;
                    let rule = value.compile()?;
                    if let Some(out) = refs.shared_output::<Tables>() {
                        out.rules.push((value, rule));
                    }
                    Ok(())
                }),
            },
            SharedSchema {
                key: GROUPS,
                encoding: Encoding::Fixed {
                    width: 4,
                    validate: |row, refs| {
                        let id = Reader::new(row).u32()?;
                        if let Some(out) = refs.shared_output::<Tables>() {
                            out.groups.push(id);
                        }
                        Ok(())
                    },
                },
            },
        ],
    };
    fn encode(rows: &[&Record], file: &mut impl FileWriter) -> Result<Vec<u8>> {
        let mut defaults = BTreeMap::new();
        variable(rows, |row| {
            let source = row.read::<Self>()?;
            let preserve = source.is_some()
                && (file.purpose() == Purpose::Edit || row.components.contains_key(Level::KEY));
            let lod = source.unwrap_or_default();
            let input = file
                .input(row.id)
                .ok_or_else(|| Error(format!("missing LOD input {}", row.id)))?;
            let range = input.range;
            let scale = input.multiplier;
            let model = input.model.clone();
            let mut out = Writer::default();
            let custom = !lod.levels.is_empty();
            let mut flags = 0;
            for (present, flag) in [
                (custom, CUSTOM),
                (lod.parent_group.is_some(), MEMBER),
                (lod.represents_group.is_some(), PROXY),
                (lod.bounds_override.is_some(), FIXED),
                (preserve, SOURCE),
                (lod.lod_range.is_some(), RANGE),
                (preserve && lod.split_threshold.is_some(), SPLIT),
            ] {
                if present {
                    flags |= flag;
                }
            }
            out.u8(flags);
            out.f32(range.unwrap_or(0.));
            out.f32(scale);
            let default = if let Some(model) = &model {
                let m = &model.definition;
                if let Some(&i) = defaults.get(&m.uid) {
                    i
                } else {
                    let i = if m.lod.thresholds.is_empty() {
                        NONE
                    } else {
                        intern_rule(file, &RuleTableEntry::from_defaults(&m.lod))?
                    };
                    defaults.insert(m.uid, i);
                    i
                }
            } else {
                NONE
            };
            out.u32(default);
            if custom {
                out.u32(intern_rule(file, &RuleTableEntry::from_lod(&lod))?);
            } else if preserve {
                lod.metric.write(&mut out);
                out.u8(lod.entry_lod);
                out.f32(lod.hysteresis_ratio);
                out.f32(lod.preload_margin_ratio);
            }
            for id in [lod.parent_group, lod.represents_group]
                .into_iter()
                .flatten()
            {
                out.u32(file.intern(GROUPS, id.to_le_bytes().to_vec())?);
            }
            if let Some((center, radius)) = lod.bounds_override {
                center.write(&mut out);
                out.f32(radius);
            }
            if preserve && let Some(split) = lod.split_threshold {
                out.f32(split);
            }
            Ok(out.0)
        })
    }
}

pub(super) struct Selection {
    pub range: Option<f32>,
    pub scale: f32,
    pub default: Option<u32>,
    pub custom: Option<u32>,
    pub member: Option<u32>,
    pub proxy: Option<u32>,
    pub fixed: Option<([f32; 3], f32)>,
    pub source: Option<LodSpec>,
    explicit_range: bool,
}

impl Selection {
    pub fn read(row: &[u8], mut refs: Option<&mut References<'_>>) -> Result<Self> {
        let mut r = Reader::new(row);
        let flags = r.u8()?;
        let range = r.f32()?;
        let scale = r.f32()?;
        ensure(
            flags < 128 && range >= 0. && scale > 0. && (flags & RANGE == 0 || range > 0.),
            "invalid LOD flags, range or scale",
        )?;
        let default = index(r.u32()?);
        let custom = if flags & CUSTOM != 0 {
            Some(r.u32()?)
        } else {
            None
        };
        let mut source = (flags & SOURCE != 0).then(LodSpec::default);
        if let Some(lod) = &mut source {
            if flags & RANGE != 0 {
                lod.lod_range = Some(range);
            }
            lod.distance_scale = scale;
            if custom.is_none() {
                lod.metric = FixedRow::read(&mut r)?;
                lod.entry_lod = r.u8()?;
                lod.hysteresis_ratio = r.f32()?;
                lod.preload_margin_ratio = r.f32()?;
            }
        }
        let member = if flags & MEMBER != 0 {
            Some(r.u32()?)
        } else {
            None
        };
        let proxy = if flags & PROXY != 0 {
            Some(r.u32()?)
        } else {
            None
        };
        if let Some(refs) = &mut refs {
            for i in [default, custom].into_iter().flatten() {
                refs.shared(RULES, i)?;
            }
            for i in [member, proxy].into_iter().flatten() {
                refs.shared(GROUPS, i)?;
            }
        }
        ensure(member.is_none() || member != proxy, "cyclic HLOD group")?;
        let fixed = if flags & FIXED != 0 {
            let center = FixedRow::read(&mut r)?;
            let radius = r.f32()?;
            ensure(radius >= 0., "invalid fixed radius")?;
            Some((center, radius))
        } else {
            None
        };
        if flags & SPLIT != 0 {
            let lod = source
                .as_mut()
                .ok_or_else(|| Error("split without authored LOD".into()))?;
            lod.split_threshold = Some(r.f32()?);
        }
        r.done()?;
        Ok(Self {
            range: (range > 0.).then_some(range),
            scale,
            default,
            custom,
            member,
            proxy,
            fixed,
            source,
            explicit_range: flags & RANGE != 0,
        })
    }

    pub fn resolve(&mut self, model: Option<&MeshDefinition>, tables: &Tables) -> Result<bool> {
        let default = self.default.map(|i| &tables.rules[i as usize].0);
        let custom = self.custom.map(|i| &tables.rules[i as usize].0);
        if let Some(model) = model {
            let lod = &model.lod;
            ensure(
                default.map_or(lod.thresholds.is_empty(), |r| {
                    r.metric == lod.metric
                        && r.entry == lod.entry_lod
                        && r.thresholds == lod.thresholds
                        && r.hysteresis == lod.hysteresis_ratio
                        && r.preload == lod.preload_margin_ratio
                }),
                "missing or inconsistent model rule",
            )?;
            ensure(
                custom.or(default).map_or(1, |r| r.thresholds.len()) == model.levels.len(),
                "model tier count mismatch",
            )?;
            ensure(
                self.explicit_range || self.range == lod.lod_range,
                "invalid inherited range",
            )?;
        } else {
            ensure(
                default.is_none() && custom.is_none(),
                "rule without a model",
            )?;
        }
        if let Some(lod) = &mut self.source {
            if let Some(rule) = custom {
                lod.metric = rule.metric;
                lod.entry_lod = rule.entry;
                lod.hysteresis_ratio = rule.hysteresis;
                lod.preload_margin_ratio = rule.preload;
                lod.levels = rule
                    .thresholds
                    .iter()
                    .map(|&threshold| LodLevelSpec { threshold })
                    .collect();
            }
            lod.parent_group = self.member.map(|i| tables.groups[i as usize]);
            lod.represents_group = self.proxy.map(|i| tables.groups[i as usize]);
            lod.bounds_override = self.fixed;
            lod.validate()?;
        }
        Ok(selected(
            model,
            self.range,
            self.member.is_some(),
            self.proxy.is_some(),
        ))
    }
}

#[derive(Default)]
pub(super) struct Tables {
    pub models: Vec<(u64, MeshDefinition)>,
    pub overrides: Vec<Vec<MaterialOverride>>,
    pub rules: Vec<(RuleTableEntry, LodRule)>,
    pub groups: Vec<u32>,
}

impl Tables {
    pub fn check(&self, cell: &CellColumns<'_>) -> Result<()> {
        for block in &cell.shared {
            let count = match (block.component, block.key) {
                (MeshRenderer::KEY, MODELS) => self.models.len(),
                (MeshRenderer::KEY, OVERRIDES) => self.overrides.len(),
                (LodSpec::KEY, RULES) => self.rules.len(),
                (LodSpec::KEY, GROUPS) => self.groups.len(),
                _ => 0,
            };
            if count != block.rows as usize {
                return Err(Error(format!(
                    "Cell {}: missing table adapter {}.{}",
                    cell.uid, block.component, block.key
                )));
            }
        }
        Ok(())
    }
}
