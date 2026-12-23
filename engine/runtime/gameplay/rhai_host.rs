//! Sandboxed Rhai `GameMode` host exposing `world / ui / input / game` APIs directly onto
//! Falx's unified `bevy_ecs::World`.

use crate::ecs::Entity;
use crate::fileloader::cooked::UiVal;
use crate::fileloader::uid::AssetUid;
use crate::foundation::{CameraPose, Error, Result, Transform};
use crate::gameplay::components::{GameplayProps, GameplayTags, GameplayValue};
use crate::gameplay::session::{DeferredGameplayCmd, GameplayContext, GameplayHost};
use crate::input::{InputState, KeyCode, MouseButton};
use crate::scene::{Camera, Light, LocalTransform, Name, TransformAnimator, Visibility};
use crate::ui::{
    UiBackgroundColor, UiCheckbox, UiComputedNode, UiDropdown, UiEvent, UiIdIndex, UiImage,
    UiModal, UiNode, UiProgressBar, UiRadioGroup, UiScrollPosition, UiSlider, UiText, UiTextInput,
    UiToggle, UiVisible,
};
use rhai::{AST, Array, CallFnOptions, Dynamic, Engine, EvalAltResult, INT, Map, Scope};
use std::cell::Cell;

/// Default maximum Rhai VM operations allowed per lifecycle hook invocation (catches infinite loops).
pub const DEFAULT_MAX_OPERATIONS_PER_FRAME: u64 = 200_000;

thread_local! {
    static ACTIVE_CTX: Cell<*mut GameplayContext<'static>> = const { Cell::new(std::ptr::null_mut()) };
}

struct ActiveCtxGuard {
    prev: *mut GameplayContext<'static>,
}

