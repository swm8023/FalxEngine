use falx_runtime::{
    fileloader::{
        material_v2::{MaterialCullMode, MaterialRenderStateOverrides, ParamValue},
        uid::AssetUid,
    },
    foundation::Result,
    gameplay::{GameplayContext, GameplayHost},
    scene::DynamicMaterial,
};

const DYNAMIC_BASE_UID: &str = "b2000003-0000-4000-8000-000000000021";
const DISSOLVE_TEMPLATE_UID: &str = "b2000003-0000-4000-8000-000000000022";

#[derive(Default)]
pub struct Behavior {
    elapsed: f32,
    swapped_to_mask: bool,
    hero_material: Option<DynamicMaterial>,
}

impl GameplayHost for Behavior {
    fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
        let base_uid = AssetUid::parse(DYNAMIC_BASE_UID)?;
        if let Ok(mut dyn_mat) = ctx.create_dynamic_material(base_uid) {
            // Pure raster-state PSO swap (0 shader compile)
            let _ = dyn_mat.set_render_state(
                ctx.assets,
                MaterialRenderStateOverrides {
                    cull: Some(MaterialCullMode::None),
                    ..Default::default()
                },
            );
            if let Some(hero) = ctx.find_entity("DynamicHero") {
                ctx.set_entity_material(hero, 0, dyn_mat.handle());
            }
            self.hero_material = Some(dyn_mat);
        }

        // Layer 4 per-entity custom_data (phase + tint) without breaking material batching
        for (name, phase, tint) in [
            ("FoliageMaster", 0.0_f32, [0.0, 0.25, 0.0, 0.0]),
            ("FoliageMid", 1.7_f32, [0.35, 0.12, 0.0, 0.0]),
            ("FoliageLeaf", 3.4_f32, [0.45, 0.35, 0.05, 0.0]),
        ] {
            if let Some(entity) = ctx.find_entity(name) {
                let _ = ctx.set_entity_custom_data(entity, [[phase, 1.0, 0.0, 0.0], tint]);
            }
        }
        ctx.log("V2_SHOWCASE_STARTED");
        Ok(())
    }

    fn on_update(&mut self, ctx: &mut GameplayContext<'_>, dt: f32) -> Result<()> {
        self.elapsed += dt;

        // Layer 1 Global / Per-View UserGlobals (@group(0) @binding(12))
        let gust = 0.8 + 0.4 * (self.elapsed * 1.3).sin();
        ctx.set_global_wind([0.75 * gust, 0.0, 0.42 * gust, 0.35]);
        ctx.set_global_param(0, [self.elapsed, gust, 0.0, 1.0]);

        // Layer 3 Zero-Compile DynamicMaterial uniform update + pre-compiled Opaque->Mask swap
        if let Some(dyn_mat) = self.hero_material.as_mut() {
            let pulse = 0.5 + 0.5 * (self.elapsed * 2.2).sin();
            let _ = dyn_mat.set_param(
                ctx.assets,
                "base_color",
                ParamValue::Vec4([0.2 + 0.7 * pulse, 0.55, 1.0 - 0.5 * pulse, 1.0]),
            );
            let _ = dyn_mat.set_param(
                ctx.assets,
                "emissive_factor",
                ParamValue::Vec4([0.12 * pulse, 0.32 * pulse, 0.65 * pulse, 1.0]),
            );
            if !self.swapped_to_mask && self.elapsed >= 1.5 {
                let dissolve_uid = AssetUid::parse(DISSOLVE_TEMPLATE_UID)?;
                if dyn_mat
                    .swap_material_copying_params(ctx.assets, dissolve_uid)
                    .is_ok()
                {
                    self.swapped_to_mask = true;
                    ctx.log("V2_DYNAMIC_SWAPPED_TO_MASK");
                }
            }
            if self.swapped_to_mask {
                let cutoff = 0.25 + 0.35 * (0.5 + 0.5 * (self.elapsed * 1.8).sin());
                let _ = dyn_mat.set_param(ctx.assets, "alpha_cutoff", ParamValue::F32(cutoff));
            }
        }
        Ok(())
    }
}
