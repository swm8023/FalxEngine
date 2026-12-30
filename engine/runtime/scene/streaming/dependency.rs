//! Three-tier scene & cell dependency classification (`all_package` / `startup` / `initial_stream`)
//! honoring explicit `falx.cell_box` domains (`Persistent` / `Manual always_loaded`),
//! `falx.load_mode`, unified `falx.lod` (`entry_lod`), and `SoftAssetRef` exclusion.

use crate::fileloader::{
    ecs_asset::{Document, FalxComponent, Record},
    uid::{AssetUid, ResourceKind},
    world_format::CellAsset,
};
use crate::residency::AssetLoadMode;
use crate::scene::components::{
    AnimatorSpec, Behaviors, CellBox, CellBoxMode, EnvironmentSpec, Hierarchy, Lightmap,
    LoadModeSpec, LodSpec, MeshDefinition, MeshRendererSpec, UiDocument, Visible, Volume,
    VolumeProfileBinding, VolumeShape, VolumeShapeKind, registry,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

impl Document {
    pub fn dependencies(&self) -> Vec<AssetUid> {
        self.all_package_dependencies()
    }

    pub fn all_package_dependencies(&self) -> Vec<AssetUid> {
        let mut ids = BTreeSet::new();
        ids.extend(self.default_font);
        for e in &self.entities {
            ids.extend(e.all_package_dependencies());
        }
        ids.into_iter().collect()
    }

    /// Returns assets that MUST be ready for startup / first-frame activation.
    ///
    /// - In partitioned worlds (`world_partition.enabled == true` or explicit `falx.cell_box`
    ///   domains present), only entities inside a `Persistent` domain, an `always_loaded = true`
    ///   `CellBox`, or tagged `LoadMode::AlwaysResident` contribute startup dependencies.
    ///   Entities under `Streaming` (`auto_partition`) or non-`always_loaded` `Manual` boxes
    ///   (including local scripts, local UIs, and local lights) are streamed spatially on demand.
    /// - In unpartitioned single scenes, all entities follow the single-scene startup rule
    ///   (`Behaviors`, `UiDocument`, and `AlwaysResident` render assets).
    pub fn startup_dependencies(&self) -> Vec<AssetUid> {
        let mut ids = BTreeSet::new();
        ids.extend(self.default_font);

        let uses_domains = self.world_partition.as_ref().is_some_and(|w| w.enabled)
            || self
                .entities
                .iter()
                .any(|e| e.read::<CellBox>().ok().flatten().is_some());

        if !uses_domains {
            for e in &self.entities {
                ids.extend(e.startup_dependencies());
            }
            return ids.into_iter().collect();
        }

        let by_id: HashMap<u32, &Record> = self.entities.iter().map(|e| (e.id, e)).collect();
        let mut cache: HashMap<u32, bool> = HashMap::with_capacity(self.entities.len());

        fn is_in_resident_domain(
            id: u32,
            by_id: &HashMap<u32, &Record>,
            cache: &mut HashMap<u32, bool>,
            visiting: &mut BTreeSet<u32>,
        ) -> bool {
            if let Some(&cached) = cache.get(&id) {
                return cached;
            }
            if !visiting.insert(id) {
                return false;
            }
            let resident = if let Some(rec) = by_id.get(&id) {
                if let Ok(Some(sb)) = rec.read::<CellBox>() {
                    sb.mode == CellBoxMode::Persistent || sb.always_loaded
                } else if let Ok(Some(h)) = rec.read::<Hierarchy>()
                    && let Some(parent_id) = h.parent
                {
                    is_in_resident_domain(parent_id, by_id, cache, visiting)
                } else {
                    false
                }
            } else {
                false
            };
            visiting.remove(&id);
            cache.insert(id, resident);
            resident
        }

        for e in &self.entities {
            let mut visiting = BTreeSet::new();
            let in_resident_domain = is_in_resident_domain(e.id, &by_id, &mut cache, &mut visiting);
            let mode = e.load_mode();
            if in_resident_domain {
                for (uid, _) in e.initial_stream_dependencies() {
                    ids.insert(uid);
                }
            } else if mode == AssetLoadMode::AlwaysResident {
                ids.extend(e.startup_dependencies());
            } else {
                ids.extend(e.volume_baseline());
            }
        }
        ids.into_iter().collect()
    }
}

impl Record {
    /// Only the default Global profile gates startup. Weather transitions and
    /// local volumes use their own requests, including when stored in Cell 0.
    pub fn volume_baseline(&self) -> Option<AssetUid> {
        let binding = self.read::<VolumeProfileBinding>().ok()??;
        if !self.read::<Volume>().ok()??.enabled
            || self.read::<VolumeShape>().ok()?.unwrap_or_default().kind != VolumeShapeKind::Global
        {
            return None;
        }
        binding.default_profile.filter(|uid| !uid.is_nil())
    }

    pub fn load_mode(&self) -> AssetLoadMode {
        self.read::<LoadModeSpec>()
            .ok()
            .flatten()
            .map_or(AssetLoadMode::Auto, |m| m.mode)
    }

    pub fn is_visible(&self) -> bool {
        self.read::<Visible>()
            .ok()
            .flatten()
            .is_none_or(|v| v.value)
    }

    /// Returns ALL assets referenced by this entity (including hidden entities, `OnDemand`,
    /// `SoftAssetRef`, all LOD tiers, and `falx.level` scene references) for packaging and analysis.
    pub fn all_package_dependencies(&self) -> BTreeSet<AssetUid> {
        self.filtered_dependencies(|_| true, true)
    }

    pub fn dependencies(&self) -> BTreeSet<AssetUid> {
        self.all_package_dependencies()
    }

    /// Returns assets required for immediate startup/activation of this record in isolation:
    /// - `Behaviors` and `UiDocument` (excluding `soft_asset` / `SoftAssetRef` fields)
    /// - Heavy render assets ONLY when `LoadMode::AlwaysResident` is explicitly set
    ///   (and for multi-level `LodSpec`, strictly only the `entry_lod` tier).
    pub fn startup_dependencies(&self) -> BTreeSet<AssetUid> {
        self.startup_dependencies_with_models(&BTreeMap::new())
    }

    pub(crate) fn startup_dependencies_with_models(
        &self,
        models: &BTreeMap<AssetUid, MeshDefinition>,
    ) -> BTreeSet<AssetUid> {
        let mut ids = BTreeSet::new();
        ids.extend(self.volume_baseline());
        if let Ok(Some(behaviors)) = self.read::<Behaviors>() {
            for b in behaviors.bindings {
                if !b.behavior.is_nil() {
                    ids.insert(b.behavior);
                }
            }
        }
        if let Ok(Some(ui)) = self.read::<UiDocument>()
            && !ui.asset.is_nil()
        {
            ids.insert(ui.asset);
        }
        if self.load_mode() == AssetLoadMode::AlwaysResident {
            for (uid, _) in self.render_stream_dependencies(models) {
                ids.insert(uid);
            }
        }
        ids
    }

    /// Returns typed assets to enqueue when an unpartitioned `SceneAsset` or persistent `Cell 0`
    /// is loaded:
    /// - Always enqueues `Behaviors` and `UiDocument` (excluding `SoftAssetRef`).
    /// - Enqueues heavy render assets (`MeshRenderer`, `LodSpec` entry tier only, `Environment`,
    ///   `Animator`) ONLY when `LoadMode::AlwaysResident` or (`LoadMode::Auto && Visible(true)`).
    /// - Skips hidden `Auto` entities, `OnDemand` entities, non-entry LOD tiers, and `falx.level`
    ///   child scenes (handled by offline partitioning / Stage 2 streaming).
    pub fn initial_stream_dependencies(&self) -> Vec<(AssetUid, ResourceKind)> {
        self.initial_stream_dependencies_with_models(&BTreeMap::new())
    }

    pub(crate) fn initial_stream_dependencies_with_models(
        &self,
        models: &BTreeMap<AssetUid, MeshDefinition>,
    ) -> Vec<(AssetUid, ResourceKind)> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut push = |uid: AssetUid, kind: ResourceKind| {
            if !uid.is_nil() && seen.insert((uid, kind)) {
                out.push((uid, kind));
            }
        };
        if let Ok(Some(behaviors)) = self.read::<Behaviors>() {
            for b in behaviors.bindings {
                push(b.behavior, ResourceKind::Behavior);
            }
        }
        if let Ok(Some(ui)) = self.read::<UiDocument>() {
            push(ui.asset, ResourceKind::UiLayout);
        }
        if let Some(profile) = self.volume_baseline() {
            push(profile, ResourceKind::VolumeProfile);
        }
        let should_stream_render = match self.load_mode() {
            AssetLoadMode::AlwaysResident => true,
            AssetLoadMode::Auto => self.is_visible(),
            AssetLoadMode::OnDemand => false,
        };
        if should_stream_render {
            for (uid, kind) in self.render_stream_dependencies(models) {
                push(uid, kind);
            }
        }
        out
    }

    fn render_stream_dependencies(
        &self,
        models: &BTreeMap<AssetUid, MeshDefinition>,
    ) -> Vec<(AssetUid, ResourceKind)> {
        let mut out = Vec::new();
        if let Ok(Some(renderer)) = self.read::<MeshRendererSpec>() {
            let lod = self.read::<LodSpec>().ok().flatten();
            if let Some(model) = models.get(&renderer.mesh) {
                // A logical model UID is not a geometry payload. Follow the same entry
                // tier and stable slot precedence as the World binding system.
                let entry = lod
                    .as_ref()
                    .filter(|v| !v.levels.is_empty())
                    .map_or(model.lod.entry_lod, |v| v.entry_lod);
                if let Ok(draw) = model.resolve(entry, &renderer, &[]) {
                    out.push((draw.geometry, ResourceKind::Mesh));
                    out.extend(
                        draw.ranges
                            .into_iter()
                            .filter_map(|v| v.material)
                            .map(|uid| (uid, ResourceKind::Material)),
                    );
                }
            } else {
                let entry = lod.as_ref().map_or(0, |v| v.entry_lod);
                if !renderer.mesh.is_nil() {
                    out.push((renderer.mesh, ResourceKind::Mesh));
                }
                for assignment in renderer.material_overrides {
                    if assignment.lod.is_none_or(|i| i == entry) {
                        out.push((assignment.material, ResourceKind::Material));
                    }
                }
            }
            if !renderer.mesh.is_nil()
                && let Ok(Some(lm)) = self.read::<Lightmap>()
                && !lm.texture.is_nil()
            {
                out.push((lm.texture, ResourceKind::Texture));
            }
        }

        if let Ok(Some(env)) = self.read::<EnvironmentSpec>()
            && let Some(ibl) = env.ibl
            && !ibl.is_nil()
        {
            out.push((ibl, ResourceKind::Ibl));
        }
        if let Ok(Some(actor)) = self.read::<crate::animation::CharacterAnimator>()
            && !actor.graph.is_nil()
        {
            out.push((actor.graph, ResourceKind::AnimationGraph));
        }
        if let Ok(Some(anim)) = self.read::<AnimatorSpec>()
            && !anim.clip.is_nil()
        {
            out.push((anim.clip, ResourceKind::AnimationClip));
        }
        out
    }

    fn filtered_dependencies(
        &self,
        include: impl Fn(&str) -> bool,
        include_soft: bool,
    ) -> BTreeSet<AssetUid> {
        let mut ids = BTreeSet::new();
        let reg = registry();
        for (key, v) in &self.components {
            if !include(key) {
                continue;
            }
            if key == VolumeProfileBinding::KEY {
                if let Ok(Some(binding)) = self.read::<VolumeProfileBinding>() {
                    ids.extend(binding.profile_uids().filter(|uid| !uid.is_nil()));
                }
                continue;
            }
            if let Ok(desc) = reg.get(key) {
                for (f, kind) in desc.fields {
                    let is_soft = kind.contains("SoftAssetRef");
                    if is_soft && !include_soft {
                        continue;
                    }
                    if kind.contains("AssetUid") || kind.starts_with("asset:") || is_soft {
                        collect(&v[*f], true, include_soft, &mut ids);
                    }
                }
            }
            collect(v, false, include_soft, &mut ids);
        }
        ids
    }
}

