//! The only mutating operation queues editor inputs. All projections below
//! borrow the last published World and do not subscribe to or load anything.
use super::*;
use falx_runtime::{
    application::Application,
    binding::{BindingTarget, Resolved, VolumeBinding},
    ecs::Entity,
    environment::{
        WeatherState, WeatherWeights, WorldClock,
        render_params::{POST_PROCESS, PostProcessSlots, ViewLimits},
    },
    foundation::{ViewId, WorldId},
    scene::{
        Environment, Light, Volume, VolumeListener, VolumeSamplePoint, VolumeShape,
        VolumeShapeKind, World, WorldTransform, WorldVolumeShape,
    },
    volume::{Slot, TraceStep, Value as Parameter, VolumeTarget, VolumeTrace},
};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    World,
    Position { position: [f32; 3], mask: u32 },
    Entity { path: Vec<u32> },
    Live { entity: String },
    View { view: u32, camera: Option<String> },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    State,
    Preview {
        hour: Option<f64>,
        speed: Option<f64>,
        paused: Option<bool>,
        step: Option<f64>,
        weights: Option<BTreeMap<String, f64>>,
        seconds: Option<f64>,
        #[serde(default)]
        retry: bool,
    },
    Trace {
        target: Target,
        group: String,
        field: Option<String>,
        android: Option<bool>,
        sampled_depth: Option<bool>,
    },
    Geometry {
        paths: Vec<Vec<u32>>,
    },
}

fn weights(value: &WeatherWeights) -> BTreeMap<&str, f64> {
    value.iter().collect()
}
fn key(e: Entity) -> String {
    e.to_bits().to_string()
}
fn live(world: &World, id: &str) -> Result<Entity> {
    id.parse()
        .ok()
        .and_then(Entity::try_from_bits)
        .filter(|&e| world.entity_handle(e).is_some())
        .ok_or_else(|| Error("selected entity left World".into()))
}
fn by_path(world: &World, path: &[u32]) -> Result<Entity> {
    world
        .resolve_instance_path(path)
        .ok_or_else(|| Error(format!("entity {path:?} is not mounted")))
}

pub fn worlds(app: &Application) -> Value {
    json!(app.worlds.values().filter(|w| w.id == WorldId(1) || w.id == falx_runtime::gameplay::WORLD_PLAY)
        .map(|w| json!({"world":w.id.0,"instance":w.instance_id.0,"map":w.root_scene_uid(),
            "active":app.active_world==Some(w.id),"play":w.id==falx_runtime::gameplay::WORLD_PLAY,
            "views":w.views.iter().map(|v|json!({"view":v.id.0,"main":key(v.main_camera),
                "cameras":v.cameras.iter().map(|&e|json!({"entity":key(e),"path":w.instance_path(e)})).collect::<Vec<_>>()
            })).collect::<Vec<_>>() })).collect::<Vec<_>>())
}

fn state(w: &World) -> Value {
    let v = w.volumes();
    let clock = w.ecs.resource::<WorldClock>();
    let weather = w.ecs.resource::<WeatherState>();
    let s = v.stats;
    let global = w.effective_global_params();
    json!({"world":w.id.0,"instance":w.instance_id.0,"hour":v.hour(),"speed":clock.speed(),
        "paused":clock.paused(),"weights":v.weather().map(weights),"target":weights(weather.target()),
        "progress":weather.progress(),"ready":v.required_ready(),"diagnostics":v.diagnostics,
        "globals":{"wind":global.wind,"baked_lighting_blend":global.baked_lighting_blend},
        "stats":{"candidates":s.candidates,"distance_tests":s.distance_tests,"track_samples":s.track_samples,
            "programs":s.programs,"waiting":s.waiting,"conflicts":s.conflicts,"rebinds":s.rebinds,
            "writes":s.writes,"removals":s.removals,"samples":s.samples,"cache_hits":s.cache_hits,"prefixes":s.prefixes}})
}

