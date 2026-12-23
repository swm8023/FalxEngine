use crate::ecs::{Entity, Resource, bevy_ecs::entity::EntityIndex};
use crate::fileloader::cooked::UiVal;
use crate::fileloader::uid::AssetUid;
use crate::foundation::{CameraPose, Transform};
use crate::gameplay::components::{GameplayProps, GameplayTags, GameplayValue};
use crate::gameplay::session::{DeferredGameplayCmd, GameplayContext};
use crate::input::{InputState, KeyCode, MouseButton};
use crate::scene::{
    Camera, EntityHandle, Light, LocalTransform, Name, TransformAnimator, Visibility, World,
};
use crate::ui::{
    UiBackgroundColor, UiCheckbox, UiComputedNode, UiDropdown, UiEvent, UiIdIndex, UiImage,
    UiModal, UiNode, UiProgressBar, UiRadioGroup, UiScrollPosition, UiSlider, UiText, UiTextInput,
    UiToggle, UiVisible,
};
use serde_json::Value as Dynamic;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
type Array = Vec<Dynamic>;
type Map = serde_json::Map<String, Dynamic>;
type INT = i64;

pub(super) fn event(ev: &UiEvent) -> Map {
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

// Rhai's integer ABI can outlive a scene via GameInstance. Only the owning
// world can resolve a token. Reuse a slot's entry until its generation changes.
#[derive(Resource, Default)]
struct ScriptEntities {
    by_slot: HashMap<EntityIndex, INT>,
    handles: HashMap<INT, EntityHandle>,
}

fn entity_to_id(world: &mut World, e: Entity) -> INT {
    let Some(handle) = world.entity_handle(e) else {
        return 0;
    };
    let mut ids = world.ecs.get_resource_or_init::<ScriptEntities>();
    if let Some(&id) = ids.by_slot.get(&e.index()) {
        if ids.handles.get(&id) == Some(&handle) {
            return id;
        }
        ids.handles.remove(&id);
    }
    // Never recycle a script token across worlds, even on a same-slot reload.
    static NEXT: AtomicI64 = AtomicI64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    assert!(id > 0, "script entity IDs exhausted");
    ids.by_slot.insert(e.index(), id);
    ids.handles.insert(id, handle);
    id
}

fn id_to_entity(world: &World, id: INT) -> Option<Entity> {
    let ids = world.ecs.get_resource::<ScriptEntities>()?;
    world.resolve_entity(*ids.handles.get(&id)?)
}

fn dyn_to_f32(v: Dynamic) -> f32 {
    v.as_f64().unwrap_or_default() as f32
}
fn dyn_to_gameplay_value(v: Dynamic) -> GameplayValue {
    match v {
        Dynamic::Bool(b) => GameplayValue::Bool(b),
        Dynamic::Number(n) => n
            .as_i64()
            .map(GameplayValue::Int)
            .unwrap_or_else(|| GameplayValue::Float(n.as_f64().unwrap_or_default())),
        Dynamic::String(s) => GameplayValue::String(s),
        Dynamic::Array(a) if a.len() == 3 => {
            GameplayValue::Vec3(std::array::from_fn(|i| dyn_to_f32(a[i].clone())))
        }
        v => GameplayValue::String(v.to_string()),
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
    vec![
        Dynamic::from(f64::from(v[0])),
        Dynamic::from(f64::from(v[1])),
    ]
}

fn find_ui_entity(ctx: &GameplayContext<'_>, id: &str) -> Option<Entity> {
    ctx.world
        .ecs
        .get_resource::<UiIdIndex>()
        .and_then(|idx| idx.lookup(ctx.page, id))
}

// Host functions borrow the active world only for the duration of a single call.
macro_rules! arg {
    ($v:expr,Text) => {
        $v.as_str()?
    };
    ($v:expr,INT) => {
        $v.as_i64()?
    };
    ($v:expr,bool) => {
        $v.as_bool()?
    };
    ($v:expr,Array) => {
        $v.as_array()?.clone()
    };
    ($v:expr,Dynamic) => {
        $v.clone()
    };
}
macro_rules! dispatch {
    ($($api:ident $name:ident $call:ident($($param:ident: $ty:ident),*);)*)=>{
        pub(super) fn request(ctx:&mut GameplayContext<'_>,bytes:&[u8])->Option<Vec<u8>>{
            let (method,values):(&str,Array)=serde_json::from_slice(bytes).ok()?;
            let mut args=values.iter();
            match method {
                $(stringify!($call)=>serde_json::to_vec(&$call(ctx,$(arg!(args.next()?,$ty)),*)).ok(),)*
                _=>None,
            }
        }
    }
}
gameplay_api!(dispatch);
fn world_find_entity(ctx: &mut GameplayContext<'_>, name: &str) -> INT {
    let mut q = ctx.world.ecs.query::<(Entity, &Name)>();
    let found = q
        .iter(&ctx.world.ecs)
        .find(|(_, n)| n.0 == name)
        .map(|(e, _)| e);
    found.map_or(0, |e| entity_to_id(ctx.world, e))
}

fn world_find_by_tag(ctx: &mut GameplayContext<'_>, tag: &str) -> Array {
    let mut q = ctx.world.ecs.query::<(Entity, &GameplayTags)>();
    let found: Vec<_> = q
        .iter(&ctx.world.ecs)
        .filter(|(_, tags)| tags.has(tag))
        .map(|(e, _)| e)
        .collect();
    found
        .into_iter()
        .map(|e| Dynamic::from(entity_to_id(ctx.world, e)))
        .collect()
}

fn world_spawn_empty(ctx: &mut GameplayContext<'_>, name: &str) -> INT {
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
    entity_to_id(ctx.world, e)
}

fn world_despawn(ctx: &mut GameplayContext<'_>, id: INT) -> bool {
    let Some(e) = id_to_entity(ctx.world, id) else {
        return false;
    };
    ctx.world.ecs.despawn(e)
}

fn world_get_position(ctx: &mut GameplayContext<'_>, id: INT) -> Array {
    id_to_entity(ctx.world, id)
        .and_then(|e| ctx.world.ecs.get::<LocalTransform>(e))
        .map(|t| vec3_to_array(t.0.translation))
        .unwrap_or_else(|| vec3_to_array([0.0; 3]))
}

fn world_set_position(ctx: &mut GameplayContext<'_>, id: INT, x: Dynamic, y: Dynamic, z: Dynamic) {
    if let Some(e) = id_to_entity(ctx.world, id)
        && let Some(mut t) = ctx.world.ecs.get_mut::<LocalTransform>(e)
    {
        t.0.translation = [dyn_to_f32(x), dyn_to_f32(y), dyn_to_f32(z)];
    }
}

fn world_get_rotation(ctx: &mut GameplayContext<'_>, id: INT) -> Array {
    id_to_entity(ctx.world, id)
        .and_then(|e| ctx.world.ecs.get::<LocalTransform>(e))
        .map(|t| vec3_to_array(t.0.rotation))
        .unwrap_or_else(|| vec3_to_array([0.0; 3]))
}

fn world_set_rotation(ctx: &mut GameplayContext<'_>, id: INT, x: Dynamic, y: Dynamic, z: Dynamic) {
    if let Some(e) = id_to_entity(ctx.world, id)
        && let Some(mut t) = ctx.world.ecs.get_mut::<LocalTransform>(e)
    {
        t.0.rotation = [dyn_to_f32(x), dyn_to_f32(y), dyn_to_f32(z)];
    }
}

fn world_get_scale(ctx: &mut GameplayContext<'_>, id: INT) -> Array {
    id_to_entity(ctx.world, id)
        .and_then(|e| ctx.world.ecs.get::<LocalTransform>(e))
        .map(|t| vec3_to_array(t.0.scale))
        .unwrap_or_else(|| vec3_to_array([1.0; 3]))
}

fn world_set_scale(ctx: &mut GameplayContext<'_>, id: INT, x: Dynamic, y: Dynamic, z: Dynamic) {
    if let Some(e) = id_to_entity(ctx.world, id)
        && let Some(mut t) = ctx.world.ecs.get_mut::<LocalTransform>(e)
    {
        t.0.scale = [dyn_to_f32(x), dyn_to_f32(y), dyn_to_f32(z)];
    }
}

fn world_get_visible(ctx: &mut GameplayContext<'_>, id: INT) -> bool {
    id_to_entity(ctx.world, id)
        .and_then(|e| ctx.world.ecs.get::<Visibility>(e))
        .is_some_and(|v| v.0)
}

fn world_set_visible(ctx: &mut GameplayContext<'_>, id: INT, visible: bool) {
    if let Some(e) = id_to_entity(ctx.world, id)
        && let Some(mut v) = ctx.world.ecs.get_mut::<Visibility>(e)
    {
        v.0 = visible;
    }
}

// Convert stable document IDs to handles only inside the active host world.
fn context_entity(ctx: &mut GameplayContext<'_>) -> INT {
    ctx.owner.map_or(0, |e| entity_to_id(ctx.world, e))
}

fn context_properties(ctx: &mut GameplayContext<'_>) -> Map {
    ctx.properties
        .iter()
        .map(|(name, value)| {
            let v = if let Some(id) = value["entity"].as_u64() {
                crate::gameplay::session::local_entity(ctx.world, ctx.owner, id as u32)
                    .map_or(Dynamic::Null, |e| entity_to_id(ctx.world, e).into())
            } else if let Some(uid) = value["asset"].as_str() {
                Dynamic::from(uid)
            } else {
                value.clone()
            };
            (name.clone(), v)
        })
        .collect()
}

fn bound_camera(ctx: &GameplayContext<'_>) -> Option<Entity> {
    if let Some(v) = ctx
        .properties
        .values()
        .find(|v| v["component"] == "falx.camera")
    {
        return crate::gameplay::session::local_entity(
            ctx.world,
            ctx.owner,
            v["entity"].as_u64()? as u32,
        );
    }
    ctx.world.views.first().map(|v| v.main_camera)
}

fn world_get_camera(ctx: &mut GameplayContext<'_>) -> Map {
    let mut m = Map::new();
    if let Some(target) = bound_camera(ctx)
        && let Some(cam) = ctx.world.ecs.get::<Camera>(target)
    {
        m.insert("eye".into(), Dynamic::from(vec3_to_array(cam.pose.eye)));
        m.insert(
            "look_at".into(),
            Dynamic::from(vec3_to_array(cam.pose.look_at)),
        );
        m.insert("fov_y".into(), Dynamic::from(f64::from(cam.pose.fov_y)));
    }
    m
}

fn world_set_camera(ctx: &mut GameplayContext<'_>, eye: Array, look_at: Array, fov_y: Dynamic) {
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

    if let Some(cam_e) = bound_camera(ctx) {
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
}

fn world_set_light_intensity(ctx: &mut GameplayContext<'_>, id: INT, intensity: Dynamic) {
    let val = dyn_to_f32(intensity).max(0.0);

    if let Some(e) = id_to_entity(ctx.world, id)
        && let Some(mut light) = ctx.world.ecs.get_mut::<Light>(e)
    {
        light.0.intensity = val;
    }
}

fn world_set_animator_playing(ctx: &mut GameplayContext<'_>, id: INT, playing: bool) {
    if let Some(e) = id_to_entity(ctx.world, id)
        && let Some(mut anim) = ctx.world.ecs.get_mut::<TransformAnimator>(e)
    {
        anim.playing = playing;
    }
}

fn world_add_tag(ctx: &mut GameplayContext<'_>, id: INT, tag: &str) {
    if let Some(e) = id_to_entity(ctx.world, id) {
        if let Some(mut tags) = ctx.world.ecs.get_mut::<GameplayTags>(e) {
            tags.add(tag);
        } else {
            let mut tags = GameplayTags::default();
            tags.add(tag);
            ctx.world.ecs.entity_mut(e).insert(tags);
        }
    }
}

fn world_remove_tag(ctx: &mut GameplayContext<'_>, id: INT, tag: &str) {
    if let Some(e) = id_to_entity(ctx.world, id)
        && let Some(mut tags) = ctx.world.ecs.get_mut::<GameplayTags>(e)
    {
        tags.remove(tag);
    }
}

fn world_has_tag(ctx: &mut GameplayContext<'_>, id: INT, tag: &str) -> bool {
    id_to_entity(ctx.world, id)
        .and_then(|e| ctx.world.ecs.get::<GameplayTags>(e))
        .is_some_and(|tags| tags.has(tag))
}

fn world_set_prop(ctx: &mut GameplayContext<'_>, id: INT, key: &str, value: Dynamic) {
    let gv = dyn_to_gameplay_value(value);

    if let Some(e) = id_to_entity(ctx.world, id) {
        if let Some(mut props) = ctx.world.ecs.get_mut::<GameplayProps>(e) {
            props.set(key, gv);
        } else {
            let mut props = GameplayProps::default();
            props.set(key, gv);
            ctx.world.ecs.entity_mut(e).insert(props);
        }
    }
}

fn world_get_prop(ctx: &mut GameplayContext<'_>, id: INT, key: &str) -> Dynamic {
    id_to_entity(ctx.world, id)
        .and_then(|e| ctx.world.ecs.get::<GameplayProps>(e))
        .and_then(|props| props.get(key))
        .map(gameplay_value_to_dyn)
        .unwrap_or(Dynamic::Null)
}

fn ui_get_rect(ctx: &mut GameplayContext<'_>, id: &str) -> Array {
    find_ui_entity(ctx, id)
        .and_then(|e| ctx.world.ecs.get::<UiComputedNode>(e))
        .filter(|node| node.visible)
        .map(|node| node.rect().map(|v| Dynamic::from(f64::from(v))).to_vec())
        .unwrap_or_default()
}

fn ui_set_offset(ctx: &mut GameplayContext<'_>, id: &str, x: Dynamic, y: Dynamic) {
    let (x, y) = (dyn_to_f32(x), dyn_to_f32(y));
    if !x.is_finite() || !y.is_finite() {
        return;
    }

    if let Some(e) = find_ui_entity(ctx, id)
        && let Some(mut node) = ctx.world.ecs.get_mut::<UiNode>(e)
    {
        node.left = UiVal::Px(x);
        node.top = UiVal::Px(y);
    }
}

fn ui_mount(ctx: &mut GameplayContext<'_>, target: &str) {
    ctx.deferred
        .push(DeferredGameplayCmd::MountUi(target.to_owned()));
}

fn ui_unmount(ctx: &mut GameplayContext<'_>, target: &str) {
    ctx.deferred
        .push(DeferredGameplayCmd::UnmountUi(target.to_owned()));
}

fn ui_set_visible(ctx: &mut GameplayContext<'_>, id: &str, visible: bool) {
    if let Some(e) = find_ui_entity(ctx, id)
        && let Some(mut v) = ctx.world.ecs.get_mut::<UiVisible>(e)
    {
        v.0 = visible;
    }
}

fn ui_get_text(ctx: &mut GameplayContext<'_>, id: &str) -> String {
    find_ui_entity(ctx, id)
        .and_then(|e| ctx.world.ecs.get::<UiText>(e))
        .map(|t| t.content.clone())
        .unwrap_or_default()
}

fn ui_set_text(ctx: &mut GameplayContext<'_>, id: &str, text: &str) {
    if let Some(e) = find_ui_entity(ctx, id)
        && let Some(mut t) = ctx.world.ecs.get_mut::<UiText>(e)
    {
        t.content = text.to_owned();
    }
}

fn ui_set_color(
    ctx: &mut GameplayContext<'_>,
    id: &str,
    r: Dynamic,
    g: Dynamic,
    b: Dynamic,
    a: Dynamic,
) {
    let color = [dyn_to_f32(r), dyn_to_f32(g), dyn_to_f32(b), dyn_to_f32(a)];

    if let Some(e) = find_ui_entity(ctx, id) {
        if let Some(mut bg) = ctx.world.ecs.get_mut::<UiBackgroundColor>(e) {
            bg.0 = color;
        } else if let Some(mut txt) = ctx.world.ecs.get_mut::<UiText>(e) {
            txt.color = color;
        } else {
            ctx.world.ecs.entity_mut(e).insert(UiBackgroundColor(color));
        }
    }
}

fn ui_set_image(ctx: &mut GameplayContext<'_>, id: &str, tex_uid: &str) {
    let Ok(uid) = AssetUid::parse(tex_uid) else {
        return;
    };

    if let Some(e) = find_ui_entity(ctx, id)
        && let Some(mut img) = ctx.world.ecs.get_mut::<UiImage>(e)
    {
        img.texture = uid;
    }
}

fn ui_get_progress(ctx: &mut GameplayContext<'_>, id: &str) -> f64 {
    find_ui_entity(ctx, id)
        .and_then(|e| ctx.world.ecs.get::<UiProgressBar>(e))
        .map_or(0.0, |b| f64::from(b.value))
}

fn ui_set_progress(ctx: &mut GameplayContext<'_>, id: &str, val: Dynamic) {
    let v = dyn_to_f32(val).clamp(0.0, 1.0);

    if let Some(e) = find_ui_entity(ctx, id)
        && let Some(mut bar) = ctx.world.ecs.get_mut::<UiProgressBar>(e)
    {
        bar.value = v;
    }
}

fn ui_get_slider(ctx: &mut GameplayContext<'_>, id: &str) -> f64 {
    find_ui_entity(ctx, id)
        .and_then(|e| ctx.world.ecs.get::<UiSlider>(e))
        .map_or(0.0, |s| f64::from(s.value))
}

fn ui_set_slider(ctx: &mut GameplayContext<'_>, id: &str, val: Dynamic) {
    let raw = dyn_to_f32(val);

    if let Some(e) = find_ui_entity(ctx, id)
        && let Some(mut slider) = ctx.world.ecs.get_mut::<UiSlider>(e)
    {
        slider.value = slider.clamp_and_snap(raw);
    }
}

fn ui_get_checked(ctx: &mut GameplayContext<'_>, id: &str) -> bool {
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
}

fn ui_set_checked(ctx: &mut GameplayContext<'_>, id: &str, checked: bool) {
    if let Some(e) = find_ui_entity(ctx, id) {
        if let Some(mut cb) = ctx.world.ecs.get_mut::<UiCheckbox>(e) {
            cb.checked = checked;
        } else if let Some(mut tg) = ctx.world.ecs.get_mut::<UiToggle>(e) {
            tg.checked = checked;
        }
    }
}

fn ui_get_radio(ctx: &mut GameplayContext<'_>, group_id: &str) -> String {
    find_ui_entity(ctx, group_id)
        .and_then(|e| ctx.world.ecs.get::<UiRadioGroup>(e))
        .map(|g| g.selected.clone())
        .unwrap_or_default()
}

fn ui_set_radio(ctx: &mut GameplayContext<'_>, group_id: &str, value: &str) {
    if let Some(e) = find_ui_entity(ctx, group_id)
        && let Some(mut g) = ctx.world.ecs.get_mut::<UiRadioGroup>(e)
    {
        g.selected = value.to_owned();
    }
}

fn ui_get_scroll(ctx: &mut GameplayContext<'_>, id: &str) -> Array {
    find_ui_entity(ctx, id)
        .and_then(|e| ctx.world.ecs.get::<UiScrollPosition>(e))
        .map(|sp| vec2_to_array([sp.x, sp.y]))
        .unwrap_or_else(|| vec2_to_array([0.0, 0.0]))
}

fn ui_set_scroll(ctx: &mut GameplayContext<'_>, id: &str, x: Dynamic, y: Dynamic) {
    let sx = dyn_to_f32(x).max(0.0);
    let sy = dyn_to_f32(y).max(0.0);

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
}

fn ui_get_input_text(ctx: &mut GameplayContext<'_>, id: &str) -> String {
    find_ui_entity(ctx, id)
        .and_then(|e| ctx.world.ecs.get::<UiTextInput>(e))
        .map(|ti| ti.value.clone())
        .unwrap_or_default()
}

fn ui_set_input_text(ctx: &mut GameplayContext<'_>, id: &str, text: &str) {
    if let Some(e) = find_ui_entity(ctx, id)
        && let Some(mut ti) = ctx.world.ecs.get_mut::<UiTextInput>(e)
    {
        ti.value = text.to_owned();
        ti.caret = ti.char_len();
        ti.selection_anchor = None;
    }
}

fn ui_get_dropdown_index(ctx: &mut GameplayContext<'_>, id: &str) -> INT {
    find_ui_entity(ctx, id)
        .and_then(|e| ctx.world.ecs.get::<UiDropdown>(e))
        .map_or(0, |dd| dd.selected as INT)
}

fn ui_set_dropdown_index(ctx: &mut GameplayContext<'_>, id: &str, index: INT) {
    if let Some(e) = find_ui_entity(ctx, id)
        && let Some(mut dd) = ctx.world.ecs.get_mut::<UiDropdown>(e)
        && !dd.options.is_empty()
    {
        dd.selected = (index.max(0) as usize).min(dd.options.len() - 1);
    }
}

fn ui_set_dropdown_options(ctx: &mut GameplayContext<'_>, id: &str, options: Array) {
    let list: Vec<String> = options
        .into_iter()
        .map(|v| match v {
            Dynamic::String(s) => s,
            v => v.to_string(),
        })
        .collect();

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
}

fn ui_set_modal_open(ctx: &mut GameplayContext<'_>, id: &str, open: bool) {
    if let Some(e) = find_ui_entity(ctx, id)
        && let Some(mut modal) = ctx.world.ecs.get_mut::<UiModal>(e)
    {
        modal.open = open;
    }
}

fn input_touch_enabled(ctx: &mut GameplayContext<'_>) -> bool {
    ctx.world
        .ecs
        .get_resource::<InputState>()
        .is_some_and(|i| i.touch_enabled)
}

fn input_touches(ctx: &mut GameplayContext<'_>) -> Array {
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
}

fn input_key_down(ctx: &mut GameplayContext<'_>, key: &str) -> bool {
    let Some(code) = KeyCode::parse(key) else {
        return false;
    };

    ctx.world
        .ecs
        .get_resource::<InputState>()
        .is_some_and(|i| i.is_key_down(code))
}

fn input_key_pressed(ctx: &mut GameplayContext<'_>, key: &str) -> bool {
    let Some(code) = KeyCode::parse(key) else {
        return false;
    };

    ctx.world
        .ecs
        .get_resource::<InputState>()
        .is_some_and(|i| i.is_key_just_pressed(code))
}

fn input_key_released(ctx: &mut GameplayContext<'_>, key: &str) -> bool {
    let Some(code) = KeyCode::parse(key) else {
        return false;
    };

    ctx.world
        .ecs
        .get_resource::<InputState>()
        .is_some_and(|i| i.is_key_just_released(code))
}

fn input_mouse_pos(ctx: &mut GameplayContext<'_>) -> Array {
    let pos = ctx
        .world
        .ecs
        .get_resource::<InputState>()
        .map_or([0.0, 0.0], |i| i.pointer_pos);
    vec2_to_array(pos)
}

fn input_mouse_delta(ctx: &mut GameplayContext<'_>) -> Array {
    let delta = ctx
        .world
        .ecs
        .get_resource::<InputState>()
        .map_or([0.0, 0.0], |i| i.pointer_delta);
    vec2_to_array(delta)
}

fn input_mouse_down(ctx: &mut GameplayContext<'_>, btn: &str) -> bool {
    let Some(b) = MouseButton::parse(btn) else {
        return false;
    };

    ctx.world
        .ecs
        .get_resource::<InputState>()
        .is_some_and(|i| i.is_mouse_down(b))
}

fn input_mouse_pressed(ctx: &mut GameplayContext<'_>, btn: &str) -> bool {
    let Some(b) = MouseButton::parse(btn) else {
        return false;
    };

    ctx.world
        .ecs
        .get_resource::<InputState>()
        .is_some_and(|i| i.is_mouse_just_pressed(b))
}

fn input_wheel_delta(ctx: &mut GameplayContext<'_>) -> Array {
    let d = ctx
        .world
        .ecs
        .get_resource::<InputState>()
        .map_or([0.0, 0.0], |i| i.wheel_delta);
    vec2_to_array(d)
}

fn input_ui_captured_pointer(ctx: &mut GameplayContext<'_>) -> bool {
    ctx.world
        .ecs
        .get_resource::<InputState>()
        .is_some_and(|i| i.pointer_captured_by_ui)
}

fn input_ui_captured_keyboard(ctx: &mut GameplayContext<'_>) -> bool {
    ctx.world
        .ecs
        .get_resource::<InputState>()
        .is_some_and(|i| i.keyboard_captured_by_ui)
}

fn game_get_state(ctx: &mut GameplayContext<'_>, key: &str) -> Dynamic {
    ctx.instance
        .get(key)
        .map(gameplay_value_to_dyn)
        .unwrap_or(Dynamic::Null)
}

fn game_set_state(ctx: &mut GameplayContext<'_>, key: &str, value: Dynamic) {
    let gv = dyn_to_gameplay_value(value);
    ctx.instance.set(key, gv);
}

fn game_load_scene(ctx: &mut GameplayContext<'_>, target: &str) {
    ctx.deferred
        .push(DeferredGameplayCmd::LoadScene(target.to_owned()));
}

fn game_log(ctx: &mut GameplayContext<'_>, msg: &str) {
    ctx.log(msg);
}

fn game_stop_play(ctx: &mut GameplayContext<'_>) {
    ctx.deferred.push(DeferredGameplayCmd::StopPlay);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::foundation::WorldId;

    #[test]
    fn script_ids_are_stable_per_entity_and_expire_on_slot_reuse() {
        let mut world = World::new(WorldId(1));
        let first = world.ecs.spawn_empty().id();
        let old = entity_to_id(&mut world, first);
        assert!(old > 0);
        assert_eq!(entity_to_id(&mut world, first), old);
        assert_eq!(id_to_entity(&world, old), Some(first));

        let slot = world.ecs.despawn_no_free(first).unwrap();
        assert_eq!(id_to_entity(&world, old), None);
        let next = world.ecs.spawn_at(slot, ()).unwrap().id();
        let new = entity_to_id(&mut world, next);
        assert_ne!(old, new);
        assert_eq!(id_to_entity(&world, old), None);
        assert_eq!(id_to_entity(&world, new), Some(next));
        assert_eq!(id_to_entity(&world, 0), None);
        assert_eq!(world.ecs.resource::<ScriptEntities>().handles.len(), 1);
    }
}