impl CellAsset {
    /// Returns ALL referenced asset UIDs in this cell for packaging and offline analysis.
    /// Stage 2 runtime streaming MUST NOT eagerly load these for non-persistent cells.
    pub fn dependencies(&self) -> Vec<AssetUid> {
        let mut deps = BTreeSet::new();
        for row in &self.entities {
            deps.extend(row.all_package_dependencies());
        }
        for item in &self.asset_summary {
            if !item.uid.is_nil() {
                deps.insert(item.uid);
            }
        }
        deps.into_iter().collect()
    }

    /// Returns required startup dependencies: populated only for persistent `Cell 0`,
    /// always empty for streamed Stage 2 cells.
    pub fn startup_dependencies(&self) -> Vec<AssetUid> {
        if !self.cell_id.is_persistent() {
            return Vec::new();
        }
        self.entities
            .iter()
            .flat_map(|row| row.startup_dependencies_with_models(&self.models))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

fn collect(v: &Value, asset: bool, include_soft: bool, set: &mut BTreeSet<AssetUid>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                if k == "soft_asset" {
                    if include_soft {
                        collect(x, true, include_soft, set);
                    }
                    continue;
                }
                collect(
                    x,
                    asset
                        || matches!(
                            k.as_str(),
                            "asset"
                                | "behavior"
                                | "texture"
                                | "font"
                                | "mesh"
                                | "material"
                                | "hard_asset"
                                | "materials"
                                | "scene"
                                | "clip"
                                | "ibl"
                        ),
                    include_soft,
                    set,
                );
            }
        }
        Value::Array(a) => {
            for x in a {
                collect(x, asset, include_soft, set);
            }
        }
        Value::String(s) if asset => {
            if let Ok(id) = AssetUid::parse(s)
                && !id.is_nil()
            {
                set.insert(id);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::world_format::{LodMetric, WorldPartitionSettings};
    use crate::scene::components::{
        Binding, CellBox, CellBoxMode, DisplayName, LevelRefSpec, LodLevelSpec, Pose,
    };
    use serde_json::json;
    use std::collections::BTreeMap;

    fn make_base(id: u32, name: &str, parent: Option<u32>, order: u32) -> Record {
        let mut r = Record::new(id);
        r.put(DisplayName { value: name.into() });
        r.put(Hierarchy { parent, order });
        r.put(Pose {
            translation: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        r.put(Visible { value: true });
        r
    }

    #[test]
    fn startup_resolves_model_entry_and_uses_only_its_effective_slots() {
        use crate::scene::components::mesh_definition::tests::{tower, uid};
        let (mut model, mut spec) = tower();
        model.lod.entry_lod = 1;
        spec.set_material("10", None, Some(uid("stone_override")));
        spec.set_material("10", Some(0), Some(uid("near_override")));
        let models = BTreeMap::from([(model.uid, model)]);
        let mut entity = make_base(4, "tower", None, 0);
        entity.put(spec);
        entity.put(LoadModeSpec {
            mode: AssetLoadMode::AlwaysResident,
        });
        entity.put(LodSpec {
            distance_scale: 2.,
            ..Default::default()
        });
        let expected = BTreeSet::from([uid("G1"), uid("frost"), uid("stone_override")]);
        assert_eq!(entity.startup_dependencies_with_models(&models), expected);
        let initial: BTreeSet<_> = entity
            .initial_stream_dependencies_with_models(&models)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(initial, expected);
    }

    #[test]
    fn explicit_persistent_and_manual_always_loaded_vs_streaming_domain_dependencies() {
        let global_beh = AssetUid::deterministic("dep", "global_ctrl");
        let global_hud = AssetUid::deterministic("dep", "global_hud");
        let global_ibl = AssetUid::deterministic("dep", "global_ibl");
        let manual_mesh = AssetUid::deterministic("dep", "manual_always_mesh");
        let local_beh = AssetUid::deterministic("dep", "local_trigger_beh");
        let local_ui = AssetUid::deterministic("dep", "local_kiosk_ui");
        let model = AssetUid::deterministic("dep", "building");
        let lod0_mat = AssetUid::deterministic("dep", "bldg_lod0_mat");
        let lod2_mat = AssetUid::deterministic("dep", "bldg_lod2_mat");
        let sub_scene = AssetUid::deterministic("dep", "sub_outpost");
        let soft_tex = AssetUid::deterministic("dep", "soft_banner_tex");

        let mut doc = Document::new(
            "scene",
            AssetUid::deterministic("dep", "world"),
            "DomainWorld".into(),
        );
        doc.next_id = 20;
        doc.world_partition = Some(WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });

        // 1: Persistent domain
        let mut persistent = make_base(1, "Persistent", None, 0);
        persistent.put(CellBox {
            mode: CellBoxMode::Persistent,
            ..Default::default()
        });
        // 2: Global controller + HUD + IBL under Persistent
        let mut global = make_base(2, "GlobalRig", Some(1), 0);
        global.put(EnvironmentSpec {
            ibl: Some(global_ibl),
            skybox_intensity: 1.0,
            ibl_intensity: 1.0,
            ambient_color: [0.15, 0.18, 0.24],
            ambient_intensity: 0.25,
            probe: None,
        });
        global.put(UiDocument { asset: global_hud });
        global.put(Behaviors {
            bindings: vec![Binding {
                key: 1,
                behavior: global_beh,
                enabled: true,
                overrides: BTreeMap::new(),
            }],
        });

        // 3: Manual always_loaded Cell
        let mut manual_box = make_base(3, "AlwaysLoadedLandmark", None, 1);
        manual_box.put(CellBox {
            mode: CellBoxMode::Manual,
            always_loaded: true,
            ..Default::default()
        });
        let mut landmark = make_base(4, "LandmarkMesh", Some(3), 0);
        landmark.put(MeshRendererSpec {
            material_overrides: vec![],
            mesh: manual_mesh,
            cast_shadow: true,
            receive_shadow: true,
            render_layer_mask: 1,
        });

        // 5: Streaming (auto_partition) domain
        let mut streaming = make_base(5, "Streaming", None, 2);
        streaming.put(CellBox {
            mode: CellBoxMode::AutoPartition,
            ..Default::default()
        });
        // 6: Local trigger behavior + local UI + multi-LOD + soft_asset under Streaming
        let mut local_kiosk = make_base(6, "LocalKiosk", Some(5), 0);
        local_kiosk.put(UiDocument { asset: local_ui });
        let mut overrides = BTreeMap::new();
        overrides.insert("soft_asset".into(), json!(soft_tex.to_canonical()));
        local_kiosk.put(Behaviors {
            bindings: vec![Binding {
                key: 1,
                behavior: local_beh,
                enabled: true,
                overrides,
            }],
        });
        local_kiosk.put(serde_json::from_value::<MeshRendererSpec>(json!({
            "mesh":model,
            "material_overrides":[{"slot":"main","lod":0,"material":lod0_mat}, {"slot":"main","lod":2,"material":lod2_mat}]
        })).unwrap());
        local_kiosk.put(LodSpec {
            lod_range: Some(200.0),
            metric: LodMetric::Distance,
            levels: vec![
                LodLevelSpec { threshold: 40.0 },
                LodLevelSpec { threshold: 100.0 },
                LodLevelSpec { threshold: 200.0 },
            ],
            entry_lod: 2,
            ..LodSpec::default()
        });
        // 7: LevelRef under Streaming
        let mut lref = make_base(7, "OutpostRef", Some(5), 1);
        lref.put(LevelRefSpec {
            scene: sub_scene,
            data_layers: vec![],
        });

        doc.entities = vec![
            persistent,
            global,
            manual_box,
            landmark,
            streaming,
            local_kiosk,
            lref,
        ];
        doc.normalize().unwrap();

        // Startup MUST include Persistent + Manual always_loaded deps, and MUST NOT include
        // Streaming local behavior, local UI, LOD meshes, LevelRef, or soft_asset!
        let startup: BTreeSet<_> = doc.startup_dependencies().into_iter().collect();
        assert!(startup.contains(&global_beh));
        assert!(startup.contains(&global_hud));
        assert!(startup.contains(&global_ibl));
        assert!(startup.contains(&manual_mesh));
        assert!(!startup.contains(&local_beh));
        assert!(!startup.contains(&local_ui));
        assert!(!startup.contains(&model));
        assert!(!startup.contains(&lod0_mat));
        assert!(!startup.contains(&lod2_mat));
        assert!(!startup.contains(&sub_scene));
        assert!(!startup.contains(&soft_tex));

        // Initial stream of local_kiosk includes entry_lod (LOD2) + local_beh + local_ui, NOT LOD0/LOD1/soft_tex.
        let kiosk_stream: BTreeSet<_> = doc
            .entities
            .iter()
            .find(|e| e.id == 6)
            .unwrap()
            .initial_stream_dependencies()
            .into_iter()
            .map(|(u, _)| u)
            .collect();
        assert!(kiosk_stream.contains(&local_beh));
        assert!(kiosk_stream.contains(&local_ui));
        assert!(kiosk_stream.contains(&model));
        assert!(kiosk_stream.contains(&lod2_mat));
        assert!(!kiosk_stream.contains(&lod0_mat));
        assert!(!kiosk_stream.contains(&soft_tex));

        // All package dependencies still preserve EVERYTHING.
        let all_pkg: BTreeSet<_> = doc.all_package_dependencies().into_iter().collect();
        for expected in [
            global_beh,
            global_hud,
            global_ibl,
            manual_mesh,
            local_beh,
            local_ui,
            model,
            lod0_mat,
            lod2_mat,
            sub_scene,
            soft_tex,
        ] {
            assert!(all_pkg.contains(&expected), "missing {expected}");
        }
    }

    #[test]
    fn unpartitioned_scene_hidden_auto_and_ondemand_gating() {
        let hidden_mesh = AssetUid::deterministic("dep2", "hidden");
        let resident_mesh = AssetUid::deterministic("dep2", "resident");
        let on_demand_mesh = AssetUid::deterministic("dep2", "ondemand");

        let mut doc = Document::new(
            "scene",
            AssetUid::deterministic("dep2", "single"),
            "Single".into(),
        );
        doc.next_id = 10;

        let mut r1 = make_base(1, "HiddenAuto", None, 0);
        r1.put(Visible { value: false });
        r1.put(LoadModeSpec {
            mode: AssetLoadMode::Auto,
        });
        r1.put(MeshRendererSpec {
            material_overrides: vec![],
            mesh: hidden_mesh,
            cast_shadow: true,
            receive_shadow: true,
            render_layer_mask: 1,
        });

        let mut r2 = make_base(2, "AlwaysResident", None, 1);
        r2.put(Visible { value: false });
        r2.put(LoadModeSpec {
            mode: AssetLoadMode::AlwaysResident,
        });
        r2.put(MeshRendererSpec {
            material_overrides: vec![],
            mesh: resident_mesh,
            cast_shadow: true,
            receive_shadow: true,
            render_layer_mask: 1,
        });

        let mut r3 = make_base(3, "OnDemand", None, 2);
        r3.put(LoadModeSpec {
            mode: AssetLoadMode::OnDemand,
        });
        r3.put(MeshRendererSpec {
            material_overrides: vec![],
            mesh: on_demand_mesh,
            cast_shadow: true,
            receive_shadow: true,
            render_layer_mask: 1,
        });

        doc.entities = vec![r1, r2, r3];
        doc.normalize().unwrap();

        let startup: BTreeSet<_> = doc.startup_dependencies().into_iter().collect();
        assert!(startup.contains(&resident_mesh));
        assert!(!startup.contains(&hidden_mesh));
        assert!(!startup.contains(&on_demand_mesh));
        assert!(doc.entities[0].initial_stream_dependencies().is_empty());
        assert!(doc.entities[2].initial_stream_dependencies().is_empty());
    }
}