fn point(w: &World, p: VolumeSamplePoint) -> Value {
    json!({"position":p.position.map(|v|v.to_array()),"mask":p.layer_mask,
        "entity":p.source.and_then(|s|w.resolve_entity(s)).map(key),
        "path":p.source.and_then(|s|w.resolve_entity(s)).and_then(|e|w.instance_path(e)),
        "fallback":p.fallback.map(|f|format!("{f:?}"))})
}

fn step(s: &TraceStep) -> Value {
    json!({"source":s.source,"origin":format!("{:?}",s.origin),"profile":s.profile,
        "weight":s.weight,"outcome":format!("{:?}",s.outcome)})
}

fn field(trace: &VolumeTrace, slot: Slot<Parameter>) -> Result<Value> {
    let f = trace
        .sample
        .trace(slot)
        .ok_or_else(|| Error("no field trace".into()))?;
    let branches: BTreeMap<_, _> = f
        .branches
        .iter()
        .map(|(k, b)| {
            (
                k,
                json!({
        "weight":b.weight,"value":b.value,"unrounded_int":b.unrounded_int,
        "steps":b.steps.iter().map(step).collect::<Vec<_>>() }),
            )
        })
        .collect();
    Ok(json!({"baseline":f.baseline,"branches":branches,
        "contributed":trace.sample.contributed(slot),"value":trace.sample.read(slot),
        "overrides":f.overrides.iter().map(step).collect::<Vec<_>>()}))
}

fn candidates(w: &World, t: &VolumeTrace) -> Vec<Value> {
    t.candidates
        .iter()
        .map(|c| {
            json!({"source":format!("{:?}",c.key.source),
        "entity":key(c.entity),"path":w.instance_path(c.entity),"local":c.key.local,
        "priority":c.key.priority,"distance":c.distance,"weight":c.weight})
        })
        .collect()
}

fn bindings<C: BindingTarget + Serialize>(
    w: &World,
    e: Entity,
    out: &mut Vec<Value>,
) -> Result<()> {
    let Some(base) = w.ecs.get::<C>(e) else {
        return Ok(());
    };
    let resolved = w.ecs.get::<Resolved<C>>(e).map(|c| &c.0);
    for b in w.trace_volume_binding::<C>(e)? {
        let table = w
            .volumes()
            .table()
            .ok_or_else(|| Error("missing Volume table".into()))?;
        let owners=b.owners.iter().map(|o|json!({
            "entity":key(o.entity),"path":w.instance_path(o.entity),"index":o.index,
            "group":w.ecs.get::<VolumeBinding>(o.entity).and_then(|d|d.declarations.get(o.index)).map(|d|&d.group)
        })).collect::<Vec<_>>();
        out.push(json!({"entity":key(e),"path":w.instance_path(e),
            "component":C::KEY,"field":b.field,"operation":b.operation,"weight":b.weight,
            "owners":owners,"source":table.field(b.slot)?.key,"trace":field(&b.trace,b.slot)?,
            "point":point(w,b.trace.point),"candidates":candidates(w,&b.trace),
            "base":base,"resolved":resolved.is_some(),"final":resolved.unwrap_or(base)}));
    }
    Ok(())
}

