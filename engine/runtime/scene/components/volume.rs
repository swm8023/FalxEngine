//! Persistent volume declarations and shared world-space shape math.
use super::columns::OwnedRow;
use crate::{
    binding::VolumeBinding,
    ecs::Component,
    environment::EnvironmentSettings,
    fileloader::{
        ecs_asset::{FalxComponent, Record},
        uid::AssetUid,
    },
    foundation::{
        Error, Result, ensure,
        math::{Mat3, Mat4, Vec3, Vec4},
    },
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeFalloff {
    #[default]
    Smoothstep,
    Linear,
    Quadratic,
}

/// An influence's blend distance is in world metres, independent of its transform.
#[derive(Component, FalxComponent, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[component(summary_tick)]
#[falx(key = "falx.volume", column(check = Volume::valid), addable, label = "Volume", category = "环境")]
#[serde(default)]
pub struct Volume {
    #[falx(label = "启用")]
    pub enabled: bool,
    #[falx(label = "作用层")]
    pub layer_mask: u32,
    #[falx(label = "优先级")]
    pub priority: i32,
    #[falx(label = "权重")]
    pub weight: f32,
    #[falx(label = "过渡距离", min = 0.0, unit = "m")]
    pub blend_distance: f32,
    #[falx(label = "衰减曲线", choices = "smoothstep,linear,quadratic")]
    pub falloff: VolumeFalloff,
}

impl Default for Volume {
    fn default() -> Self {
        Self {
            enabled: true,
            layer_mask: u32::MAX,
            priority: 0,
            weight: 1.,
            blend_distance: 0.,
            falloff: VolumeFalloff::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeShapeKind {
    #[default]
    Global,
    Box,
    Sphere,
}

/// Box and sphere are centred at the entity's local origin.
#[derive(Component, FalxComponent, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[component(summary_tick)]
#[falx(
    key = "falx.volume_shape",
    column(check = VolumeShape::valid_column),
    addable,
    label = "Volume 形状",
    category = "环境"
)]
#[serde(default)]
pub struct VolumeShape {
    #[falx(label = "形状", choices = "global,box,sphere")]
    pub kind: VolumeShapeKind,
    #[falx(label = "半长", unit = "m")]
    pub half_extents: [f32; 3],
    #[falx(label = "半径", unit = "m")]
    pub radius: f32,
}

impl Default for VolumeShape {
    fn default() -> Self {
        Self {
            kind: VolumeShapeKind::Global,
            half_extents: [1.; 3],
            radius: 1.,
        }
    }
}

#[derive(
    Component, FalxComponent, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[component(summary_tick)]
#[falx(
    key = "falx.volume_profile_binding",
    column_with = crate::scene::components::columns::owned::<Self>(),
    addable,
    label = "Volume Profile",
    category = "环境"
)]
#[serde(default)]
pub struct VolumeProfileBinding {
    #[falx(label = "默认 Profile", nullable)]
    pub default_profile: Option<AssetUid>,
    #[falx(label = "天气变体")]
    pub weather: BTreeMap<String, AssetUid>,
}

/// File addresses deliberately avoid the numeric `entity` field reserved for
/// hard references. The final path item is the target's source ID.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SoftEntityRef {
    #[default]
    #[serde(rename = "self")]
    SelfEntity,
    Local {
        source_id: u32,
    },
    InstancePath {
        root: AssetUid,
        path: Vec<u32>,
    },
}

impl SoftEntityRef {
    /// Structural validation only. A well-formed address may be unmounted.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::SelfEntity => Ok(()),
            Self::Local { source_id } => ensure(*source_id != 0, "invalid local source_id"),
            Self::InstancePath { root, path } => ensure(
                !root.is_nil() && !path.is_empty() && !path.contains(&0),
                "invalid root or instance path",
            ),
        }
    }

    /// `placement` ends just before the IDs of the file being copied. A
    /// copied Level moves its entire subtree, whose own file IDs stay intact.
    pub fn remap_copy(&mut self, root: AssetUid, placement: &[u32], ids: &BTreeMap<u32, u32>) {
        let id = match self {
            Self::Local { source_id } => Some(source_id),
            Self::InstancePath { root: map, path }
                if *map == root && path.starts_with(placement) =>
            {
                path.get_mut(placement.len())
            }
            _ => None,
        };
        if let Some(id) = id
            && let Some(&new) = ids.get(id)
        {
            *id = new;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeSampleMode {
    World,
    #[default]
    #[serde(rename = "self")]
    SelfEntity,
    Anchor,
}

#[derive(Component, FalxComponent, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[component(summary_tick)]
#[falx(
    key = "falx.volume_listener",
    column_with = crate::scene::components::columns::owned::<Self>(),
    addable,
    label = "Volume Listener",
    category = "环境"
)]
#[serde(default)]
pub struct VolumeListener {
    #[falx(label = "采样方式", choices = "world,self,anchor")]
    pub mode: VolumeSampleMode,
    #[falx(label = "采样锚点", nullable)]
    pub anchor: Option<SoftEntityRef>,
    #[falx(label = "作用层")]
    pub layer_mask: u32,
}

