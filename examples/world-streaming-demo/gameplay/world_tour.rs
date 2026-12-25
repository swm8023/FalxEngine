use falx_runtime::{
    fileloader::uid::{AssetUid, ResourceKind},
    foundation::Result,
    gameplay::{GameplayContext, GameplayHost},
    scene::{Camera, GroupResidencyTable, StreamingBoxStatus, WorldStreamingState},
};

const OUTPOST_EAST_SUBLEVEL_UID: &str = "c3000001-0000-4000-8000-000000000002";
const CODEX_HIDDEN_MAT_UID: &str = "c3000003-0000-4000-8000-000000000010";

#[derive(Default)]
pub struct Behavior {
    elapsed: f32,
    night_enabled: bool,
    preloaded_codex: bool,
    evicted_on_retreat: bool,
    last_stage: u8,
}

fn sample_tour_camera(t: f32) -> ([f32; 3], [f32; 3]) {
    // 14-second looping walk-in / walk-out benchmark:
    //   0..2s:  320m -> 225m (distant Proxy -> enter 256m bucket preload)
    //   2..4s:  225m -> 170m (atomic Proxy -> LOD2 split)
    //   4..6s:  170m -> 85m  (LOD2 -> LOD1)
    //   6..8s:   85m -> 32m  (LOD1 -> LOD0 + 64m close props mount)
    //   8..10s:  32m -> 130m (early LOD0 release while LOD2 remains)
    //  10..12s: 130m -> 320m (atomic LOD2 -> Proxy merge + 256m/64m unmount)
    //  12..14s: 320m -> 520m (deep retreat + Grace TTL/eviction check)
    let cycle = t % 14.0;
    let lerp = |a: f32, b: f32, u: f32| a + (b - a) * u.clamp(0.0, 1.0);
    let (z, y, x) = if cycle < 2.0 {
        let u = cycle / 2.0;
        (lerp(320.0, 225.0, u), lerp(55.0, 42.0, u), lerp(0.0, 18.0, u))
    } else if cycle < 4.0 {
        let u = (cycle - 2.0) / 2.0;
        (lerp(225.0, 170.0, u), lerp(42.0, 32.0, u), lerp(18.0, 24.0, u))
    } else if cycle < 6.0 {
        let u = (cycle - 4.0) / 2.0;
        (lerp(170.0, 85.0, u), lerp(32.0, 22.0, u), lerp(24.0, 12.0, u))
    } else if cycle < 8.0 {
        let u = (cycle - 6.0) / 2.0;
        (lerp(85.0, 32.0, u), lerp(22.0, 12.0, u), lerp(12.0, 0.0, u))
    } else if cycle < 10.0 {
        let u = (cycle - 8.0) / 2.0;
        (lerp(32.0, 130.0, u), lerp(12.0, 28.0, u), lerp(0.0, -18.0, u))
    } else if cycle < 12.0 {
        let u = (cycle - 10.0) / 2.0;
        (lerp(130.0, 320.0, u), lerp(28.0, 55.0, u), lerp(-18.0, -12.0, u))
    } else {
        let u = (cycle - 12.0) / 2.0;
        (lerp(320.0, 520.0, u), lerp(55.0, 72.0, u), lerp(-12.0, 0.0, u))
    };
    ([x, y, z], [0.0, 12.0, 0.0])
}

impl GameplayHost for Behavior {
    fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
        if let Some(cam) = ctx.find_entity("MainCamera") {
            let _ = ctx.set_streaming_source(cam, 1.0);
        }
        ctx.log("WORLD_STREAMING_TOUR_STARTED");
        Ok(())
    }

    fn on_update(&mut self, ctx: &mut GameplayContext<'_>, dt: f32) -> Result<()> {
        self.elapsed += dt;
        let (eye, look_at) = sample_tour_camera(self.elapsed);
        if let Some(view) = ctx.world.views.first() {
            let main_cam = view.main_camera;
            if let Some(mut cam) = ctx.world.ecs.get_mut::<Camera>(main_cam) {
                cam.pose.eye = eye;
                cam.pose.look_at = look_at;
            }
        }

        // Toggle DataLayer ("night_lights") when approaching close range, disable on deep retreat.
        let cycle = self.elapsed % 14.0;
        let want_night = (4.0..10.0).contains(&cycle);
        if want_night != self.night_enabled {
            self.night_enabled = want_night;
            let _ = ctx.set_data_layer("night_lights", want_night);
            ctx.log(format!(
                "WORLD_STREAMING_DATALAYER night_lights={}",
                want_night
            ));
        }

        // Demonstrate deterministic AssetGroup preload & release on demand.
        if (6.0..8.5).contains(&cycle) && !self.preloaded_codex {
            if let Ok(uid) = AssetUid::parse(CODEX_HIDDEN_MAT_UID) {
                ctx.preload_group("codex_showcase", &[(uid, ResourceKind::Material)], false);
                self.preloaded_codex = true;
            }
        } else if cycle >= 10.0 && self.preloaded_codex {
            ctx.release_group("codex_showcase");
            self.preloaded_codex = false;
        }

        // Pin East Outpost briefly at close range, unpin on retreat and reclaim unused assets.
        if cycle >= 12.0 && !self.evicted_on_retreat {
            if let Ok(east_uid) = AssetUid::parse(OUTPOST_EAST_SUBLEVEL_UID) {
                ctx.unpin_sub_level(east_uid);
            }
            let reclaimed = ctx.evict_unused_now();
            self.evicted_on_retreat = true;
            ctx.log(format!(
                "WORLD_STREAMING_EVICT reclaimed={}",
                reclaimed.len()
            ));
        } else if cycle < 2.0 {
            self.evicted_on_retreat = false;
        }

        let stage = (cycle / 2.0) as u8;
        if stage != self.last_stage {
            self.last_stage = stage;
            let mounted = ctx
                .world
                .ecs
                .get_resource::<WorldStreamingState>()
                .map_or(0, |s| {
                    s.boxes
                        .iter()
                        .filter(|b| {
                            matches!(
                                b.status,
                                StreamingBoxStatus::Stage2Loaded
                                    | StreamingBoxStatus::Active
                                    | StreamingBoxStatus::Pinned
                            )
                        })
                        .count()
                });
            let split_groups = ctx
                .world
                .ecs
                .get_resource::<GroupResidencyTable>()
                .map_or(0, |t| t.states.iter().filter(|g| g.is_split).count());
            let stats = ctx.lifecycle.stats();
            ctx.log(format!(
                "WORLD_STREAMING_STAGE stage={} z={:.1} mounted_boxes={} split_groups={} cpu_bytes={} vram_bytes={}",
                stage, eye[2], mounted, split_groups, stats.cpu_bytes, stats.vram_bytes
            ));
        }
        Ok(())
    }
}