/// A declaration on a Volume can own a field on a different entity. Follow
/// only its already mounted targets. A null target denotes an unresolved link.
fn inspect_bindings(w: &World, e: Entity) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut targets = BTreeSet::from([e]);
    let mut declarations = vec![];
    if let Some(binding) = w.ecs.get::<VolumeBinding>(e) {
        let owner = w
            .entity_handle(e)
            .ok_or_else(|| Error("binding owner left World".into()))?;
        for (index, d) in binding.declarations.iter().enumerate() {
            let target = w.resolve_soft_entity(owner, &d.target);
            let entity = target.and_then(|h| w.resolve_entity(h));
            let sample = if let (Some(h), Some(t)) = (target, entity) {
                targets.insert(t);
                match &d.sampling {
                    Some(s) => w.volume_sample_point_for(owner, h, s),
                    None => w.volume_sample_point(
                        h,
                        &w.ecs.get::<VolumeListener>(t).cloned().unwrap_or_default(),
                    ),
                }
            } else {
                None
            };
            declarations.push(json!({"index":index,"group":d.group,"target":d.target,
                "entity":entity.map(key),"path":entity.and_then(|t|w.instance_path(t)),
                "point":sample.map(|p|point(w,p))}));
        }
    }
    let mut bound = vec![];
    for t in targets {
        bindings::<Light>(w, t, &mut bound)?;
        bindings::<Environment>(w, t, &mut bound)?;
        bindings::<LocalTransform>(w, t, &mut bound)?;
    }
    Ok((declarations, bound))
}

fn geometry(w: &World, path: &[u32]) -> Result<Value> {
    let e = by_path(w, path)?;
    let h = w
        .entity_handle(e)
        .ok_or_else(|| Error("entity left World".into()))?;
    let listener = w.ecs.get::<VolumeListener>(e).cloned().unwrap_or_default();
    let mut result = json!({"path":path,"entity":key(e),"active":w.active_volume_entity(h).is_some(),
        "point":w.volume_sample_point(h,&listener).map(|p|point(w,p))});
    if let Some(v) = w.ecs.get::<Volume>(e) {
        let shape = w.ecs.get::<VolumeShape>(e).copied().unwrap_or_default();
        let model = if shape.kind == VolumeShapeKind::Global {
            Mat4::IDENTITY
        } else {
            w.ecs
                .get::<WorldTransform>(e)
                .ok_or_else(|| Error("missing Volume world pose".into()))?
                .model
        };
        let shape = shape.world(model)?;
        result["bounds"] = json!(shape.bounds(v.blend_distance)?);
        result["volume"] = json!(v);
        result["shape"] = match shape {
            WorldVolumeShape::Global => json!({"kind":"global"}),
            WorldVolumeShape::Box {
                center,
                axes,
                half_extents,
            } => json!({"kind":"box","center":center.to_array(),
                "axes":axes.to_cols_array_2d(),"half_extents":half_extents.to_array()}),
            WorldVolumeShape::Sphere { center, radius } => {
                json!({"kind":"sphere","center":center.to_array(),"radius":radius})
            }
        };
    }
    Ok(result)
}