impl Default for VolumeListener {
    fn default() -> Self {
        Self {
            mode: VolumeSampleMode::SelfEntity,
            anchor: None,
            layer_mask: u32::MAX,
        }
    }
}

impl Volume {
    fn valid(&self) -> bool {
        self.weight.is_finite() && self.blend_distance.is_finite() && self.blend_distance >= 0.
    }
}

impl VolumeShape {
    fn valid_column(&self) -> bool {
        self.validate().is_ok()
    }
}

impl OwnedRow for VolumeProfileBinding {
    fn check(&self) -> Result<()> {
        ensure(
            self.default_profile.is_none_or(|uid| !uid.is_nil())
                && self
                    .weather
                    .iter()
                    .all(|(key, uid)| !key.trim().is_empty() && !uid.is_nil()),
            "expected nonempty weather keys and non-nil profile UIDs",
        )
    }
}

impl OwnedRow for VolumeListener {
    fn check(&self) -> Result<()> {
        self.anchor.as_ref().map_or(Ok(()), SoftEntityRef::validate)
    }
}

impl OwnedRow for VolumeBinding {
    fn check(&self) -> Result<()> {
        self.validate()
    }
}

impl OwnedRow for EnvironmentSettings {
    fn check(&self) -> Result<()> {
        self.build().map(drop)
    }
}

impl Record {
    /// Copy a scene row with its hierarchy, ordinary hard references and
    /// placement-aware soft references. Pass an empty placement for the root.
    pub fn remap_scene_copy(
        &mut self,
        root: AssetUid,
        placement: &[u32],
        ids: &BTreeMap<u32, u32>,
    ) -> Result<()> {
        let listener = self.read::<VolumeListener>()?;
        let binding = self.read::<VolumeBinding>()?;
        self.remap(ids);
        if let Some(mut binding) = binding {
            for declaration in &mut binding.declarations {
                declaration.target.remap_copy(root, placement, ids);
                if let Some(anchor) = declaration
                    .sampling
                    .as_mut()
                    .and_then(|s| s.anchor.as_mut())
                {
                    anchor.remap_copy(root, placement, ids);
                }
            }
            self.put(binding);
        }
        if let Some(mut listener) = listener
            && let Some(anchor) = &mut listener.anchor
        {
            anchor.remap_copy(root, placement, ids);
            self.put(listener);
        }
        Ok(())
    }

    pub(super) fn validate_volume_components(&self, ui: bool) -> Result<()> {
        let check = |key: &str, result: Result<()>| {
            ensure(!ui, "requires a scene entity")
                .and(result)
                .map_err(|e| Error(format!("entity {} {key}: {e}", self.id)))
        };
        if let Some(v) = self.read::<Volume>()? {
            check(
                Volume::KEY,
                ensure(
                    v.valid(),
                    "expected finite weight and nonnegative blend_distance",
                ),
            )?;
        }
        if let Some(shape) = self.read::<VolumeShape>()? {
            check(VolumeShape::KEY, shape.validate())?;
        }
        if let Some(binding) = self.read::<VolumeProfileBinding>()? {
            check(VolumeProfileBinding::KEY, binding.check())?;
        }
        if let Some(listener) = self.read::<VolumeListener>()? {
            check(VolumeListener::KEY, listener.check())?;
        }
        if let Some(binding) = self.read::<VolumeBinding>()? {
            check(VolumeBinding::KEY, binding.validate())?;
        }
        if let Some(settings) = self.read::<EnvironmentSettings>()? {
            check(EnvironmentSettings::KEY, settings.check())?;
        }
        Ok(())
    }
}

/// World geometry used by sampling, partitioning and viewport drawing. The
/// columns of `axes` are unit vectors and may form a reflected basis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WorldVolumeShape {
    Global,
    Box {
        center: Vec3,
        axes: Mat3,
        half_extents: Vec3,
    },
    Sphere {
        center: Vec3,
        radius: f32,
    },
}