impl ActiveCtxGuard {
    fn enter(ctx: &mut GameplayContext<'_>) -> Self {
        let ptr = (ctx as *mut GameplayContext<'_>).cast::<GameplayContext<'static>>();
        let prev = ACTIVE_CTX.with(|cell| cell.replace(ptr));
        Self { prev }
    }
}

impl Drop for ActiveCtxGuard {
    fn drop(&mut self) {
        ACTIVE_CTX.with(|cell| cell.set(self.prev));
    }
}

fn with_ctx<R>(f: impl FnOnce(&mut GameplayContext<'_>) -> R) -> std::result::Result<R, Box<EvalAltResult>> {
    let ptr = ACTIVE_CTX.with(Cell::get);
    if ptr.is_null() {
        return Err("gameplay context is not active".into());
    }
    // SAFETY: `ActiveCtxGuard` guarantees `ptr` points to a valid exclusive `&mut GameplayContext`
    // on the current thread for the entire duration of the Rhai invocation.
    let ctx = unsafe { &mut *ptr };
    Ok(f(ctx))
}

#[derive(Clone, Copy, Debug)]
struct ScriptCtx;
#[derive(Clone, Copy, Debug)]
struct WorldApi;
#[derive(Clone, Copy, Debug)]
struct UiApi;
#[derive(Clone, Copy, Debug)]
struct InputApi;
#[derive(Clone, Copy, Debug)]
struct GameApi;

/// Rhai-backed `GameplayHost` compiling one `.rhai` `GameMode` script into a sandboxed `Engine`.
pub struct RhaiGameplayHost {
    name: String,
    engine: Engine,
    ast: AST,
    scope: Scope<'static>,
    has_start: bool,
    has_ui_event: bool,
    has_update: bool,
    has_stop: bool,
}

impl RhaiGameplayHost {
    pub fn compile(name: &str, source: &str, max_operations: u64) -> Result<Self> {
        let engine = build_sandboxed_engine(max_operations);
        let ast = engine
            .compile(source)
            .map_err(|e| Error(format!("compile script '{name}': {e}")))?;

        let mut has_start = false;
        let mut has_ui_event = false;
        let mut has_update = false;
        let mut has_stop = false;
        for f in ast.iter_functions() {
            match (f.name, f.params.len()) {
                ("on_start", 1) => has_start = true,
                ("on_ui_event", 2) => has_ui_event = true,
                ("on_update", 2) => has_update = true,
                ("on_stop", 1) => has_stop = true,
                _ => {}
            }
        }

        let mut scope = Scope::new();
        let _ = engine
            .eval_ast_with_scope::<Dynamic>(&mut scope, &ast)
            .map_err(|e| Error(format!("init script '{name}': {e}")))?;

        Ok(Self {
            name: name.to_owned(),
            engine,
            ast,
            scope,
            has_start,
            has_ui_event,
            has_update,
            has_stop,
        })
    }

    fn call_hook<A: rhai::FuncArgs>(
        &mut self,
        ctx: &mut GameplayContext<'_>,
        fn_name: &str,
        args: A,
    ) -> Result<()> {
        let _guard = ActiveCtxGuard::enter(ctx);
        let opts = CallFnOptions::new().eval_ast(false);
        self.engine
            .call_fn_with_options::<Dynamic>(opts, &mut self.scope, &self.ast, fn_name, args)
            .map(|_| ())
            .map_err(|e| Error(format!("script '{}' in {fn_name}(): {e}", self.name)))
    }
}

impl GameplayHost for RhaiGameplayHost {
    fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
        if self.has_start {
            self.call_hook(ctx, "on_start", (ScriptCtx,))
        } else {
            Ok(())
        }
    }

    fn on_ui_event(&mut self, ctx: &mut GameplayContext<'_>, event: &UiEvent) -> Result<()> {
        if self.has_ui_event {
            let ev_map = ui_event_to_map(event);
            self.call_hook(ctx, "on_ui_event", (ScriptCtx, ev_map))
        } else {
            Ok(())
        }
    }

    fn on_update(&mut self, ctx: &mut GameplayContext<'_>, dt: f32) -> Result<()> {
        if self.has_update {
            self.call_hook(ctx, "on_update", (ScriptCtx, f64::from(dt)))
        } else {
            Ok(())
        }
    }

    fn on_stop(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
        if self.has_stop {
            self.call_hook(ctx, "on_stop", (ScriptCtx,))
        } else {
            Ok(())
        }
    }
}

fn ui_event_to_map(ev: &UiEvent) -> Map {
    let mut m = Map::new();
    match ev {
        UiEvent::Click { id, .. } => {
            m.insert("kind".into(), Dynamic::from("click"));
            m.insert("id".into(), Dynamic::from(id.clone()));
        }
        UiEvent::ValueChanged { id, value, .. } => {
            m.insert("kind".into(), Dynamic::from("value_changed"));
            m.insert("id".into(), Dynamic::from(id.clone()));
            m.insert("value".into(), Dynamic::from(f64::from(*value)));
        }
        UiEvent::Toggled { id, checked, .. } => {
            m.insert("kind".into(), Dynamic::from("toggled"));
            m.insert("id".into(), Dynamic::from(id.clone()));
            m.insert("checked".into(), Dynamic::from(*checked));
        }
        UiEvent::SelectionChanged {
            id, index, value, ..
        } => {
            m.insert("kind".into(), Dynamic::from("selection_changed"));
            m.insert("id".into(), Dynamic::from(id.clone()));
            m.insert("index".into(), Dynamic::from(*index as INT));
            m.insert("value".into(), Dynamic::from(value.clone()));
        }
        UiEvent::TextChanged { id, text, .. } => {
            m.insert("kind".into(), Dynamic::from("text_changed"));
            m.insert("id".into(), Dynamic::from(id.clone()));
            m.insert("text".into(), Dynamic::from(text.clone()));
        }
        UiEvent::Submitted { id, text, .. } => {
            m.insert("kind".into(), Dynamic::from("submitted"));
            m.insert("id".into(), Dynamic::from(id.clone()));
            m.insert("text".into(), Dynamic::from(text.clone()));
        }
        UiEvent::ModalClosed { id, .. } => {
            m.insert("kind".into(), Dynamic::from("modal_closed"));
            m.insert("id".into(), Dynamic::from(id.clone()));
        }
    }
    m
}

fn entity_to_id(e: Entity) -> INT {
    e.to_bits() as INT
}

fn id_to_entity(id: INT) -> Option<Entity> {
    if id <= 0 {
        return None;
    }
    Entity::try_from_bits(id as u64)
}

fn dyn_to_f32(v: Dynamic) -> f32 {
    if let Ok(f) = v.as_float() {
        f as f32
    } else if let Ok(i) = v.as_int() {
        i as f32
    } else {
        0.0
    }
}

fn dyn_to_gameplay_value(v: Dynamic) -> GameplayValue {
    if let Ok(b) = v.as_bool() {
        GameplayValue::Bool(b)
    } else if let Ok(i) = v.as_int() {
        GameplayValue::Int(i)
    } else if let Ok(f) = v.as_float() {
        GameplayValue::Float(f)
    } else if let Ok(s) = v.clone().into_string() {
        GameplayValue::String(s)
    } else if let Some(arr) = v.clone().try_cast::<Array>()
        && arr.len() == 3
    {
        GameplayValue::Vec3([
            dyn_to_f32(arr[0].clone()),
            dyn_to_f32(arr[1].clone()),
            dyn_to_f32(arr[2].clone()),
        ])
    } else {
        GameplayValue::String(v.to_string())
    }
}

fn gameplay_value_to_dyn(v: &GameplayValue) -> Dynamic {
    match v {
        GameplayValue::Bool(b) => Dynamic::from(*b),
        GameplayValue::Int(i) => Dynamic::from(*i),
        GameplayValue::Float(f) => Dynamic::from(*f),
        GameplayValue::String(s) => Dynamic::from(s.clone()),
        GameplayValue::Vec3([x, y, z]) => Dynamic::from(vec![
            Dynamic::from(f64::from(*x)),
            Dynamic::from(f64::from(*y)),
            Dynamic::from(f64::from(*z)),
        ]),
    }
}

fn vec3_to_array(v: [f32; 3]) -> Array {
    vec![
        Dynamic::from(f64::from(v[0])),
        Dynamic::from(f64::from(v[1])),
        Dynamic::from(f64::from(v[2])),
    ]
}

fn vec2_to_array(v: [f32; 2]) -> Array {
    vec![Dynamic::from(f64::from(v[0])), Dynamic::from(f64::from(v[1]))]
}

fn build_sandboxed_engine(max_operations: u64) -> Engine {
    let mut engine = Engine::new();
    engine.set_max_operations(max_operations.max(1_000));
    engine.set_max_call_levels(32);
    engine.set_max_expr_depths(64, 32);
    engine.set_max_string_size(64 * 1024);
    engine.set_max_array_size(4096);
    engine.set_max_map_size(2048);

    engine
        .register_type_with_name::<ScriptCtx>("GameplayCtx")
        .register_type_with_name::<WorldApi>("WorldApi")
        .register_type_with_name::<UiApi>("UiApi")
        .register_type_with_name::<InputApi>("InputApi")
        .register_type_with_name::<GameApi>("GameApi");

    // Top-level ctx sub-API getters + convenience log()
    engine
        .register_get("world", |_: &mut ScriptCtx| WorldApi)
        .register_get("ui", |_: &mut ScriptCtx| UiApi)
        .register_get("input", |_: &mut ScriptCtx| InputApi)
        .register_get("game", |_: &mut ScriptCtx| GameApi)
        .register_fn("log", |_: &mut ScriptCtx, msg: &str| {
            let _ = with_ctx(|ctx| ctx.log(msg));
        });

    register_world_api(&mut engine);
    register_ui_api(&mut engine);
    register_input_api(&mut engine);
    register_game_api(&mut engine);

    engine
}

fn register_world_api(engine: &mut Engine) {
    engine.register_fn("find_entity", |_: &mut WorldApi, name: &str| -> INT {
        with_ctx(|ctx| {
            let mut q = ctx.world.ecs.query::<(Entity, &Name)>();
            for (e, n) in q.iter(&ctx.world.ecs) {
                if n.0 == name {
                    return entity_to_id(e);
                }
            }
            0
        })
        .unwrap_or(0)
    });

    engine.register_fn("find_by_tag", |_: &mut WorldApi, tag: &str| -> Array {
        with_ctx(|ctx| {
            let mut out = Array::new();
            let mut q = ctx.world.ecs.query::<(Entity, &GameplayTags)>();
            for (e, tags) in q.iter(&ctx.world.ecs) {
                if tags.has(tag) {
                    out.push(Dynamic::from(entity_to_id(e)));
                }
            }
            out
        })
        .unwrap_or_default()
    });

    engine.register_fn("spawn_empty", |_: &mut WorldApi, name: &str| -> INT {
        with_ctx(|ctx| {
            let e = ctx
                .world
                .ecs
                .spawn((
                    Name(name.to_owned()),
                    LocalTransform(Transform::default()),
                    Visibility(true),
                    GameplayTags::default(),
                    GameplayProps::default(),
                ))
                .id();
            entity_to_id(e)
        })
        .unwrap_or(0)
    });

    engine.register_fn("despawn", |_: &mut WorldApi, id: INT| -> bool {
        with_ctx(|ctx| {
            let Some(e) = id_to_entity(id) else {
                return false;
            };
            if ctx.world.ecs.entities().contains(e) {
                ctx.world.ecs.despawn(e);
                true
            } else {
                false
            }
        })
        .unwrap_or(false)
    });

    engine.register_fn("get_position", |_: &mut WorldApi, id: INT| -> Array {
        with_ctx(|ctx| {
            id_to_entity(id)
                .and_then(|e| ctx.world.ecs.get::<LocalTransform>(e))
                .map(|t| vec3_to_array(t.0.translation))
                .unwrap_or_else(|| vec3_to_array([0.0; 3]))
        })
        .unwrap_or_else(|_| vec3_to_array([0.0; 3]))
    });

    engine.register_fn(
        "set_position",
        |_: &mut WorldApi, id: INT, x: Dynamic, y: Dynamic, z: Dynamic| {
            let _ = with_ctx(|ctx| {
                if let Some(e) = id_to_entity(id)
                    && let Some(mut t) = ctx.world.ecs.get_mut::<LocalTransform>(e)
                {
                    t.0.translation = [dyn_to_f32(x), dyn_to_f32(y), dyn_to_f32(z)];
                }
            });
        },
    );

    engine.register_fn("get_rotation", |_: &mut WorldApi, id: INT| -> Array {
        with_ctx(|ctx| {
            id_to_entity(id)
                .and_then(|e| ctx.world.ecs.get::<LocalTransform>(e))
                .map(|t| vec3_to_array(t.0.rotation))
                .unwrap_or_else(|| vec3_to_array([0.0; 3]))
        })
        .unwrap_or_else(|_| vec3_to_array([0.0; 3]))
    });

    engine.register_fn(
        "set_rotation",
        |_: &mut WorldApi, id: INT, x: Dynamic, y: Dynamic, z: Dynamic| {
            let _ = with_ctx(|ctx| {
                if let Some(e) = id_to_entity(id)
                    && let Some(mut t) = ctx.world.ecs.get_mut::<LocalTransform>(e)
                {
                    t.0.rotation = [dyn_to_f32(x), dyn_to_f32(y), dyn_to_f32(z)];
                }
            });
        },
    );

    engine.register_fn("get_scale", |_: &mut WorldApi, id: INT| -> Array {
        with_ctx(|ctx| {
            id_to_entity(id)
                .and_then(|e| ctx.world.ecs.get::<LocalTransform>(e))
                .map(|t| vec3_to_array(t.0.scale))
                .unwrap_or_else(|| vec3_to_array([1.0; 3]))
        })
        .unwrap_or_else(|_| vec3_to_array([1.0; 3]))
    });

    engine.register_fn(
        "set_scale",
        |_: &mut WorldApi, id: INT, x: Dynamic, y: Dynamic, z: Dynamic| {
            let _ = with_ctx(|ctx| {
                if let Some(e) = id_to_entity(id)
                    && let Some(mut t) = ctx.world.ecs.get_mut::<LocalTransform>(e)
                {
                    t.0.scale = [dyn_to_f32(x), dyn_to_f32(y), dyn_to_f32(z)];
                }
            });
        },
    );

    engine.register_fn("get_visible", |_: &mut WorldApi, id: INT| -> bool {
        with_ctx(|ctx| {
            id_to_entity(id)
                .and_then(|e| ctx.world.ecs.get::<Visibility>(e))
                .is_some_and(|v| v.0)
        })
        .unwrap_or(false)
    });

    engine.register_fn("set_visible", |_: &mut WorldApi, id: INT, visible: bool| {
        let _ = with_ctx(|ctx| {
            if let Some(e) = id_to_entity(id)
                && let Some(mut v) = ctx.world.ecs.get_mut::<Visibility>(e)
            {
                v.0 = visible;
            }
        });
    });

    engine.register_fn("get_camera", |_: &mut WorldApi| -> Map {
        with_ctx(|ctx| {
            let mut m = Map::new();
            if let Some(v) = ctx.world.views.first()
                && let Some(cam) = ctx.world.ecs.get::<Camera>(v.main_camera)
            {
                m.insert("eye".into(), Dynamic::from(vec3_to_array(cam.pose.eye)));
                m.insert(
                    "look_at".into(),
                    Dynamic::from(vec3_to_array(cam.pose.look_at)),
                );
                m.insert("fov_y".into(), Dynamic::from(f64::from(cam.pose.fov_y)));
            }
            m
        })
        .unwrap_or_default()
    });

    engine.register_fn(
        "set_camera",
        |_: &mut WorldApi, eye: Array, look_at: Array, fov_y: Dynamic| {
            if eye.len() != 3 || look_at.len() != 3 {
                return;
            }
            let eye_v = [
                dyn_to_f32(eye[0].clone()),
                dyn_to_f32(eye[1].clone()),
                dyn_to_f32(eye[2].clone()),
            ];
            let look_v = [
                dyn_to_f32(look_at[0].clone()),
                dyn_to_f32(look_at[1].clone()),
                dyn_to_f32(look_at[2].clone()),
            ];
            let fov = dyn_to_f32(fov_y);
            let _ = with_ctx(|ctx| {
                let cam_entities: Vec<Entity> =
                    ctx.world.views.iter().map(|v| v.main_camera).collect();
                for cam_e in cam_entities {
                    if let Some(mut cam) = ctx.world.ecs.get_mut::<Camera>(cam_e) {
                        let candidate = CameraPose {
                            eye: eye_v,
                            look_at: look_v,
                            fov_y: if fov > 0.05 && fov < std::f32::consts::PI {
                                fov
                            } else {
                                cam.pose.fov_y
                            },
                            near: cam.pose.near,
                            far: cam.pose.far,
                        };
                        if candidate.valid() {
                            cam.pose = candidate;
                        }
                    }
                }
            });
        },
    );

    engine.register_fn(
        "set_light_intensity",
        |_: &mut WorldApi, id: INT, intensity: Dynamic| {
            let val = dyn_to_f32(intensity).max(0.0);
            let _ = with_ctx(|ctx| {
                if let Some(e) = id_to_entity(id)
                    && let Some(mut light) = ctx.world.ecs.get_mut::<Light>(e)
                {
                    light.0.intensity = val;
                }
            });
        },
    );

    engine.register_fn(
        "set_animator_playing",
        |_: &mut WorldApi, id: INT, playing: bool| {
            let _ = with_ctx(|ctx| {
                if let Some(e) = id_to_entity(id)
                    && let Some(mut anim) = ctx.world.ecs.get_mut::<TransformAnimator>(e)
                {
                    anim.playing = playing;
                }
            });
        },
    );

    engine.register_fn("add_tag", |_: &mut WorldApi, id: INT, tag: &str| {
        let _ = with_ctx(|ctx| {
            if let Some(e) = id_to_entity(id)
                && ctx.world.ecs.entities().contains(e)
            {
                if let Some(mut tags) = ctx.world.ecs.get_mut::<GameplayTags>(e) {
                    tags.add(tag);
                } else {
                    let mut tags = GameplayTags::default();
                    tags.add(tag);
                    ctx.world.ecs.entity_mut(e).insert(tags);
                }
            }
        });
    });

    engine.register_fn("remove_tag", |_: &mut WorldApi, id: INT, tag: &str| {
        let _ = with_ctx(|ctx| {
            if let Some(e) = id_to_entity(id)
                && let Some(mut tags) = ctx.world.ecs.get_mut::<GameplayTags>(e)
            {
                tags.remove(tag);
            }
        });
    });

    engine.register_fn("has_tag", |_: &mut WorldApi, id: INT, tag: &str| -> bool {
        with_ctx(|ctx| {
            id_to_entity(id)
                .and_then(|e| ctx.world.ecs.get::<GameplayTags>(e))
                .is_some_and(|tags| tags.has(tag))
        })
        .unwrap_or(false)
    });

    engine.register_fn(
        "set_prop",
        |_: &mut WorldApi, id: INT, key: &str, value: Dynamic| {
            let gv = dyn_to_gameplay_value(value);
            let _ = with_ctx(|ctx| {
                if let Some(e) = id_to_entity(id)
                    && ctx.world.ecs.entities().contains(e)
                {
                    if let Some(mut props) = ctx.world.ecs.get_mut::<GameplayProps>(e) {
                        props.set(key, gv);
                    } else {
                        let mut props = GameplayProps::default();
                        props.set(key, gv);
                        ctx.world.ecs.entity_mut(e).insert(props);
                    }
                }
            });
        },
    );

    engine.register_fn(
        "get_prop",
        |_: &mut WorldApi, id: INT, key: &str| -> Dynamic {
            with_ctx(|ctx| {
                id_to_entity(id)
                    .and_then(|e| ctx.world.ecs.get::<GameplayProps>(e))
                    .and_then(|props| props.get(key))
                    .map(gameplay_value_to_dyn)
                    .unwrap_or(Dynamic::UNIT)
            })
            .unwrap_or(Dynamic::UNIT)
        },
    );
}

fn find_ui_entity(ctx: &GameplayContext<'_>, id: &str) -> Option<Entity> {
    ctx.world
        .ecs
        .get_resource::<UiIdIndex>()
        .and_then(|idx| idx.get(id))
}

fn register_ui_api(engine: &mut Engine) {
    engine.register_fn("get_rect", |_: &mut UiApi, id: &str| -> Array {
        with_ctx(|ctx| {
            find_ui_entity(ctx, id)
                .and_then(|e| ctx.world.ecs.get::<UiComputedNode>(e))
                .filter(|node| node.visible)
                .map(|node| node.rect().map(|v| Dynamic::from(f64::from(v))).to_vec())
                .unwrap_or_default()
        })
        .unwrap_or_default()
    });

    engine.register_fn(
        "set_offset",
        |_: &mut UiApi, id: &str, x: Dynamic, y: Dynamic| {
            let (x, y) = (dyn_to_f32(x), dyn_to_f32(y));
            if !x.is_finite() || !y.is_finite() {
                return;
            }
            let _ = with_ctx(|ctx| {
                if let Some(e) = find_ui_entity(ctx, id)
                    && let Some(mut node) = ctx.world.ecs.get_mut::<UiNode>(e)
                {
                    node.left = UiVal::Px(x);
                    node.top = UiVal::Px(y);
                }
            });
        },
    );

    engine.register_fn("mount", |_: &mut UiApi, target: &str| {
        let _ = with_ctx(|ctx| {
            ctx.deferred
                .push(DeferredGameplayCmd::MountUi(target.to_owned()));
        });
    });

    engine.register_fn("unmount", |_: &mut UiApi, target: &str| {
        let _ = with_ctx(|ctx| {
            ctx.deferred
                .push(DeferredGameplayCmd::UnmountUi(target.to_owned()));
        });
    });

    engine.register_fn("set_visible", |_: &mut UiApi, id: &str, visible: bool| {
        let _ = with_ctx(|ctx| {
            if let Some(e) = find_ui_entity(ctx, id)
                && let Some(mut v) = ctx.world.ecs.get_mut::<UiVisible>(e)
            {
                v.0 = visible;
            }
        });
    });

    engine.register_fn("get_text", |_: &mut UiApi, id: &str| -> String {
        with_ctx(|ctx| {
            find_ui_entity(ctx, id)
                .and_then(|e| ctx.world.ecs.get::<UiText>(e))
                .map(|t| t.content.clone())
                .unwrap_or_default()
        })
        .unwrap_or_default()
    });

    engine.register_fn("set_text", |_: &mut UiApi, id: &str, text: &str| {
        let _ = with_ctx(|ctx| {
            if let Some(e) = find_ui_entity(ctx, id)
                && let Some(mut t) = ctx.world.ecs.get_mut::<UiText>(e)
            {
                t.content = text.to_owned();
            }
        });
    });

    engine.register_fn(
        "set_color",
        |_: &mut UiApi, id: &str, r: Dynamic, g: Dynamic, b: Dynamic, a: Dynamic| {
            let color = [dyn_to_f32(r), dyn_to_f32(g), dyn_to_f32(b), dyn_to_f32(a)];
            let _ = with_ctx(|ctx| {
                if let Some(e) = find_ui_entity(ctx, id) {
                    if let Some(mut bg) = ctx.world.ecs.get_mut::<UiBackgroundColor>(e) {
                        bg.0 = color;
                    } else if let Some(mut txt) = ctx.world.ecs.get_mut::<UiText>(e) {
                        txt.color = color;
                    } else {
                        ctx.world.ecs.entity_mut(e).insert(UiBackgroundColor(color));
                    }
                }
            });
        },
    );

    engine.register_fn("set_image", |_: &mut UiApi, id: &str, tex_uid: &str| {
        let Ok(uid) = AssetUid::parse(tex_uid) else {
            return;
        };
        let _ = with_ctx(|ctx| {
            if let Some(e) = find_ui_entity(ctx, id)
                && let Some(mut img) = ctx.world.ecs.get_mut::<UiImage>(e)
            {
                img.texture = uid;
            }
        });
    });

    engine.register_fn("get_progress", |_: &mut UiApi, id: &str| -> f64 {
        with_ctx(|ctx| {
            find_ui_entity(ctx, id)
                .and_then(|e| ctx.world.ecs.get::<UiProgressBar>(e))
                .map_or(0.0, |b| f64::from(b.value))
        })
        .unwrap_or(0.0)
    });

    engine.register_fn("set_progress", |_: &mut UiApi, id: &str, val: Dynamic| {
        let v = dyn_to_f32(val).clamp(0.0, 1.0);
        let _ = with_ctx(|ctx| {
            if let Some(e) = find_ui_entity(ctx, id)
                && let Some(mut bar) = ctx.world.ecs.get_mut::<UiProgressBar>(e)
            {
                bar.value = v;
            }
        });
    });

    engine.register_fn("get_slider", |_: &mut UiApi, id: &str| -> f64 {
        with_ctx(|ctx| {
            find_ui_entity(ctx, id)
                .and_then(|e| ctx.world.ecs.get::<UiSlider>(e))
                .map_or(0.0, |s| f64::from(s.value))
        })
        .unwrap_or(0.0)
    });

    engine.register_fn("set_slider", |_: &mut UiApi, id: &str, val: Dynamic| {
        let raw = dyn_to_f32(val);
        let _ = with_ctx(|ctx| {
            if let Some(e) = find_ui_entity(ctx, id)
                && let Some(mut slider) = ctx.world.ecs.get_mut::<UiSlider>(e)
            {
                slider.value = slider.clamp_and_snap(raw);
            }
        });
    });

    engine.register_fn("get_checked", |_: &mut UiApi, id: &str| -> bool {
        with_ctx(|ctx| {
            let Some(e) = find_ui_entity(ctx, id) else {
                return false;
            };
            if let Some(cb) = ctx.world.ecs.get::<UiCheckbox>(e) {
                cb.checked
            } else if let Some(tg) = ctx.world.ecs.get::<UiToggle>(e) {
                tg.checked
            } else {
                false
            }
        })
        .unwrap_or(false)
    });

    engine.register_fn("set_checked", |_: &mut UiApi, id: &str, checked: bool| {
        let _ = with_ctx(|ctx| {
            if let Some(e) = find_ui_entity(ctx, id) {
                if let Some(mut cb) = ctx.world.ecs.get_mut::<UiCheckbox>(e) {
                    cb.checked = checked;
                } else if let Some(mut tg) = ctx.world.ecs.get_mut::<UiToggle>(e) {
                    tg.checked = checked;
                }
            }
        });
    });

    engine.register_fn("get_radio", |_: &mut UiApi, group_id: &str| -> String {
        with_ctx(|ctx| {
            find_ui_entity(ctx, group_id)
                .and_then(|e| ctx.world.ecs.get::<UiRadioGroup>(e))
                .map(|g| g.selected.clone())
                .unwrap_or_default()
        })
        .unwrap_or_default()
    });

    engine.register_fn(
        "set_radio",
        |_: &mut UiApi, group_id: &str, value: &str| {
            let _ = with_ctx(|ctx| {
                if let Some(e) = find_ui_entity(ctx, group_id)
                    && let Some(mut g) = ctx.world.ecs.get_mut::<UiRadioGroup>(e)
                {
                    g.selected = value.to_owned();
                }
            });
        },
    );

    engine.register_fn("get_scroll", |_: &mut UiApi, id: &str| -> Array {
        with_ctx(|ctx| {
            find_ui_entity(ctx, id)
                .and_then(|e| ctx.world.ecs.get::<UiScrollPosition>(e))
                .map(|sp| vec2_to_array([sp.x, sp.y]))
                .unwrap_or_else(|| vec2_to_array([0.0, 0.0]))
        })
        .unwrap_or_else(|_| vec2_to_array([0.0, 0.0]))
    });

    engine.register_fn(
        "set_scroll",
        |_: &mut UiApi, id: &str, x: Dynamic, y: Dynamic| {
            let sx = dyn_to_f32(x).max(0.0);
            let sy = dyn_to_f32(y).max(0.0);
            let _ = with_ctx(|ctx| {
                if let Some(e) = find_ui_entity(ctx, id)
                    && let Some(mut sp) = ctx.world.ecs.get_mut::<UiScrollPosition>(e)
                {
                    sp.x = if sp.max_x > 0.0 {
                        sx.clamp(0.0, sp.max_x)
                    } else {
                        sx
                    };
                    sp.y = if sp.max_y > 0.0 {
                        sy.clamp(0.0, sp.max_y)
                    } else {
                        sy
                    };
                }
            });
        },
    );

    engine.register_fn("get_input_text", |_: &mut UiApi, id: &str| -> String {
        with_ctx(|ctx| {
            find_ui_entity(ctx, id)
                .and_then(|e| ctx.world.ecs.get::<UiTextInput>(e))
                .map(|ti| ti.value.clone())
                .unwrap_or_default()
        })
        .unwrap_or_default()
    });

    engine.register_fn("set_input_text", |_: &mut UiApi, id: &str, text: &str| {
        let _ = with_ctx(|ctx| {
            if let Some(e) = find_ui_entity(ctx, id)
                && let Some(mut ti) = ctx.world.ecs.get_mut::<UiTextInput>(e)
            {
                ti.value = text.to_owned();
                ti.caret = ti.char_len();
                ti.selection_anchor = None;
            }
        });
    });

    engine.register_fn("get_dropdown_index", |_: &mut UiApi, id: &str| -> INT {
        with_ctx(|ctx| {
            find_ui_entity(ctx, id)
                .and_then(|e| ctx.world.ecs.get::<UiDropdown>(e))
                .map_or(0, |dd| dd.selected as INT)
        })
        .unwrap_or(0)
    });

    engine.register_fn(
        "set_dropdown_index",
        |_: &mut UiApi, id: &str, index: INT| {
            let _ = with_ctx(|ctx| {
                if let Some(e) = find_ui_entity(ctx, id)
                    && let Some(mut dd) = ctx.world.ecs.get_mut::<UiDropdown>(e)
                    && !dd.options.is_empty()
                {
                    dd.selected = (index.max(0) as usize).min(dd.options.len() - 1);
                }
            });
        },
    );

    engine.register_fn(
        "set_dropdown_options",
        |_: &mut UiApi, id: &str, options: Array| {
            let list: Vec<String> = options.into_iter().map(|v| v.to_string()).collect();
            let _ = with_ctx(|ctx| {
                if let Some(e) = find_ui_entity(ctx, id)
                    && let Some(mut dd) = ctx.world.ecs.get_mut::<UiDropdown>(e)
                {
                    dd.options = list;
                    dd.selected = if dd.options.is_empty() {
                        0
                    } else {
                        dd.selected.min(dd.options.len() - 1)
                    };
                }
            });
        },
    );

    engine.register_fn("set_modal_open", |_: &mut UiApi, id: &str, open: bool| {
        let _ = with_ctx(|ctx| {
            if let Some(e) = find_ui_entity(ctx, id)
                && let Some(mut modal) = ctx.world.ecs.get_mut::<UiModal>(e)
            {
                modal.open = open;
            }
        });
    });
}

fn register_input_api(engine: &mut Engine) {
    engine.register_fn("touch_enabled", |_: &mut InputApi| -> bool {
        with_ctx(|ctx| {
            ctx.world
                .ecs
                .get_resource::<InputState>()
                .is_some_and(|i| i.touch_enabled)
        })
        .unwrap_or(false)
    });
    engine.register_fn("touches", |_: &mut InputApi| -> Array {
        with_ctx(|ctx| {
            let Some(input) = ctx.world.ecs.get_resource::<InputState>() else {
                return Array::new();
            };
            input
                .touches
                .iter()
                .map(|touch| {
                    let mut point = Map::new();
                    point.insert("id".into(), Dynamic::from(touch.id as INT));
                    point.insert("start".into(), Dynamic::from(vec2_to_array(touch.start)));
                    point.insert("pos".into(), Dynamic::from(vec2_to_array(touch.pos)));
                    Dynamic::from(point)
                })
                .collect()
        })
        .unwrap_or_default()
    });

    engine.register_fn("key_down", |_: &mut InputApi, key: &str| -> bool {
        let Some(code) = KeyCode::parse(key) else {
            return false;
        };
        with_ctx(|ctx| {
            ctx.world
                .ecs
                .get_resource::<InputState>()
                .is_some_and(|i| i.is_key_down(code))
        })
        .unwrap_or(false)
    });

    engine.register_fn("key_pressed", |_: &mut InputApi, key: &str| -> bool {
        let Some(code) = KeyCode::parse(key) else {
            return false;
        };
        with_ctx(|ctx| {
            ctx.world
                .ecs
                .get_resource::<InputState>()
                .is_some_and(|i| i.is_key_just_pressed(code))
        })
        .unwrap_or(false)
    });

    engine.register_fn("key_released", |_: &mut InputApi, key: &str| -> bool {
        let Some(code) = KeyCode::parse(key) else {
            return false;
        };
        with_ctx(|ctx| {
            ctx.world
                .ecs
                .get_resource::<InputState>()
                .is_some_and(|i| i.is_key_just_released(code))
        })
        .unwrap_or(false)
    });

    engine.register_fn("mouse_pos", |_: &mut InputApi| -> Array {
        with_ctx(|ctx| {
            let pos = ctx
                .world
                .ecs
                .get_resource::<InputState>()
                .map_or([0.0, 0.0], |i| i.pointer_pos);
            vec2_to_array(pos)
        })
        .unwrap_or_else(|_| vec2_to_array([0.0, 0.0]))
    });

    engine.register_fn("mouse_delta", |_: &mut InputApi| -> Array {
        with_ctx(|ctx| {
            let delta = ctx
                .world
                .ecs
                .get_resource::<InputState>()
                .map_or([0.0, 0.0], |i| i.pointer_delta);
            vec2_to_array(delta)
        })
        .unwrap_or_else(|_| vec2_to_array([0.0, 0.0]))
    });

    engine.register_fn("mouse_down", |_: &mut InputApi, btn: &str| -> bool {
        let Some(b) = MouseButton::parse(btn) else {
            return false;
        };
        with_ctx(|ctx| {
            ctx.world
                .ecs
                .get_resource::<InputState>()
                .is_some_and(|i| i.is_mouse_down(b))
        })
        .unwrap_or(false)
    });

    engine.register_fn("mouse_pressed", |_: &mut InputApi, btn: &str| -> bool {
        let Some(b) = MouseButton::parse(btn) else {
            return false;
        };
        with_ctx(|ctx| {
            ctx.world
                .ecs
                .get_resource::<InputState>()
                .is_some_and(|i| i.is_mouse_just_pressed(b))
        })
        .unwrap_or(false)
    });

    engine.register_fn("wheel_delta", |_: &mut InputApi| -> Array {
        with_ctx(|ctx| {
            let d = ctx
                .world
                .ecs
                .get_resource::<InputState>()
                .map_or([0.0, 0.0], |i| i.wheel_delta);
            vec2_to_array(d)
        })
        .unwrap_or_else(|_| vec2_to_array([0.0, 0.0]))
    });

    engine.register_fn("ui_captured_pointer", |_: &mut InputApi| -> bool {
        with_ctx(|ctx| {
            ctx.world
                .ecs
                .get_resource::<InputState>()
                .is_some_and(|i| i.pointer_captured_by_ui)
        })
        .unwrap_or(false)
    });

    engine.register_fn("ui_captured_keyboard", |_: &mut InputApi| -> bool {
        with_ctx(|ctx| {
            ctx.world
                .ecs
                .get_resource::<InputState>()
                .is_some_and(|i| i.keyboard_captured_by_ui)
        })
        .unwrap_or(false)
    });
}

fn register_game_api(engine: &mut Engine) {
    engine.register_fn("get_state", |_: &mut GameApi, key: &str| -> Dynamic {
        with_ctx(|ctx| {
            ctx.instance
                .get(key)
                .map(gameplay_value_to_dyn)
                .unwrap_or(Dynamic::UNIT)
        })
        .unwrap_or(Dynamic::UNIT)
    });

    engine.register_fn(
        "set_state",
        |_: &mut GameApi, key: &str, value: Dynamic| {
            let gv = dyn_to_gameplay_value(value);
            let _ = with_ctx(|ctx| ctx.instance.set(key, gv));
        },
    );

    engine.register_fn("load_scene", |_: &mut GameApi, target: &str| {
        let _ = with_ctx(|ctx| {
            ctx.deferred
                .push(DeferredGameplayCmd::LoadScene(target.to_owned()));
        });
    });

    engine.register_fn("log", |_: &mut GameApi, msg: &str| {
        let _ = with_ctx(|ctx| ctx.log(msg));
    });

    engine.register_fn("stop_play", |_: &mut GameApi| {
        let _ = with_ctx(|ctx| {
            ctx.deferred.push(DeferredGameplayCmd::StopPlay);
        });
    });
}