pub fn execute(
    app: &mut Application,
    world: u32,
    instance: Option<u64>,
    op: Operation,
) -> Result<Value> {
    let w = app
        .worlds
        .get_mut(&WorldId(world))
        .filter(|w| instance.is_none_or(|i| w.instance_id.0 == i))
        .ok_or_else(|| Error("Volume World replaced".into()))?;
    match op {
        Operation::State => Ok(state(w)),
        Operation::Preview {
            hour,
            speed,
            paused,
            step,
            weights,
            seconds,
            retry,
        } => {
            ensure(
                world == 1 && app.active_world == Some(w.id),
                "preview requires the active edit World",
            )?;
            let mut c = w.volume_commands();
            if let Some(dt) = step {
                ensure(dt >= 0. && dt.is_finite(), "invalid preview step")?;
            }
            if let Some(weights) = weights {
                c.transition(weights, seconds.unwrap_or(0.))?;
            }
            if let Some(hour) = hour {
                c.seek(hour)?;
            }
            if let Some(speed) = speed {
                c.set_speed(speed)?;
            }
            if let Some(paused) = paused {
                c.set_paused(paused);
            }
            if let Some(dt) = step {
                c.preview_step(dt)?;
            }
            if retry {
                c.retry_failed();
            }
            Ok(json!({"queued":true}))
        }
        Operation::Geometry { paths } => Ok(json!(
            paths
                .into_iter()
                .map(|p| geometry(w, &p).unwrap_or_else(|e| json!({"path":p,"error":e.0})))
                .collect::<Vec<_>>()
        )),
        Operation::Trace {
            target,
            group,
            field: filter,
            android,
            sampled_depth,
        } => {
            let v = w.volumes();
            let table = v
                .table()
                .ok_or_else(|| Error("no published Volume frame".into()))?;
            let id = table.group_id(&group)?;
            let mut entity = None;
            let mut post = None;
            let trace = match target {
                Target::World => v.trace(VolumeTarget::World, id)?,
                Target::Position { position, mask } => {
                    v.trace_at(id, Vec3::from_array(position), mask)?
                }
                Target::View { view, camera } => {
                    let view = w
                        .views
                        .iter()
                        .find(|v| v.id == ViewId(view))
                        .ok_or_else(|| Error("unknown view".into()))?;
                    let e = camera
                        .map(|s| live(w, &s))
                        .transpose()?
                        .unwrap_or(view.main_camera);
                    ensure(view.cameras.contains(&e), "camera outside selected view")?;
                    let h = w
                        .entity_handle(e)
                        .ok_or_else(|| Error("camera left World".into()))?;
                    entity = Some(e);
                    if group == POST_PROCESS {
                        post = w.volume_post_process(
                            view.id,
                            e,
                            ViewLimits {
                                bypass: w.bypass_post_process,
                                android: android.unwrap_or(cfg!(target_os = "android")),
                                sampled_depth: sampled_depth.unwrap_or(true),
                                orthographic: e == view.main_camera
                                    && view.orthographic_height.is_some(),
                            },
                        )?;
                    }
                    v.trace(VolumeTarget::View(view.id, h), id)?
                }
                Target::Entity { .. } | Target::Live { .. } => {
                    let e = match target {
                        Target::Entity { path } => by_path(w, &path)?,
                        Target::Live { entity } => live(w, &entity)?,
                        _ => unreachable!(),
                    };
                    entity = Some(e);
                    let h = w
                        .entity_handle(e)
                        .ok_or_else(|| Error("entity left World".into()))?;
                    let target = VolumeTarget::Entity(h);
                    if v.point(target).is_some() {
                        v.trace(target, id)?
                    } else {
                        // An arbitrary selection may have no subscribed group. Resolve
                        // its real listener without acquiring an override or demand.
                        let listener = w.ecs.get::<VolumeListener>(e).cloned().unwrap_or_default();
                        let p = w
                            .volume_sample_point(h, &listener)
                            .ok_or_else(|| Error("inactive listener".into()))?;
                        let mut t = match p.position {
                            Some(pos) => v.trace_at(id, pos, p.layer_mask)?,
                            None => v.trace(VolumeTarget::World, id)?,
                        };
                        t.point = p;
                        t
                    }
                }
            };
            let mut fields = BTreeMap::new();
            for f in &table.group_definition(&group)?.fields {
                if filter.as_ref().is_some_and(|s| s != &f.key) {
                    continue;
                }
                let slot = table.slot::<Parameter>(&group, &f.key)?;
                let mut data = field(&trace, slot)?;
                data["final"] = if let Some(post) = &post {
                    json!(PostProcessSlots::field_value(&post.settings, &f.key))
                } else {
                    data["value"].clone()
                };
                fields.insert(&f.key, data);
            }
            ensure(
                filter.is_none() || !fields.is_empty(),
                "unknown Volume trace field",
            )?;
            let (declarations, bound) = entity
                .map(|e| inspect_bindings(w, e))
                .transpose()?
                .unwrap_or_default();
            let adjustments = post
                .iter()
                .flat_map(|p| &p.adjustments)
                .map(|a| json!({"fields":a.fields,"reason":a.reason}))
                .collect::<Vec<_>>();
            Ok(
                json!({"state":state(w),"point":point(w,trace.point),"group":group,
                "candidates":candidates(w,&trace),"fields":fields,"bindings":bound,
                "declarations":declarations,"adjustments":adjustments}),
            )
        }
    }
}