impl VolumeShape {
    pub fn validate(&self) -> Result<()> {
        match self.kind {
            VolumeShapeKind::Global => Ok(()),
            VolumeShapeKind::Box => ensure(
                self.half_extents.iter().all(|h| h.is_finite() && *h > 0.),
                "box requires positive finite half_extents",
            ),
            VolumeShapeKind::Sphere => ensure(
                self.radius.is_finite() && self.radius > 0.,
                "sphere requires a positive finite radius",
            ),
        }
    }

    pub fn world(&self, model: Mat4) -> Result<WorldVolumeShape> {
        self.validate()?;
        if self.kind == VolumeShapeKind::Global {
            return Ok(WorldVolumeShape::Global);
        }
        ensure(
            model.is_finite() && model.row(3) == Vec4::W,
            "invalid affine volume transform",
        )?;
        let center = model.w_axis.truncate();
        let basis = Mat3::from_mat4(model);
        let scale = Vec3::new(
            basis.x_axis.length(),
            basis.y_axis.length(),
            basis.z_axis.length(),
        );
        ensure(
            scale.is_finite() && scale.min_element() > 0.,
            "degenerate volume transform",
        )?;
        let axes = Mat3::from_cols(
            basis.x_axis / scale.x,
            basis.y_axis / scale.y,
            basis.z_axis / scale.z,
        );
        // Check normalized axes so the tolerance is independent of scene units.
        ensure(
            (axes.transpose() * axes).abs_diff_eq(Mat3::IDENTITY, 1e-5),
            "volume transform contains shear",
        )?;
        if self.kind == VolumeShapeKind::Box {
            let half_extents = Vec3::from_array(self.half_extents) * scale;
            ensure(
                half_extents.is_finite() && half_extents.min_element() > 0.,
                "invalid world box extents",
            )?;
            Ok(WorldVolumeShape::Box {
                center,
                axes,
                half_extents,
            })
        } else {
            let radius = self.radius * scale.max_element();
            ensure(
                radius.is_finite() && radius > 0.,
                "invalid world sphere radius",
            )?;
            Ok(WorldVolumeShape::Sphere { center, radius })
        }
    }
}

impl WorldVolumeShape {
    /// Conservative world AABB including the transition, before streaming's
    /// preload margin. Global sources have no spatial bounds.
    pub fn bounds(&self, blend_distance: f32) -> Result<Option<([f32; 3], [f32; 3])>> {
        ensure(
            blend_distance.is_finite() && blend_distance >= 0.,
            "invalid volume blend_distance",
        )?;
        let (center, extent) = match *self {
            Self::Global => return Ok(None),
            Self::Box {
                center,
                axes,
                half_extents,
            } => (center, axes.abs() * half_extents),
            Self::Sphere { center, radius } => (center, Vec3::splat(radius)),
        };
        let min = center - extent - blend_distance;
        let max = center + extent + blend_distance;
        ensure(
            min.is_finite() && max.is_finite(),
            "non-finite volume bounds",
        )?;
        Ok(Some((min.to_array(), max.to_array())))
    }

    /// Euclidean distance outside the shape in metres, zero up to its surface.
    pub fn distance(&self, point: Vec3) -> f32 {
        match *self {
            Self::Global => 0.,
            Self::Box {
                center,
                axes,
                half_extents,
            } => {
                let local = axes.transpose_mul_vec3(point - center).abs();
                let excess = local - half_extents;
                // Preserve inclusive faces after a rotated point's round trip.
                let outside = excess.cmpgt(half_extents * (4. * f32::EPSILON));
                Vec3::select(outside, excess, Vec3::ZERO).length()
            }
            Self::Sphere { center, radius } => (point.distance(center) - radius).max(0.),
        }
    }
}

impl VolumeFalloff {
    pub fn factor(self, distance: f32, blend_distance: f32) -> f32 {
        if !distance.is_finite() || !blend_distance.is_finite() || blend_distance < 0. {
            return 0.;
        }
        if blend_distance == 0. {
            return if distance <= 0. { 1. } else { 0. };
        }
        let u = (1. - distance / blend_distance).clamp(0., 1.);
        match self {
            Self::Smoothstep => u * u * (3. - 2. * u),
            Self::Linear => u,
            Self::Quadratic => u * (2. - u),
        }
    }
}

impl Volume {
    pub(crate) fn weight_at_distance(&self, distance: f32) -> f32 {
        self.weight.clamp(0., 1.) * self.falloff.factor(distance, self.blend_distance)
    }

    /// Pass `None` for a World sample. Streaming activity is checked by the
    /// owning World, independently of this geometric and layer test.
    pub fn effective_weight(
        &self,
        shape: &WorldVolumeShape,
        position: Option<Vec3>,
        layer_mask: u32,
    ) -> f32 {
        if !self.enabled || self.layer_mask & layer_mask == 0 || !self.weight.is_finite() {
            return 0.;
        }
        let weight = self.weight.clamp(0., 1.);
        if matches!(shape, WorldVolumeShape::Global) {
            return weight;
        }
        let Some(point) = position.filter(|p| p.is_finite()) else {
            return 0.;
        };
        self.weight_at_distance(shape.distance(point))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::foundation::Transform;

    #[test]
    fn binding_is_scene_only_and_validates_both_soft_addresses() {
        use crate::binding::BindingDeclaration;

        let mut row = Record::new(3);
        row.put(VolumeBinding::default());
        assert!(row.validate_volume_components(false).is_ok());
        assert!(row.validate_volume_components(true).is_err());
        let invalid = SoftEntityRef::Local { source_id: 0 };
        for (target, anchor) in [
            (invalid.clone(), None),
            (SoftEntityRef::SelfEntity, Some(invalid)),
        ] {
            row.put(VolumeBinding {
                declarations: vec![BindingDeclaration {
                    group: "Sun".into(),
                    target,
                    sampling: Some(VolumeListener {
                        mode: VolumeSampleMode::Anchor,
                        anchor,
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
            });
            let error = row.validate_volume_components(false).unwrap_err();
            assert!(
                error.0.contains("entity 3 falx.volume_binding") && error.0.contains("source_id")
            );
        }
    }

    #[test]
    fn binding_registry_and_copy_preserve_relative_and_external_addresses() {
        let root = AssetUid::deterministic("test", "volume_binding");
        let key = "falx.volume_binding";
        let descriptor = crate::scene::components::registry().get(key).unwrap();
        let mut row = Record::new(1);
        row.components.insert(key.into(), (descriptor.canonicalize)(&serde_json::json!({
            "declarations": [{
                "group": "Sun",
                "target": {"kind":"local", "source_id": 2},
                "sampling": {"mode":"anchor", "anchor":{"kind":"instance_path", "root":root, "path":[3, 4, 2]}}
            }, {
                "group": "Street",
                "target": {"kind":"instance_path", "root":root, "path":[8, 2]}
            }]
        })).unwrap());
        row.remap_scene_copy(root, &[3], &BTreeMap::from([(1, 10), (2, 20), (4, 40)]))
            .unwrap();
        let entries = &row.components[key]["declarations"];
        assert_eq!(entries[0]["target"]["source_id"], 20);
        assert_eq!(
            entries[0]["sampling"]["anchor"]["path"],
            serde_json::json!([3, 40, 2])
        );
        assert_eq!(entries[1]["target"]["path"], serde_json::json!([8, 2]));
        assert_eq!(entries[1]["sampling"], serde_json::Value::Null);
    }

    fn close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
    }

    #[test]
    fn rotated_reflected_box_uses_world_meters_and_expanded_bounds() {
        let transform = Transform {
            translation: [5., -2., 3.],
            rotation: [0., 0., std::f32::consts::FRAC_PI_4],
            scale: [-2., 3., 0.5],
        };
        let shape = VolumeShape {
            kind: VolumeShapeKind::Box,
            half_extents: [2., 1., 2.],
            ..Default::default()
        }
        .world(transform.matrices().0)
        .unwrap();
        let distance = |p| shape.distance(Vec3::from_array(transform.point(p)));
        assert_eq!(distance([0.; 3]), 0.);
        assert_eq!(distance([2., 1., 2.]), 0.);
        close(distance([-2.5, 0., 0.]), 1.);
        close(distance([3.5, 1., 10.]), 5.); // three and four metres past two faces
        let (lo, hi) = shape.bounds(2.).unwrap().unwrap();
        let extent = 7. * std::f32::consts::FRAC_1_SQRT_2 + 2.;
        close(lo[0], 5. - extent);
        close(hi[1], -2. + extent);
        close(lo[2], 0.);
        close(hi[2], 6.);
        for x in [-2., 2.] {
            for y in [-1., 1.] {
                for z in [-2., 2.] {
                    let corner = Vec3::from_array(transform.point([x, y, z]));
                    assert!((corner - 2.).cmpge(Vec3::from_array(lo)).all());
                    assert!((corner + 2.).cmple(Vec3::from_array(hi)).all());
                }
            }
        }
    }

    #[test]
    fn sphere_uses_largest_absolute_scale_and_world_space_transition() {
        let shape = VolumeShape {
            kind: VolumeShapeKind::Sphere,
            radius: 2.,
            ..Default::default()
        }
        .world(
            Transform {
                translation: [1., 2., 3.],
                scale: [1., -3., 2.],
                ..Default::default()
            }
            .matrices()
            .0,
        )
        .unwrap();
        let center = Vec3::new(1., 2., 3.);
        assert_eq!(
            shape.bounds(2.).unwrap(),
            Some(([-7., -6., -5.], [9., 10., 11.]))
        );
        let mut volume = Volume {
            layer_mask: 4,
            ..Default::default()
        };
        let weight = |v: &Volume, r| v.effective_weight(&shape, Some(center + Vec3::X * r), 4);
        assert_eq!(weight(&volume, 0.), 1.);
        assert_eq!(weight(&volume, 6.), 1.);
        assert_eq!(weight(&volume, 6.01), 0.);
        assert_eq!(volume.effective_weight(&shape, None, 4), 0.);
        assert_eq!(volume.effective_weight(&shape, Some(center), 2), 0.);

        volume.blend_distance = 2.;
        for (r, expected) in [(6., 1.), (6.5, 0.84375), (7., 0.5), (8., 0.), (9., 0.)] {
            close(weight(&volume, r), expected);
        }
        volume.falloff = VolumeFalloff::Linear;
        close(weight(&volume, 6.5), 0.75);
        volume.falloff = VolumeFalloff::Quadratic;
        close(weight(&volume, 7.), 0.75);
        volume.weight = 0.5;
        close(weight(&volume, 7.), 0.375);
        volume.weight = 2.;
        close(weight(&volume, 7.), 0.75);
        volume.weight = -1.;
        assert_eq!(weight(&volume, 6.), 0.);
        volume.enabled = false;
        volume.weight = 1.;
        assert_eq!(weight(&volume, 6.), 0.);
    }

    #[test]
    fn global_has_no_bounds_and_local_shapes_diagnose_unrepresentable_geometry() {
        let global = VolumeShape::default().world(Mat4::IDENTITY).unwrap();
        assert_eq!(global.bounds(20.).unwrap(), None);
        assert_eq!(Volume::default().effective_weight(&global, None, 1), 1.);
        let mut shear = Mat4::IDENTITY;
        shear.y_axis.x = 0.1;
        for kind in [VolumeShapeKind::Box, VolumeShapeKind::Sphere] {
            let shape = VolumeShape {
                kind,
                ..Default::default()
            };
            let flat = Mat4::from_scale(Vec3::new(1., 0., 1.));
            assert!(shape.world(flat).unwrap_err().0.contains("degenerate"));
            assert!(shape.world(shear).unwrap_err().0.contains("shear"));
            assert!(shape.world(Mat4::NAN).is_err());
            assert!(shape.world(Mat4::IDENTITY).unwrap().bounds(-1.).is_err());
        }
    }

    #[test]
    fn subtree_copy_only_remaps_the_id_owned_by_the_copied_placement() {
        let root = AssetUid::deterministic("map", "root");
        let other = AssetUid::deterministic("map", "other");
        let ids = BTreeMap::from([(3, 30), (7, 70)]);
        let local = |source_id| SoftEntityRef::Local { source_id };
        let path = |root, path| SoftEntityRef::InstancePath { root, path };
        for (before, after) in [
            (SoftEntityRef::SelfEntity, SoftEntityRef::SelfEntity),
            (local(7), local(70)),
            (local(8), local(8)),
            (path(root, vec![3, 7]), path(root, vec![3, 70])),
            (path(root, vec![3, 7, 7]), path(root, vec![3, 70, 7])),
            (path(root, vec![3, 8, 7]), path(root, vec![3, 8, 7])),
            (path(root, vec![9, 7]), path(root, vec![9, 7])),
            (path(other, vec![3, 7]), path(other, vec![3, 7])),
        ] {
            let mut row = Record::new(3);
            row.put(VolumeListener {
                mode: VolumeSampleMode::Anchor,
                anchor: Some(before),
                ..Default::default()
            });
            row.remap_scene_copy(root, &[3], &ids).unwrap();
            assert_eq!(row.id, 30);
            assert_eq!(row.require::<VolumeListener>().unwrap().anchor, Some(after));
        }
    }
}
