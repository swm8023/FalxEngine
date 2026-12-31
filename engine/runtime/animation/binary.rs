//! Compact little-endian `FLXAGR02` binary codec for compiled animation graphs.
//!
//! Layout:
//! - `[0..8]`: Magic `b"FLXAGR02"` (`ANIMATION_GRAPH_MAGIC`)
//! - `[8..12]`: `u32` LE plan version (`ANIMATION_GRAPH_PLAN_VERSION = 6`)
//! - `[12..20]`: `u64` LE truncated SHA-256 checksum over `&bytes[20..]`
//! - `[20..]`: Compact LE binary payload (`GraphSource`, `ActionPlan`, `pose_plan`,
//!   `parameters`, `initial`, `poses`, `states`, `marker_origins`, `group_exits`, `global_exits`,
//!   `extra_machines`, `machine_names`)
//!
//! Runtime decoding validates the header, checksum, enum tags, finiteness, and
//! every execution-table index directly with zero `Program::compile` and zero
//! `serde_json` parsing/serialization calls.

use super::Program;
use super::graph::{
    CompiledExpr, CompiledMachine, CompiledOperand, Exit, Point, Pose, PoseInstruction, PoseOp,
    Predicate, StatePlan,
};
use super::schema::*;
use super::timeline::ActionPlan;
use crate::fileloader::{
    cooked::{ANIMATION_GRAPH_MAGIC, ANIMATION_GRAPH_PLAN_VERSION, MAX_COOKED_ENTRY},
    uid::AssetUid,
};
use crate::foundation::{
    Error, Result,
    binary::{Reader, Writer, sha256},
    ensure,
};
use std::collections::{BTreeMap, BTreeSet};
use std::mem::discriminant;

pub(super) const MAX_COLLECTION: usize = 65_536;
const MAX_STRING: usize = 64 * 1024;
const MAX_POSE_NODES: usize = 512;
const MAX_JSON_DEPTH: usize = 32;
const MAX_EXPR_DEPTH: usize = 32;
const HEADER_LEN: usize = 8 + 4 + 8;

fn payload_checksum(payload: &[u8]) -> u64 {
    let digest = sha256(payload);
    u64::from_le_bytes(digest[..8].try_into().unwrap())
}

pub(super) fn write_usize(w: &mut Writer, v: usize) -> Result<()> {
    let n = u32::try_from(v).map_err(|_| Error("animation graph index exceeds u32".into()))?;
    w.u32(n);
    Ok(())
}

pub(super) fn read_usize(r: &mut Reader<'_>) -> Result<usize> {
    usize::try_from(r.u32()?).map_err(|_| Error("animation graph index overflow".into()))
}

pub(super) fn read_count(
    r: &mut Reader<'_>,
    max: usize,
    min_elem_bytes: usize,
    label: &str,
) -> Result<usize> {
    let count = read_usize(r)?;
    ensure(
        count <= max,
        &format!("animation graph {label} count exceeds limit"),
    )?;
    ensure(
        count
            .checked_mul(min_elem_bytes)
            .is_some_and(|need| need <= r.remaining()),
        &format!("truncated animation graph {label} data"),
    )?;
    Ok(count)
}

pub(super) fn read_index(r: &mut Reader<'_>, bound: usize, label: &str) -> Result<usize> {
    let idx = read_usize(r)?;
    ensure(
        idx < bound,
        &format!("animation graph {label} index {idx} out of bounds ({bound})"),
    )?;
    Ok(idx)
}

pub(super) fn write_str(w: &mut Writer, s: &str) -> Result<()> {
    ensure(s.len() <= MAX_STRING, "animation graph string too long")?;
    w.string(s);
    Ok(())
}

pub(super) fn read_str(r: &mut Reader<'_>) -> Result<String> {
    r.string(MAX_STRING)
}

pub(super) fn write_f32_checked(w: &mut Writer, v: f32) -> Result<()> {
    ensure(v.is_finite(), "non-finite f32 in animation graph")?;
    w.f32(v);
    Ok(())
}

pub(super) fn write_f64_checked(w: &mut Writer, v: f64) -> Result<()> {
    ensure(v.is_finite(), "non-finite f64 in animation graph")?;
    w.f64(v);
    Ok(())
}

fn write_i64(w: &mut Writer, v: i64) {
    w.bytes(&v.to_le_bytes());
}

fn read_i64(r: &mut Reader<'_>) -> Result<i64> {
    Ok(i64::from_le_bytes(r.fixed::<8>()?))
}

fn write_uid(w: &mut Writer, uid: AssetUid) {
    w.bytes(uid.as_bytes());
}

fn read_uid(r: &mut Reader<'_>) -> Result<AssetUid> {
    Ok(AssetUid::from_bytes(r.fixed::<16>()?))
}

fn write_vec2(w: &mut Writer, v: [f32; 2]) -> Result<()> {
    write_f32_checked(w, v[0])?;
    write_f32_checked(w, v[1])
}

fn read_vec2(r: &mut Reader<'_>) -> Result<[f32; 2]> {
    Ok([r.f32()?, r.f32()?])
}

fn write_vec3(w: &mut Writer, v: [f32; 3]) -> Result<()> {
    write_f32_checked(w, v[0])?;
    write_f32_checked(w, v[1])?;
    write_f32_checked(w, v[2])
}

fn read_vec3(r: &mut Reader<'_>) -> Result<[f32; 3]> {
    Ok([r.f32()?, r.f32()?, r.f32()?])
}

fn write_vec4(w: &mut Writer, v: [f32; 4]) -> Result<()> {
    write_f32_checked(w, v[0])?;
    write_f32_checked(w, v[1])?;
    write_f32_checked(w, v[2])?;
    write_f32_checked(w, v[3])
}

fn read_vec4(r: &mut Reader<'_>) -> Result<[f32; 4]> {
    Ok([r.f32()?, r.f32()?, r.f32()?, r.f32()?])
}

fn write_opt<T>(
    w: &mut Writer,
    value: &Option<T>,
    write: impl FnOnce(&mut Writer, &T) -> Result<()>,
) -> Result<()> {
    match value {
        None => {
            w.bool(false);
            Ok(())
        }
        Some(v) => {
            w.bool(true);
            write(w, v)
        }
    }
}

fn read_opt<T>(
    r: &mut Reader<'_>,
    read: impl FnOnce(&mut Reader<'_>) -> Result<T>,
) -> Result<Option<T>> {
    if r.bool()? {
        Ok(Some(read(r)?))
    } else {
        Ok(None)
    }
}

fn write_value(w: &mut Writer, value: Value) -> Result<()> {
    match value {
        Value::Float(v) => {
            w.u8(0);
            write_f32_checked(w, v)
        }
        Value::Bool(v) => {
            w.u8(1);
            w.bool(v);
            Ok(())
        }
        Value::Int(v) => {
            w.u8(2);
            w.i32(v);
            Ok(())
        }
        Value::Trigger(v) => {
            w.u8(3);
            w.bool(v);
            Ok(())
        }
    }
}

fn read_value(r: &mut Reader<'_>) -> Result<Value> {
    match r.u8()? {
        0 => Ok(Value::Float(r.f32()?)),
        1 => Ok(Value::Bool(r.bool()?)),
        2 => Ok(Value::Int(r.i32()?)),
        3 => Ok(Value::Trigger(r.bool()?)),
        tag => Err(Error(format!("invalid animation value tag {tag}"))),
    }
}

fn write_op(w: &mut Writer, op: Op) {
    let tag = match op {
        Op::Eq => 0,
        Op::Ne => 1,
        Op::Lt => 2,
        Op::Le => 3,
        Op::Gt => 4,
        Op::Ge => 5,
    };
    w.u8(tag);
}

fn read_op(r: &mut Reader<'_>) -> Result<Op> {
    match r.u8()? {
        0 => Ok(Op::Eq),
        1 => Ok(Op::Ne),
        2 => Ok(Op::Lt),
        3 => Ok(Op::Le),
        4 => Ok(Op::Gt),
        5 => Ok(Op::Ge),
        tag => Err(Error(format!("invalid animation comparison op tag {tag}"))),
    }
}

fn write_transition_curve(w: &mut Writer, curve: TransitionCurve) {
    let tag = match curve {
        TransitionCurve::Linear => 0,
        TransitionCurve::EaseInOut => 1,
        TransitionCurve::Cubic => 2,
        TransitionCurve::Hermite => 3,
        TransitionCurve::Inertialize => 4,
    };
    w.u8(tag);
}

fn read_transition_curve(r: &mut Reader<'_>) -> Result<TransitionCurve> {
    match r.u8()? {
        0 => Ok(TransitionCurve::Linear),
        1 => Ok(TransitionCurve::EaseInOut),
        2 => Ok(TransitionCurve::Cubic),
        3 => Ok(TransitionCurve::Hermite),
        4 => Ok(TransitionCurve::Inertialize),
        tag => Err(Error(format!("invalid transition curve tag {tag}"))),
    }
}

fn write_root_motion_blend(w: &mut Writer, mode: RootMotionBlend) {
    let tag = match mode {
        RootMotionBlend::WinnerTakesAll => 0,
        RootMotionBlend::Weighted => 1,
    };
    w.u8(tag);
}

fn read_root_motion_blend(r: &mut Reader<'_>) -> Result<RootMotionBlend> {
    match r.u8()? {
        0 => Ok(RootMotionBlend::WinnerTakesAll),
        1 => Ok(RootMotionBlend::Weighted),
        tag => Err(Error(format!("invalid root motion blend tag {tag}"))),
    }
}

fn write_bone_space(w: &mut Writer, space: BoneSpace) {
    let tag = match space {
        BoneSpace::Local => 0,
        BoneSpace::Model => 1,
    };
    w.u8(tag);
}

fn read_bone_space(r: &mut Reader<'_>) -> Result<BoneSpace> {
    match r.u8()? {
        0 => Ok(BoneSpace::Local),
        1 => Ok(BoneSpace::Model),
        tag => Err(Error(format!("invalid bone space tag {tag}"))),
    }
}

fn write_bone_modify_mode(w: &mut Writer, mode: BoneModifyMode) {
    let tag = match mode {
        BoneModifyMode::Replace => 0,
        BoneModifyMode::Add => 1,
    };
    w.u8(tag);
}

fn read_bone_modify_mode(r: &mut Reader<'_>) -> Result<BoneModifyMode> {
    match r.u8()? {
        0 => Ok(BoneModifyMode::Replace),
        1 => Ok(BoneModifyMode::Add),
        tag => Err(Error(format!("invalid bone modify mode tag {tag}"))),
    }
}

fn write_operand(w: &mut Writer, operand: &Operand) -> Result<()> {
    match operand {
        Operand::Param { name } => {
            w.u8(0);
            write_str(w, name)
        }
        Operand::Const { value } => {
            w.u8(1);
            write_value(w, *value)
        }
        Operand::RemainingTime => {
            w.u8(2);
            Ok(())
        }
        Operand::RemainingRatio => {
            w.u8(3);
            Ok(())
        }
    }
}

fn read_operand(r: &mut Reader<'_>) -> Result<Operand> {
    match r.u8()? {
        0 => Ok(Operand::Param { name: read_str(r)? }),
        1 => Ok(Operand::Const {
            value: read_value(r)?,
        }),
        2 => Ok(Operand::RemainingTime),
        3 => Ok(Operand::RemainingRatio),
        tag => Err(Error(format!("invalid expression operand tag {tag}"))),
    }
}

fn write_expr(w: &mut Writer, expr: &Expr, depth: usize) -> Result<()> {
    ensure(
        depth < MAX_EXPR_DEPTH,
        "transition expression exceeds nesting limit",
    )?;
    match expr {
        Expr::All { items } => {
            w.u8(0);
            write_usize(w, items.len())?;
            for item in items {
                write_expr(w, item, depth + 1)?;
            }
            Ok(())
        }
        Expr::Any { items } => {
            w.u8(1);
            write_usize(w, items.len())?;
            for item in items {
                write_expr(w, item, depth + 1)?;
            }
            Ok(())
        }
        Expr::Not { item } => {
            w.u8(2);
            write_expr(w, item, depth + 1)
        }
        Expr::Compare { lhs, op, rhs } => {
            w.u8(3);
            write_operand(w, lhs)?;
            write_op(w, *op);
            write_operand(w, rhs)
        }
    }
}

fn read_expr(r: &mut Reader<'_>, depth: usize) -> Result<Expr> {
    ensure(
        depth < MAX_EXPR_DEPTH,
        "transition expression exceeds nesting limit",
    )?;
    match r.u8()? {
        0 => {
            let count = read_count(r, MAX_COLLECTION, 1, "expr all items")?;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(read_expr(r, depth + 1)?);
            }
            Ok(Expr::All { items })
        }
        1 => {
            let count = read_count(r, MAX_COLLECTION, 1, "expr any items")?;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(read_expr(r, depth + 1)?);
            }
            Ok(Expr::Any { items })
        }
        2 => Ok(Expr::Not {
            item: Box::new(read_expr(r, depth + 1)?),
        }),
        3 => Ok(Expr::Compare {
            lhs: read_operand(r)?,
            op: read_op(r)?,
            rhs: read_operand(r)?,
        }),
        tag => Err(Error(format!("invalid transition expr tag {tag}"))),
    }
}

fn write_compiled_operand(w: &mut Writer, operand: CompiledOperand) -> Result<()> {
    match operand {
        CompiledOperand::Param(idx) => {
            w.u8(0);
            write_usize(w, idx)
        }
        CompiledOperand::Const(value) => {
            w.u8(1);
            write_value(w, value)
        }
        CompiledOperand::RemainingTime => {
            w.u8(2);
            Ok(())
        }
        CompiledOperand::RemainingRatio => {
            w.u8(3);
            Ok(())
        }
    }
}

fn read_compiled_operand(
    r: &mut Reader<'_>,
    source: &GraphSource,
) -> Result<(CompiledOperand, Value)> {
    match r.u8()? {
        0 => {
            let idx = read_index(r, source.parameters.len(), "compiled expr parameter")?;
            Ok((CompiledOperand::Param(idx), source.parameters[idx].default))
        }
        1 => {
            let value = read_value(r)?;
            Ok((CompiledOperand::Const(value), value))
        }
        2 => Ok((CompiledOperand::RemainingTime, Value::Float(0.))),
        3 => Ok((CompiledOperand::RemainingRatio, Value::Float(0.))),
        tag => Err(Error(format!("invalid compiled operand tag {tag}"))),
    }
}

fn write_compiled_expr(w: &mut Writer, expr: &CompiledExpr, depth: usize) -> Result<()> {
    ensure(
        depth < MAX_EXPR_DEPTH,
        "compiled expression exceeds nesting limit",
    )?;
    match expr {
        CompiledExpr::All(items) => {
            w.u8(0);
            write_usize(w, items.len())?;
            for item in items {
                write_compiled_expr(w, item, depth + 1)?;
            }
            Ok(())
        }
        CompiledExpr::Any(items) => {
            w.u8(1);
            write_usize(w, items.len())?;
            for item in items {
                write_compiled_expr(w, item, depth + 1)?;
            }
            Ok(())
        }
        CompiledExpr::Not(item) => {
            w.u8(2);
            write_compiled_expr(w, item, depth + 1)
        }
        CompiledExpr::Compare { lhs, op, rhs } => {
            w.u8(3);
            write_compiled_operand(w, *lhs)?;
            write_op(w, *op);
            write_compiled_operand(w, *rhs)
        }
    }
}

fn read_compiled_expr(
    r: &mut Reader<'_>,
    source: &GraphSource,
    depth: usize,
) -> Result<CompiledExpr> {
    ensure(
        depth < MAX_EXPR_DEPTH,
        "compiled expression exceeds nesting limit",
    )?;
    match r.u8()? {
        0 => {
            let count = read_count(r, MAX_COLLECTION, 1, "compiled expr all")?;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(read_compiled_expr(r, source, depth + 1)?);
            }
            Ok(CompiledExpr::All(items))
        }
        1 => {
            let count = read_count(r, MAX_COLLECTION, 1, "compiled expr any")?;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(read_compiled_expr(r, source, depth + 1)?);
            }
            Ok(CompiledExpr::Any(items))
        }
        2 => Ok(CompiledExpr::Not(Box::new(read_compiled_expr(
            r,
            source,
            depth + 1,
        )?))),
        3 => {
            let (lhs, lhs_ty) = read_compiled_operand(r, source)?;
            let op = read_op(r)?;
            let (rhs, rhs_ty) = read_compiled_operand(r, source)?;
            ensure(
                discriminant(&lhs_ty) == discriminant(&rhs_ty),
                "compiled expr operand type mismatch",
            )?;
            if matches!(lhs_ty, Value::Bool(_) | Value::Trigger(_)) {
                ensure(
                    matches!(op, Op::Eq | Op::Ne),
                    "bool/trigger expr only supports eq and ne",
                )?;
            }
            Ok(CompiledExpr::Compare { lhs, op, rhs })
        }
        tag => Err(Error(format!("invalid compiled expr tag {tag}"))),
    }
}

fn write_json_value(w: &mut Writer, value: &serde_json::Value, depth: usize) -> Result<()> {
    ensure(
        depth < MAX_JSON_DEPTH,
        "animation notify payload exceeds nesting limit",
    )?;
    match value {
        serde_json::Value::Null => {
            w.u8(0);
            Ok(())
        }
        serde_json::Value::Bool(v) => {
            w.u8(1);
            w.bool(*v);
            Ok(())
        }
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                w.u8(2);
                w.u64(u);
                Ok(())
            } else if let Some(i) = n.as_i64() {
                w.u8(3);
                write_i64(w, i);
                Ok(())
            } else if let Some(f) = n.as_f64() {
                w.u8(4);
                write_f64_checked(w, f)
            } else {
                Err(Error("unsupported JSON number in notify payload".into()))
            }
        }
        serde_json::Value::String(s) => {
            w.u8(5);
            write_str(w, s)
        }
        serde_json::Value::Array(items) => {
            w.u8(6);
            write_usize(w, items.len())?;
            for item in items {
                write_json_value(w, item, depth + 1)?;
            }
            Ok(())
        }
        serde_json::Value::Object(map) => {
            w.u8(7);
            write_usize(w, map.len())?;
            for (k, v) in map {
                write_str(w, k)?;
                write_json_value(w, v, depth + 1)?;
            }
            Ok(())
        }
    }
}

fn read_json_value(r: &mut Reader<'_>, depth: usize) -> Result<serde_json::Value> {
    ensure(
        depth < MAX_JSON_DEPTH,
        "animation notify payload exceeds nesting limit",
    )?;
    match r.u8()? {
        0 => Ok(serde_json::Value::Null),
        1 => Ok(serde_json::Value::Bool(r.bool()?)),
        2 => Ok(serde_json::Value::from(r.u64()?)),
        3 => Ok(serde_json::Value::from(read_i64(r)?)),
        4 => {
            let f = r.f64()?;
            serde_json::Number::from_f64(f)
                .map(serde_json::Value::Number)
                .ok_or_else(|| Error("non-finite float in notify payload".into()))
        }
        5 => Ok(serde_json::Value::String(read_str(r)?)),
        6 => {
            let count = read_count(r, MAX_COLLECTION, 1, "notify payload array")?;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(read_json_value(r, depth + 1)?);
            }
            Ok(serde_json::Value::Array(items))
        }
        7 => {
            let count = read_count(r, MAX_COLLECTION, 5, "notify payload object")?;
            let mut map = serde_json::Map::new();
            for _ in 0..count {
                let k = read_str(r)?;
                let v = read_json_value(r, depth + 1)?;
                ensure(
                    map.insert(k, v).is_none(),
                    "duplicate key in notify payload object",
                )?;
            }
            Ok(serde_json::Value::Object(map))
        }
        tag => Err(Error(format!("invalid notify payload tag {tag}"))),
    }
}

fn write_marker(w: &mut Writer, marker: &Marker) -> Result<()> {
    let Marker { name, time } = marker;
    write_str(w, name)?;
    write_f32_checked(w, *time)
}

fn read_marker(r: &mut Reader<'_>) -> Result<Marker> {
    Ok(Marker {
        name: read_str(r)?,
        time: r.f32()?,
    })
}

fn write_blend_points(w: &mut Writer, samples: &[BlendPoint]) -> Result<()> {
    write_usize(w, samples.len())?;
    for sample in samples {
        let BlendPoint { x, y, clip } = sample;
        write_f32_checked(w, *x)?;
        write_f32_checked(w, *y)?;
        write_str(w, clip)?;
    }
    Ok(())
}

fn read_blend_points(r: &mut Reader<'_>) -> Result<Vec<BlendPoint>> {
    let count = read_count(r, MAX_COLLECTION, 12, "blend points")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(BlendPoint {
            x: r.f32()?,
            y: r.f32()?,
            clip: read_str(r)?,
        });
    }
    Ok(out)
}

fn write_state(w: &mut Writer, state: &State) -> Result<()> {
    let State { name, pose } = state;
    write_str(w, name)?;
    match pose {
        SourcePose::Reference { name } => {
            w.u8(0);
            write_str(w, name)
        }
        SourcePose::Clip { clip } => {
            w.u8(1);
            write_str(w, clip)
        }
        SourcePose::Blend1d { x, samples } => {
            w.u8(2);
            write_str(w, x)?;
            write_blend_points(w, samples)
        }
        SourcePose::Blend2d { x, y, samples } => {
            w.u8(3);
            write_str(w, x)?;
            write_str(w, y)?;
            write_blend_points(w, samples)
        }
        SourcePose::Select {
            parameter,
            off,
            on,
            blend,
        } => {
            w.u8(4);
            write_str(w, parameter)?;
            write_str(w, off)?;
            write_str(w, on)?;
            write_f32_checked(w, *blend)
        }
    }
}

fn read_state(r: &mut Reader<'_>) -> Result<State> {
    let name = read_str(r)?;
    let pose = match r.u8()? {
        0 => SourcePose::Reference { name: read_str(r)? },
        1 => SourcePose::Clip { clip: read_str(r)? },
        2 => SourcePose::Blend1d {
            x: read_str(r)?,
            samples: read_blend_points(r)?,
        },
        3 => SourcePose::Blend2d {
            x: read_str(r)?,
            y: read_str(r)?,
            samples: read_blend_points(r)?,
        },
        4 => SourcePose::Select {
            parameter: read_str(r)?,
            off: read_str(r)?,
            on: read_str(r)?,
            blend: r.f32()?,
        },
        tag => return Err(Error(format!("invalid source pose tag {tag}"))),
    };
    Ok(State { name, pose })
}

fn write_leg_chains(w: &mut Writer, legs: &[LegChain]) -> Result<()> {
    write_usize(w, legs.len())?;
    for leg in legs {
        let LegChain {
            thigh,
            shin,
            ankle,
            pole,
            sole_height,
        } = leg;
        write_str(w, thigh)?;
        write_str(w, shin)?;
        write_str(w, ankle)?;
        write_vec3(w, *pole)?;
        write_f32_checked(w, *sole_height)?;
    }
    Ok(())
}

fn read_leg_chains(r: &mut Reader<'_>) -> Result<Vec<LegChain>> {
    let count = read_count(r, MAX_COLLECTION, 28, "leg chains")?;
    let mut legs = Vec::with_capacity(count);
    for _ in 0..count {
        legs.push(LegChain {
            thigh: read_str(r)?,
            shin: read_str(r)?,
            ankle: read_str(r)?,
            pole: read_vec3(r)?,
            sole_height: r.f32()?,
        });
    }
    Ok(legs)
}

fn write_spine_weights(w: &mut Writer, spines: &[SpineWeight]) -> Result<()> {
    write_usize(w, spines.len())?;
    for spine in spines {
        let SpineWeight { bone, weight } = spine;
        write_str(w, bone)?;
        write_f32_checked(w, *weight)?;
    }
    Ok(())
}

fn read_spine_weights(r: &mut Reader<'_>) -> Result<Vec<SpineWeight>> {
    let count = read_count(r, MAX_COLLECTION, 8, "spine weights")?;
    let mut spines = Vec::with_capacity(count);
    for _ in 0..count {
        spines.push(SpineWeight {
            bone: read_str(r)?,
            weight: r.f32()?,
        });
    }
    Ok(spines)
}

fn write_fabrik_chains(w: &mut Writer, chains: &[FabrikChainDef]) -> Result<()> {
    write_usize(w, chains.len())?;
    for chain in chains {
        let FabrikChainDef {
            name,
            bones,
            target,
            max_iterations,
            tolerance,
            limits,
            weight,
        } = chain;
        write_str(w, name)?;
        write_usize(w, bones.len())?;
        for bone in bones {
            write_str(w, bone)?;
        }
        write_vec3(w, *target)?;
        w.u32(*max_iterations);
        write_f32_checked(w, *tolerance)?;
        write_usize(w, limits.len())?;
        for limit in limits {
            let JointLimitDef { bone, kind } = limit;
            write_str(w, bone)?;
            match kind {
                JointLimitKind::Cone { axis, max_angle } => {
                    w.u8(0);
                    write_vec3(w, *axis)?;
                    write_f32_checked(w, *max_angle)?;
                }
                JointLimitKind::Hinge {
                    axis,
                    min_angle,
                    max_angle,
                } => {
                    w.u8(1);
                    write_vec3(w, *axis)?;
                    write_f32_checked(w, *min_angle)?;
                    write_f32_checked(w, *max_angle)?;
                }
            }
        }
        write_f32_checked(w, *weight)?;
    }
    Ok(())
}

fn read_fabrik_chains(r: &mut Reader<'_>) -> Result<Vec<FabrikChainDef>> {
    let count = read_count(r, MAX_COLLECTION, 32, "fabrik chains")?;
    let mut chains = Vec::with_capacity(count);
    for _ in 0..count {
        let name = read_str(r)?;
        let bone_count = read_count(r, MAX_COLLECTION, 4, "fabrik bones")?;
        let mut bones = Vec::with_capacity(bone_count);
        for _ in 0..bone_count {
            bones.push(read_str(r)?);
        }
        let target = read_vec3(r)?;
        let max_iterations = r.u32()?;
        let tolerance = r.f32()?;
        let limit_count = read_count(r, MAX_COLLECTION, 21, "fabrik limits")?;
        let mut limits = Vec::with_capacity(limit_count);
        for _ in 0..limit_count {
            let bone = read_str(r)?;
            let kind = match r.u8()? {
                0 => JointLimitKind::Cone {
                    axis: read_vec3(r)?,
                    max_angle: r.f32()?,
                },
                1 => JointLimitKind::Hinge {
                    axis: read_vec3(r)?,
                    min_angle: r.f32()?,
                    max_angle: r.f32()?,
                },
                tag => return Err(Error(format!("invalid joint limit tag {tag}"))),
            };
            limits.push(JointLimitDef { bone, kind });
        }
        let weight = r.f32()?;
        chains.push(FabrikChainDef {
            name,
            bones,
            target,
            max_iterations,
            tolerance,
            limits,
            weight,
        });
    }
    Ok(chains)
}

fn write_twist_rules(w: &mut Writer, rules: &[TwistRuleDef]) -> Result<()> {
    write_usize(w, rules.len())?;
    for rule in rules {
        let TwistRuleDef {
            source,
            targets,
            axis,
        } = rule;
        write_str(w, source)?;
        write_usize(w, targets.len())?;
        for target in targets {
            let TwistTargetDef { bone, weight } = target;
            write_str(w, bone)?;
            write_f32_checked(w, *weight)?;
        }
        write_vec3(w, *axis)?;
    }
    Ok(())
}

fn read_twist_rules(r: &mut Reader<'_>) -> Result<Vec<TwistRuleDef>> {
    let count = read_count(r, MAX_COLLECTION, 20, "twist rules")?;
    let mut rules = Vec::with_capacity(count);
    for _ in 0..count {
        let source = read_str(r)?;
        let target_count = read_count(r, MAX_COLLECTION, 8, "twist targets")?;
        let mut targets = Vec::with_capacity(target_count);
        for _ in 0..target_count {
            targets.push(TwistTargetDef {
                bone: read_str(r)?,
                weight: r.f32()?,
            });
        }
        let axis = read_vec3(r)?;
        rules.push(TwistRuleDef {
            source,
            targets,
            axis,
        });
    }
    Ok(rules)
}

fn write_bone_modifies(w: &mut Writer, ops: &[BoneModifyDef]) -> Result<()> {
    write_usize(w, ops.len())?;
    for op in ops {
        let BoneModifyDef {
            bone,
            space,
            mode,
            translation,
            rotation,
            scale,
            weight,
        } = op;
        write_str(w, bone)?;
        write_bone_space(w, *space);
        write_bone_modify_mode(w, *mode);
        write_opt(w, translation, |w, v| write_vec3(w, *v))?;
        write_opt(w, rotation, |w, v| write_vec4(w, *v))?;
        write_opt(w, scale, |w, v| write_vec3(w, *v))?;
        write_f32_checked(w, *weight)?;
    }
    Ok(())
}

fn read_bone_modifies(r: &mut Reader<'_>) -> Result<Vec<BoneModifyDef>> {
    let count = read_count(r, MAX_COLLECTION, 13, "modify_bone ops")?;
    let mut ops = Vec::with_capacity(count);
    for _ in 0..count {
        ops.push(BoneModifyDef {
            bone: read_str(r)?,
            space: read_bone_space(r)?,
            mode: read_bone_modify_mode(r)?,
            translation: read_opt(r, read_vec3)?,
            rotation: read_opt(r, read_vec4)?,
            scale: read_opt(r, read_vec3)?,
            weight: r.f32()?,
        });
    }
    Ok(ops)
}

fn write_spring_chains(w: &mut Writer, chains: &[SpringChainDef]) -> Result<()> {
    write_usize(w, chains.len())?;
    for chain in chains {
        let SpringChainDef {
            name,
            bones,
            stiffness,
            damping,
            gravity,
            wind,
            max_angle,
            radius,
            weight,
        } = chain;
        write_str(w, name)?;
        write_usize(w, bones.len())?;
        for bone in bones {
            write_str(w, bone)?;
        }
        write_f32_checked(w, *stiffness)?;
        write_f32_checked(w, *damping)?;
        write_vec3(w, *gravity)?;
        write_vec3(w, *wind)?;
        write_f32_checked(w, *max_angle)?;
        write_f32_checked(w, *radius)?;
        write_f32_checked(w, *weight)?;
    }
    Ok(())
}

fn read_spring_chains(r: &mut Reader<'_>) -> Result<Vec<SpringChainDef>> {
    let count = read_count(r, MAX_COLLECTION, 52, "spring chains")?;
    let mut chains = Vec::with_capacity(count);
    for _ in 0..count {
        let name = read_str(r)?;
        let bone_count = read_count(r, MAX_COLLECTION, 4, "spring chain bones")?;
        let mut bones = Vec::with_capacity(bone_count);
        for _ in 0..bone_count {
            bones.push(read_str(r)?);
        }
        chains.push(SpringChainDef {
            name,
            bones,
            stiffness: r.f32()?,
            damping: r.f32()?,
            gravity: read_vec3(r)?,
            wind: read_vec3(r)?,
            max_angle: r.f32()?,
            radius: r.f32()?,
            weight: r.f32()?,
        });
    }
    Ok(chains)
}

fn write_spring_colliders(w: &mut Writer, colliders: &[SpringColliderDef]) -> Result<()> {
    write_usize(w, colliders.len())?;
    for collider in colliders {
        let SpringColliderDef {
            bone,
            offset,
            end_offset,
            radius,
        } = collider;
        write_str(w, bone)?;
        write_vec3(w, *offset)?;
        write_opt(w, end_offset, |w, v| write_vec3(w, *v))?;
        write_f32_checked(w, *radius)?;
    }
    Ok(())
}

fn read_spring_colliders(r: &mut Reader<'_>) -> Result<Vec<SpringColliderDef>> {
    let count = read_count(r, MAX_COLLECTION, 21, "spring colliders")?;
    let mut colliders = Vec::with_capacity(count);
    for _ in 0..count {
        colliders.push(SpringColliderDef {
            bone: read_str(r)?,
            offset: read_vec3(r)?,
            end_offset: read_opt(r, read_vec3)?,
            radius: r.f32()?,
        });
    }
    Ok(colliders)
}

fn write_pose_graph(w: &mut Writer, graph: &PoseGraph) -> Result<()> {
    let PoseGraph { nodes } = graph;
    ensure(
        nodes.len() <= MAX_POSE_NODES,
        "pose graph exceeds 512 nodes",
    )?;
    write_usize(w, nodes.len())?;
    for node in nodes {
        let PoseNode { id, position, kind } = node;
        write_str(w, id)?;
        write_vec2(w, *position)?;
        match kind {
            PoseNodeKind::Machine { machine } => {
                w.u8(0);
                write_opt(w, machine, |w, s| write_str(w, s))?;
            }
            PoseNodeKind::Rest => w.u8(1),
            PoseNodeKind::Clip {
                clip,
                looping,
                sync_to_machine,
            } => {
                w.u8(2);
                write_str(w, clip)?;
                write_opt(w, looping, |w, &v| {
                    w.bool(v);
                    Ok(())
                })?;
                write_opt(w, sync_to_machine, |w, &v| {
                    w.bool(v);
                    Ok(())
                })?;
            }
            PoseNodeKind::Slot { input, slot } => {
                w.u8(3);
                write_str(w, input)?;
                write_str(w, slot)?;
            }
            PoseNodeKind::Blend {
                a,
                b,
                alpha,
                parameter,
                mask,
                additive,
                mesh_space,
            } => {
                w.u8(4);
                write_str(w, a)?;
                write_str(w, b)?;
                write_f32_checked(w, *alpha)?;
                write_opt(w, parameter, |w, s| write_str(w, s))?;
                write_opt(w, mask, |w, s| write_str(w, s))?;
                w.bool(*additive);
                w.bool(*mesh_space);
            }
            PoseNodeKind::Ik { input, constraints } => {
                w.u8(5);
                write_str(w, input)?;
                write_usize(w, constraints.len())?;
                for name in constraints {
                    write_str(w, name)?;
                }
            }
            PoseNodeKind::Inertial { input, duration } => {
                w.u8(6);
                write_str(w, input)?;
                write_f32_checked(w, *duration)?;
            }
            PoseNodeKind::Gait {
                input,
                pelvis,
                spine,
                spines,
                legs,
                stride,
                yaw,
                stride_parameter,
                yaw_parameter,
            } => {
                w.u8(7);
                write_str(w, input)?;
                write_str(w, pelvis)?;
                write_str(w, spine)?;
                write_spine_weights(w, spines)?;
                write_leg_chains(w, legs)?;
                write_f32_checked(w, *stride)?;
                write_f32_checked(w, *yaw)?;
                write_opt(w, stride_parameter, |w, s| write_str(w, s))?;
                write_opt(w, yaw_parameter, |w, s| write_str(w, s))?;
            }
            PoseNodeKind::Ground {
                input,
                pelvis,
                legs,
                plant,
                release,
                max_distance,
                max_pelvis,
            } => {
                w.u8(8);
                write_str(w, input)?;
                write_str(w, pelvis)?;
                write_leg_chains(w, legs)?;
                write_f32_checked(w, *plant)?;
                write_f32_checked(w, *release)?;
                write_f32_checked(w, *max_distance)?;
                write_f32_checked(w, *max_pelvis)?;
            }
            PoseNodeKind::Output { input } => {
                w.u8(9);
                write_str(w, input)?;
            }
            PoseNodeKind::BlendList {
                index,
                inputs,
                blend_time,
                curve,
            } => {
                w.u8(10);
                write_str(w, index)?;
                write_usize(w, inputs.len())?;
                for inp in inputs {
                    write_str(w, inp)?;
                }
                write_f32_checked(w, *blend_time)?;
                write_transition_curve(w, *curve);
            }
            PoseNodeKind::CachedPose { name, input } => {
                w.u8(11);
                write_str(w, name)?;
                write_str(w, input)?;
            }
            PoseNodeKind::UseCachedPose { name } => {
                w.u8(12);
                write_str(w, name)?;
            }
            PoseNodeKind::SubGraph {
                graph,
                parameters,
                input,
            } => {
                w.u8(13);
                write_uid(w, *graph);
                write_usize(w, parameters.len())?;
                for entry in parameters {
                    let ParamMap { target, source } = entry;
                    write_str(w, target)?;
                    write_str(w, source)?;
                }
                write_opt(w, input, |w, s| write_str(w, s))?;
            }
            PoseNodeKind::AimOffset {
                input,
                x,
                y,
                samples,
                alpha,
                alpha_parameter,
                mask,
            } => {
                w.u8(14);
                write_str(w, input)?;
                write_str(w, x)?;
                write_str(w, y)?;
                write_blend_points(w, samples)?;
                write_f32_checked(w, *alpha)?;
                write_opt(w, alpha_parameter, |w, s| write_str(w, s))?;
                write_opt(w, mask, |w, s| write_str(w, s))?;
            }
            PoseNodeKind::Fabrik { input, chains } => {
                w.u8(15);
                write_str(w, input)?;
                write_fabrik_chains(w, chains)?;
            }
            PoseNodeKind::Twist { input, rules } => {
                w.u8(16);
                write_str(w, input)?;
                write_twist_rules(w, rules)?;
            }
            PoseNodeKind::ModifyBone { input, ops } => {
                w.u8(17);
                write_str(w, input)?;
                write_bone_modifies(w, ops)?;
            }
            PoseNodeKind::SpringBone {
                input,
                chains,
                colliders,
            } => {
                w.u8(18);
                write_str(w, input)?;
                write_spring_chains(w, chains)?;
                write_spring_colliders(w, colliders)?;
            }
        }
    }
    Ok(())
}

fn read_pose_graph(r: &mut Reader<'_>) -> Result<PoseGraph> {
    let count = read_count(r, MAX_POSE_NODES, 13, "pose graph nodes")?;
    let mut nodes = Vec::with_capacity(count);
    for _ in 0..count {
        let id = read_str(r)?;
        let position = read_vec2(r)?;
        let kind = match r.u8()? {
            0 => PoseNodeKind::Machine {
                machine: read_opt(r, read_str)?,
            },
            1 => PoseNodeKind::Rest,
            2 => PoseNodeKind::Clip {
                clip: read_str(r)?,
                looping: read_opt(r, |r| r.bool())?,
                sync_to_machine: read_opt(r, |r| r.bool())?,
            },
            3 => PoseNodeKind::Slot {
                input: read_str(r)?,
                slot: read_str(r)?,
            },
            4 => PoseNodeKind::Blend {
                a: read_str(r)?,
                b: read_str(r)?,
                alpha: r.f32()?,
                parameter: read_opt(r, read_str)?,
                mask: read_opt(r, read_str)?,
                additive: r.bool()?,
                mesh_space: r.bool()?,
            },
            5 => {
                let input = read_str(r)?;
                let constraint_count = read_count(r, MAX_COLLECTION, 4, "ik node constraints")?;
                let mut constraints = Vec::with_capacity(constraint_count);
                for _ in 0..constraint_count {
                    constraints.push(read_str(r)?);
                }
                PoseNodeKind::Ik { input, constraints }
            }
            6 => PoseNodeKind::Inertial {
                input: read_str(r)?,
                duration: r.f32()?,
            },
            7 => PoseNodeKind::Gait {
                input: read_str(r)?,
                pelvis: read_str(r)?,
                spine: read_str(r)?,
                spines: read_spine_weights(r)?,
                legs: read_leg_chains(r)?,
                stride: r.f32()?,
                yaw: r.f32()?,
                stride_parameter: read_opt(r, read_str)?,
                yaw_parameter: read_opt(r, read_str)?,
            },
            8 => PoseNodeKind::Ground {
                input: read_str(r)?,
                pelvis: read_str(r)?,
                legs: read_leg_chains(r)?,
                plant: r.f32()?,
                release: r.f32()?,
                max_distance: r.f32()?,
                max_pelvis: r.f32()?,
            },
            9 => PoseNodeKind::Output {
                input: read_str(r)?,
            },
            10 => {
                let index = read_str(r)?;
                let input_count = read_count(r, MAX_COLLECTION, 4, "blend_list inputs")?;
                let mut inputs = Vec::with_capacity(input_count);
                for _ in 0..input_count {
                    inputs.push(read_str(r)?);
                }
                let blend_time = r.f32()?;
                let curve = read_transition_curve(r)?;
                PoseNodeKind::BlendList {
                    index,
                    inputs,
                    blend_time,
                    curve,
                }
            }
            11 => PoseNodeKind::CachedPose {
                name: read_str(r)?,
                input: read_str(r)?,
            },
            12 => PoseNodeKind::UseCachedPose { name: read_str(r)? },
            13 => {
                let graph = read_uid(r)?;
                let param_count = read_count(r, MAX_COLLECTION, 8, "subgraph params")?;
                let mut parameters = Vec::with_capacity(param_count);
                for _ in 0..param_count {
                    parameters.push(ParamMap {
                        target: read_str(r)?,
                        source: read_str(r)?,
                    });
                }
                let input = read_opt(r, read_str)?;
                PoseNodeKind::SubGraph {
                    graph,
                    parameters,
                    input,
                }
            }
            14 => PoseNodeKind::AimOffset {
                input: read_str(r)?,
                x: read_str(r)?,
                y: read_str(r)?,
                samples: read_blend_points(r)?,
                alpha: r.f32()?,
                alpha_parameter: read_opt(r, read_str)?,
                mask: read_opt(r, read_str)?,
            },
            15 => PoseNodeKind::Fabrik {
                input: read_str(r)?,
                chains: read_fabrik_chains(r)?,
            },
            16 => PoseNodeKind::Twist {
                input: read_str(r)?,
                rules: read_twist_rules(r)?,
            },
            17 => PoseNodeKind::ModifyBone {
                input: read_str(r)?,
                ops: read_bone_modifies(r)?,
            },
            18 => PoseNodeKind::SpringBone {
                input: read_str(r)?,
                chains: read_spring_chains(r)?,
                colliders: read_spring_colliders(r)?,
            },
            tag => return Err(Error(format!("invalid pose node kind tag {tag}"))),
        };
        nodes.push(PoseNode { id, position, kind });
    }
    Ok(PoseGraph { nodes })
}

fn write_groups(w: &mut Writer, groups: &[StateGroup]) -> Result<()> {
    write_usize(w, groups.len())?;
    for group in groups {
        let StateGroup {
            name,
            initial,
            members,
        } = group;
        write_str(w, name)?;
        write_str(w, initial)?;
        write_usize(w, members.len())?;
        for member in members {
            write_str(w, member)?;
        }
    }
    Ok(())
}

fn read_groups(r: &mut Reader<'_>) -> Result<Vec<StateGroup>> {
    let group_count = read_count(r, MAX_COLLECTION, 12, "groups")?;
    let mut groups = Vec::with_capacity(group_count);
    for _ in 0..group_count {
        let name = read_str(r)?;
        let initial = read_str(r)?;
        let member_count = read_count(r, MAX_COLLECTION, 4, "group members")?;
        let mut members = Vec::with_capacity(member_count);
        for _ in 0..member_count {
            members.push(read_str(r)?);
        }
        groups.push(StateGroup {
            name,
            initial,
            members,
        });
    }
    Ok(groups)
}

fn write_transitions(w: &mut Writer, transitions: &[Transition]) -> Result<()> {
    write_usize(w, transitions.len())?;
    for tr in transitions {
        let Transition {
            from,
            to,
            interrupt,
            duration,
            exit_phase,
            conditions,
            expr,
            curve,
            sync_group,
        } = tr;
        write_str(w, from)?;
        write_str(w, to)?;
        w.bool(*interrupt);
        write_f32_checked(w, *duration)?;
        write_opt(w, exit_phase, |w, v| write_f32_checked(w, *v))?;
        write_usize(w, conditions.len())?;
        for cond in conditions {
            let Condition {
                parameter,
                op,
                value,
            } = cond;
            write_str(w, parameter)?;
            write_op(w, *op);
            write_value(w, *value)?;
        }
        write_opt(w, expr, |w, e| write_expr(w, e, 0))?;
        write_transition_curve(w, *curve);
        write_opt(w, sync_group, |w, s| write_str(w, s))?;
    }
    Ok(())
}

fn read_transitions(r: &mut Reader<'_>) -> Result<Vec<Transition>> {
    let transition_count = read_count(r, MAX_COLLECTION, 21, "transitions")?;
    let mut transitions = Vec::with_capacity(transition_count);
    for _ in 0..transition_count {
        let from = read_str(r)?;
        let to = read_str(r)?;
        let interrupt = r.bool()?;
        let duration = r.f32()?;
        let exit_phase = read_opt(r, |r| r.f32())?;
        let cond_count = read_count(r, MAX_COLLECTION, 7, "transition conditions")?;
        let mut conditions = Vec::with_capacity(cond_count);
        for _ in 0..cond_count {
            conditions.push(Condition {
                parameter: read_str(r)?,
                op: read_op(r)?,
                value: read_value(r)?,
            });
        }
        let expr = read_opt(r, |r| read_expr(r, 0))?;
        let curve = read_transition_curve(r)?;
        let sync_group = read_opt(r, read_str)?;
        transitions.push(Transition {
            from,
            to,
            interrupt,
            duration,
            exit_phase,
            conditions,
            expr,
            curve,
            sync_group,
        });
    }
    Ok(transitions)
}

fn write_curve_bindings(w: &mut Writer, bindings: &[CurveBinding]) -> Result<()> {
    write_usize(w, bindings.len())?;
    for binding in bindings {
        let CurveBinding {
            curve,
            target,
            scale,
            bias,
        } = binding;
        write_str(w, curve)?;
        match target {
            CurveTarget::MaterialParam { param, slot } => {
                w.u8(0);
                write_str(w, param)?;
                write_opt(w, slot, |w, &s| {
                    w.u32(s);
                    Ok(())
                })?;
            }
            CurveTarget::Parameter { name } => {
                w.u8(1);
                write_str(w, name)?;
            }
            CurveTarget::IkWeight { name } => {
                w.u8(2);
                write_str(w, name)?;
            }
            CurveTarget::Morph { name } => {
                w.u8(3);
                write_str(w, name)?;
            }
        }
        write_f32_checked(w, *scale)?;
        write_f32_checked(w, *bias)?;
    }
    Ok(())
}

fn read_curve_bindings(r: &mut Reader<'_>) -> Result<Vec<CurveBinding>> {
    let count = read_count(r, MAX_COLLECTION, 17, "curve bindings")?;
    let mut bindings = Vec::with_capacity(count);
    for _ in 0..count {
        let curve = read_str(r)?;
        let target = match r.u8()? {
            0 => CurveTarget::MaterialParam {
                param: read_str(r)?,
                slot: read_opt(r, |r| r.u32())?,
            },
            1 => CurveTarget::Parameter { name: read_str(r)? },
            2 => CurveTarget::IkWeight { name: read_str(r)? },
            3 => CurveTarget::Morph { name: read_str(r)? },
            tag => return Err(Error(format!("invalid curve target tag {tag}"))),
        };
        let scale = r.f32()?;
        let bias = r.f32()?;
        bindings.push(CurveBinding {
            curve,
            target,
            scale,
            bias,
        });
    }
    Ok(bindings)
}

fn write_graph_source(w: &mut Writer, source: &GraphSource) -> Result<()> {
    let GraphSource {
        uid,
        skeleton,
        parameters,
        clips,
        states,
        groups,
        poses,
        layout,
        ik,
        pose_graph,
        initial,
        transitions,
        machines,
        masks,
        slots,
        actions,
        sockets,
        curve_bindings,
        root_motion_blend,
    } = source;

    write_uid(w, *uid);
    write_uid(w, *skeleton);

    write_usize(w, parameters.len())?;
    for param in parameters {
        let Parameter {
            name,
            default,
            auto_reset,
        } = param;
        write_str(w, name)?;
        write_value(w, *default)?;
        w.bool(*auto_reset);
    }

    write_usize(w, clips.len())?;
    for clip in clips {
        let Clip {
            name,
            asset,
            start,
            end,
            speed,
            looping,
            markers,
            events,
            curves,
            motion,
            motion_bone,
            sync_group,
            streaming,
        } = clip;
        write_str(w, name)?;
        write_uid(w, *asset);
        write_f32_checked(w, *start)?;
        write_f32_checked(w, *end)?;
        write_f32_checked(w, *speed)?;
        let clip_flags = u8::from(*looping) | (u8::from(*streaming) << 1);
        w.u8(clip_flags);

        write_usize(w, markers.len())?;
        for marker in markers {
            write_marker(w, marker)?;
        }

        write_usize(w, events.len())?;
        for notify in events {
            let Notify {
                name,
                time,
                end,
                socket,
                payload,
            } = notify;
            write_str(w, name)?;
            write_f32_checked(w, *time)?;
            write_opt(w, end, |w, v| write_f32_checked(w, *v))?;
            write_opt(w, socket, |w, s| write_str(w, s))?;
            write_json_value(w, payload, 0)?;
        }

        write_usize(w, curves.len())?;
        for curve in curves {
            let Curve { name, keys } = curve;
            write_str(w, name)?;
            write_usize(w, keys.len())?;
            for &key in keys {
                write_vec2(w, key)?;
            }
        }

        write_usize(w, motion.len())?;
        for key in motion {
            let MotionKey {
                time,
                translation,
                yaw,
            } = key;
            write_f32_checked(w, *time)?;
            write_vec3(w, *translation)?;
            write_f32_checked(w, *yaw)?;
        }

        write_opt(w, motion_bone, |w, s| write_str(w, s))?;
        write_opt(w, sync_group, |w, s| write_str(w, s))?;
    }

    write_usize(w, states.len())?;
    for state in states {
        write_state(w, state)?;
    }

    write_groups(w, groups)?;

    write_usize(w, poses.len())?;
    for pose in poses {
        write_state(w, pose)?;
    }

    write_usize(w, layout.len())?;
    for (name, &pos) in layout {
        write_str(w, name)?;
        write_vec2(w, pos)?;
    }

    write_usize(w, ik.len())?;
    for constraint in ik {
        match constraint {
            IkConstraint::Aim {
                name,
                bone,
                axis,
                direction,
                weight,
            } => {
                w.u8(0);
                write_str(w, name)?;
                write_str(w, bone)?;
                write_vec3(w, *axis)?;
                write_vec3(w, *direction)?;
                write_f32_checked(w, *weight)?;
            }
            IkConstraint::Limb {
                name,
                root,
                mid,
                tip,
                target,
                pole,
                normal,
                weight,
                soft_limit,
                max_stretch,
            } => {
                w.u8(1);
                write_str(w, name)?;
                write_str(w, root)?;
                write_str(w, mid)?;
                write_str(w, tip)?;
                write_vec3(w, *target)?;
                write_vec3(w, *pole)?;
                write_opt(w, normal, |w, n| write_vec3(w, *n))?;
                write_f32_checked(w, *weight)?;
                write_f32_checked(w, *soft_limit)?;
                write_f32_checked(w, *max_stretch)?;
            }
        }
    }

    write_opt(w, pose_graph, write_pose_graph)?;
    write_str(w, initial)?;
    write_transitions(w, transitions)?;

    write_usize(w, machines.len())?;
    for machine in machines {
        let StateMachineDef {
            name,
            initial,
            states,
            groups,
            transitions,
        } = machine;
        write_str(w, name)?;
        write_str(w, initial)?;
        write_usize(w, states.len())?;
        for state in states {
            write_state(w, state)?;
        }
        write_groups(w, groups)?;
        write_transitions(w, transitions)?;
    }

    write_usize(w, masks.len())?;
    for mask in masks {
        let Mask { name, branches } = mask;
        write_str(w, name)?;
        write_usize(w, branches.len())?;
        for branch in branches {
            let Branch { bone, weight } = branch;
            write_str(w, bone)?;
            write_f32_checked(w, *weight)?;
        }
    }

    write_usize(w, slots.len())?;
    for slot in slots {
        let Slot {
            name,
            mask,
            additive,
        } = slot;
        write_str(w, name)?;
        write_opt(w, mask, |w, s| write_str(w, s))?;
        w.bool(*additive);
    }

    write_usize(w, actions.len())?;
    for action in actions {
        let Action {
            name,
            slot,
            clip,
            segments,
            priority,
            fade_in,
            fade_out,
            sections,
            cancel,
            blocks,
        } = action;
        write_str(w, name)?;
        write_str(w, slot)?;
        write_str(w, clip)?;
        write_usize(w, segments.len())?;
        for segment in segments {
            let ActionSegment {
                name,
                clip,
                blend,
                cancel,
                looping,
                next,
                sections,
            } = segment;
            write_str(w, name)?;
            write_str(w, clip)?;
            write_f32_checked(w, *blend)?;
            write_usize(w, cancel.len())?;
            for &window in cancel {
                write_vec2(w, window)?;
            }
            w.bool(*looping);
            write_opt(w, next, |w, s| write_str(w, s))?;
            write_usize(w, sections.len())?;
            for section in sections {
                write_marker(w, section)?;
            }
        }
        w.i32(*priority);
        write_f32_checked(w, *fade_in)?;
        write_f32_checked(w, *fade_out)?;
        write_usize(w, sections.len())?;
        for section in sections {
            write_marker(w, section)?;
        }
        write_usize(w, cancel.len())?;
        for &window in cancel {
            write_vec2(w, window)?;
        }
        write_usize(w, blocks.len())?;
        for block in blocks {
            write_str(w, block)?;
        }
    }

    write_usize(w, sockets.len())?;
    for socket in sockets {
        let Socket {
            name,
            bone,
            translation,
            rotation,
        } = socket;
        write_str(w, name)?;
        write_str(w, bone)?;
        write_vec3(w, *translation)?;
        write_vec4(w, *rotation)?;
    }

    write_curve_bindings(w, curve_bindings)?;
    write_root_motion_blend(w, *root_motion_blend);

    Ok(())
}

fn read_graph_source(r: &mut Reader<'_>) -> Result<GraphSource> {
    let uid = read_uid(r)?;
    ensure(!uid.is_nil(), "missing animation graph UID")?;
    let skeleton = read_uid(r)?;

    let param_count = read_count(r, MAX_COLLECTION, 7, "parameters")?;
    let mut parameters = Vec::with_capacity(param_count);
    for _ in 0..param_count {
        parameters.push(Parameter {
            name: read_str(r)?,
            default: read_value(r)?,
            auto_reset: r.bool()?,
        });
    }

    let clip_count = read_count(r, MAX_COLLECTION, 51, "clips")?;
    let mut clips = Vec::with_capacity(clip_count);
    for _ in 0..clip_count {
        let name = read_str(r)?;
        let asset = read_uid(r)?;
        ensure(!asset.is_nil(), "missing clip asset UID")?;
        let start = r.f32()?;
        let end = r.f32()?;
        let speed = r.f32()?;
        let clip_flags = r.u8()?;
        ensure(clip_flags <= 3, "invalid clip flags in animation graph")?;
        let looping = (clip_flags & 1) != 0;
        let streaming = (clip_flags & 2) != 0;
        let duration = end - start;
        ensure(
            start >= 0.0 && duration.is_finite() && duration > 0.0,
            "invalid clip range in animation graph",
        )?;

        let marker_count = read_count(r, MAX_COLLECTION, 8, "clip markers")?;
        let mut markers = Vec::with_capacity(marker_count);
        for _ in 0..marker_count {
            markers.push(read_marker(r)?);
        }

        let event_count = read_count(r, MAX_COLLECTION, 11, "clip events")?;
        let mut events = Vec::with_capacity(event_count);
        for _ in 0..event_count {
            events.push(Notify {
                name: read_str(r)?,
                time: r.f32()?,
                end: read_opt(r, |r| r.f32())?,
                socket: read_opt(r, read_str)?,
                payload: read_json_value(r, 0)?,
            });
        }

        let curve_count = read_count(r, MAX_COLLECTION, 8, "clip curves")?;
        let mut curves = Vec::with_capacity(curve_count);
        for _ in 0..curve_count {
            let curve_name = read_str(r)?;
            let key_count = read_count(r, MAX_COLLECTION, 8, "curve keys")?;
            let mut keys = Vec::with_capacity(key_count);
            for _ in 0..key_count {
                keys.push(read_vec2(r)?);
            }
            curves.push(Curve {
                name: curve_name,
                keys,
            });
        }

        let motion_count = read_count(r, MAX_COLLECTION, 20, "clip motion")?;
        let mut motion = Vec::with_capacity(motion_count);
        for _ in 0..motion_count {
            motion.push(MotionKey {
                time: r.f32()?,
                translation: read_vec3(r)?,
                yaw: r.f32()?,
            });
        }

        let motion_bone = read_opt(r, read_str)?;
        let sync_group = read_opt(r, read_str)?;
        clips.push(Clip {
            name,
            asset,
            start,
            end,
            speed,
            looping,
            markers,
            events,
            curves,
            motion,
            motion_bone,
            sync_group,
            streaming,
        });
    }

    let state_count = read_count(r, MAX_COLLECTION, 9, "states")?;
    let mut states = Vec::with_capacity(state_count);
    for _ in 0..state_count {
        states.push(read_state(r)?);
    }

    let groups = read_groups(r)?;

    let pose_count = read_count(r, MAX_COLLECTION, 9, "shared poses")?;
    let mut poses = Vec::with_capacity(pose_count);
    for _ in 0..pose_count {
        poses.push(read_state(r)?);
    }

    let layout_count = read_count(r, MAX_COLLECTION, 12, "layout")?;
    let mut layout = BTreeMap::new();
    for _ in 0..layout_count {
        let k = read_str(r)?;
        let pos = read_vec2(r)?;
        ensure(
            layout.insert(k, pos).is_none(),
            "duplicate layout key in animation graph",
        )?;
    }

    let ik_count = read_count(r, MAX_COLLECTION, 37, "ik constraints")?;
    let mut ik = Vec::with_capacity(ik_count);
    for _ in 0..ik_count {
        let constraint = match r.u8()? {
            0 => IkConstraint::Aim {
                name: read_str(r)?,
                bone: read_str(r)?,
                axis: read_vec3(r)?,
                direction: read_vec3(r)?,
                weight: r.f32()?,
            },
            1 => IkConstraint::Limb {
                name: read_str(r)?,
                root: read_str(r)?,
                mid: read_str(r)?,
                tip: read_str(r)?,
                target: read_vec3(r)?,
                pole: read_vec3(r)?,
                normal: read_opt(r, read_vec3)?,
                weight: r.f32()?,
                soft_limit: r.f32()?,
                max_stretch: r.f32()?,
            },
            tag => return Err(Error(format!("invalid IK constraint tag {tag}"))),
        };
        ik.push(constraint);
    }

    let pose_graph = read_opt(r, read_pose_graph)?;
    let initial = read_str(r)?;
    let transitions = read_transitions(r)?;

    let machine_count = read_count(r, MAX_COLLECTION, 20, "extra machines")?;
    let mut machines = Vec::with_capacity(machine_count);
    for _ in 0..machine_count {
        let name = read_str(r)?;
        let initial = read_str(r)?;
        let st_count = read_count(r, MAX_COLLECTION, 9, "machine states")?;
        let mut st = Vec::with_capacity(st_count);
        for _ in 0..st_count {
            st.push(read_state(r)?);
        }
        let gr = read_groups(r)?;
        let tr = read_transitions(r)?;
        machines.push(StateMachineDef {
            name,
            initial,
            states: st,
            groups: gr,
            transitions: tr,
        });
    }

    let mask_count = read_count(r, MAX_COLLECTION, 8, "masks")?;
    let mut masks = Vec::with_capacity(mask_count);
    for _ in 0..mask_count {
        let name = read_str(r)?;
        let branch_count = read_count(r, MAX_COLLECTION, 8, "mask branches")?;
        let mut branches = Vec::with_capacity(branch_count);
        for _ in 0..branch_count {
            branches.push(Branch {
                bone: read_str(r)?,
                weight: r.f32()?,
            });
        }
        masks.push(Mask { name, branches });
    }

    let slot_count = read_count(r, MAX_COLLECTION, 6, "slots")?;
    let mut slots = Vec::with_capacity(slot_count);
    for _ in 0..slot_count {
        slots.push(Slot {
            name: read_str(r)?,
            mask: read_opt(r, read_str)?,
            additive: r.bool()?,
        });
    }

    let action_count = read_count(r, MAX_COLLECTION, 40, "actions")?;
    let mut actions = Vec::with_capacity(action_count);
    for _ in 0..action_count {
        let name = read_str(r)?;
        let slot = read_str(r)?;
        let clip = read_str(r)?;
        let segment_count = read_count(r, MAX_COLLECTION, 22, "action segments")?;
        let mut segments = Vec::with_capacity(segment_count);
        for _ in 0..segment_count {
            let seg_name = read_str(r)?;
            let seg_clip = read_str(r)?;
            let blend = r.f32()?;
            let cancel_count = read_count(r, MAX_COLLECTION, 8, "segment cancel windows")?;
            let mut seg_cancel = Vec::with_capacity(cancel_count);
            for _ in 0..cancel_count {
                seg_cancel.push(read_vec2(r)?);
            }
            let looping = r.bool()?;
            let next = read_opt(r, read_str)?;
            let sec_count = read_count(r, MAX_COLLECTION, 8, "segment sections")?;
            let mut seg_sections = Vec::with_capacity(sec_count);
            for _ in 0..sec_count {
                seg_sections.push(read_marker(r)?);
            }
            segments.push(ActionSegment {
                name: seg_name,
                clip: seg_clip,
                blend,
                cancel: seg_cancel,
                looping,
                next,
                sections: seg_sections,
            });
        }
        let priority = r.i32()?;
        let fade_in = r.f32()?;
        let fade_out = r.f32()?;
        let section_count = read_count(r, MAX_COLLECTION, 8, "action sections")?;
        let mut sections = Vec::with_capacity(section_count);
        for _ in 0..section_count {
            sections.push(read_marker(r)?);
        }
        let cancel_count = read_count(r, MAX_COLLECTION, 8, "action cancel windows")?;
        let mut cancel = Vec::with_capacity(cancel_count);
        for _ in 0..cancel_count {
            cancel.push(read_vec2(r)?);
        }
        let block_count = read_count(r, MAX_COLLECTION, 4, "action blocks")?;
        let mut blocks = Vec::with_capacity(block_count);
        for _ in 0..block_count {
            blocks.push(read_str(r)?);
        }
        actions.push(Action {
            name,
            slot,
            clip,
            segments,
            priority,
            fade_in,
            fade_out,
            sections,
            cancel,
            blocks,
        });
    }

    let socket_count = read_count(r, MAX_COLLECTION, 36, "sockets")?;
    let mut sockets = Vec::with_capacity(socket_count);
    for _ in 0..socket_count {
        sockets.push(Socket {
            name: read_str(r)?,
            bone: read_str(r)?,
            translation: read_vec3(r)?,
            rotation: read_vec4(r)?,
        });
    }

    let curve_bindings = read_curve_bindings(r)?;
    let root_motion_blend = read_root_motion_blend(r)?;

    Ok(GraphSource {
        uid,
        skeleton,
        parameters,
        clips,
        states,
        groups,
        poses,
        layout,
        ik,
        pose_graph,
        initial,
        transitions,
        machines,
        masks,
        slots,
        actions,
        sockets,
        curve_bindings,
        root_motion_blend,
    })
}

fn write_pose_plan(w: &mut Writer, plan: &Option<Vec<PoseInstruction>>) -> Result<()> {
    write_opt(w, plan, |w, instructions| {
        write_usize(w, instructions.len())?;
        for step in instructions {
            let PoseInstruction { node, op } = step;
            write_usize(w, *node)?;
            match op {
                PoseOp::Machine { machine } => {
                    w.u8(0);
                    write_usize(w, *machine)?;
                }
                PoseOp::Rest => w.u8(1),
                PoseOp::Clip {
                    clip,
                    looping,
                    sync_to_machine,
                } => {
                    w.u8(2);
                    write_usize(w, *clip)?;
                    write_opt(w, looping, |w, &v| {
                        w.bool(v);
                        Ok(())
                    })?;
                    w.bool(*sync_to_machine);
                }
                PoseOp::Slot { input, slot } => {
                    w.u8(3);
                    write_usize(w, *input)?;
                    write_usize(w, *slot)?;
                }
                PoseOp::Blend {
                    a,
                    b,
                    alpha,
                    parameter,
                    mask,
                    additive,
                    mesh_space,
                } => {
                    w.u8(4);
                    write_usize(w, *a)?;
                    write_usize(w, *b)?;
                    write_f32_checked(w, *alpha)?;
                    write_opt(w, parameter, |w, &p| write_usize(w, p))?;
                    write_opt(w, mask, |w, &m| write_usize(w, m))?;
                    w.bool(*additive);
                    w.bool(*mesh_space);
                }
                PoseOp::Ik { input, constraints } => {
                    w.u8(5);
                    write_usize(w, *input)?;
                    write_usize(w, constraints.len())?;
                    for &c in constraints {
                        write_usize(w, c)?;
                    }
                }
                PoseOp::Output { input } => {
                    w.u8(6);
                    write_usize(w, *input)?;
                }
                PoseOp::Inertial { input } => {
                    w.u8(7);
                    write_usize(w, *input)?;
                }
                PoseOp::Gait {
                    input,
                    stride_parameter,
                    yaw_parameter,
                } => {
                    w.u8(8);
                    write_usize(w, *input)?;
                    write_opt(w, stride_parameter, |w, &p| write_usize(w, p))?;
                    write_opt(w, yaw_parameter, |w, &p| write_usize(w, p))?;
                }
                PoseOp::Ground { input } => {
                    w.u8(9);
                    write_usize(w, *input)?;
                }
                PoseOp::BlendList {
                    index,
                    inputs,
                    blend_time,
                    curve,
                } => {
                    w.u8(10);
                    write_usize(w, *index)?;
                    write_usize(w, inputs.len())?;
                    for &inp in inputs {
                        write_usize(w, inp)?;
                    }
                    write_f32_checked(w, *blend_time)?;
                    write_transition_curve(w, *curve);
                }
                PoseOp::CachedPose { input } => {
                    w.u8(11);
                    write_usize(w, *input)?;
                }
                PoseOp::SubGraph {
                    graph,
                    input,
                    parameters,
                } => {
                    w.u8(12);
                    write_uid(w, *graph);
                    write_opt(w, input, |w, &inp| write_usize(w, inp))?;
                    write_usize(w, parameters.len())?;
                    for (target, src_idx) in parameters {
                        write_str(w, target)?;
                        write_usize(w, *src_idx)?;
                    }
                }
                PoseOp::AimOffset {
                    input,
                    x,
                    y,
                    pose,
                    alpha,
                    alpha_parameter,
                    mask,
                } => {
                    w.u8(13);
                    write_usize(w, *input)?;
                    write_usize(w, *x)?;
                    write_usize(w, *y)?;
                    write_pose(w, pose)?;
                    write_f32_checked(w, *alpha)?;
                    write_opt(w, alpha_parameter, |w, &p| write_usize(w, p))?;
                    write_opt(w, mask, |w, &m| write_usize(w, m))?;
                }
                PoseOp::Fabrik { input } => {
                    w.u8(14);
                    write_usize(w, *input)?;
                }
                PoseOp::Twist { input } => {
                    w.u8(15);
                    write_usize(w, *input)?;
                }
                PoseOp::ModifyBone { input } => {
                    w.u8(16);
                    write_usize(w, *input)?;
                }
                PoseOp::SpringBone { input } => {
                    w.u8(17);
                    write_usize(w, *input)?;
                }
            }
        }
        Ok(())
    })
}

fn read_pose_plan(
    r: &mut Reader<'_>,
    source: &GraphSource,
) -> Result<Option<Vec<PoseInstruction>>> {
    let has_plan = r.bool()?;
    let Some(graph) = &source.pose_graph else {
        ensure(
            !has_plan,
            "animation graph pose_plan present without source pose_graph",
        )?;
        return Ok(None);
    };
    ensure(
        has_plan,
        "animation graph missing pose_plan for source pose_graph",
    )?;
    let nodes = &graph.nodes;
    let use_cached_count = nodes
        .iter()
        .filter(|n| matches!(n.kind, PoseNodeKind::UseCachedPose { .. }))
        .count();
    let expected = nodes.len() - use_cached_count;
    let count = read_count(r, MAX_POSE_NODES, 5, "pose_plan")?;
    ensure(
        count == expected && count > 0,
        "animation graph pose_plan length does not match pose_graph nodes",
    )?;
    let total_machines = 1 + source.machines.len();
    let mut seen_nodes = vec![false; nodes.len()];
    let mut plan = Vec::with_capacity(count);
    for i in 0..count {
        let node = read_index(r, nodes.len(), "pose_plan node")?;
        ensure(!seen_nodes[node], "duplicate pose_plan node index")?;
        seen_nodes[node] = true;
        let def = &nodes[node].kind;
        let op = match r.u8()? {
            0 => {
                ensure(
                    matches!(def, PoseNodeKind::Machine { .. }),
                    "pose_plan Machine op does not match source node",
                )?;
                let machine = read_index(r, total_machines, "pose_plan machine")?;
                PoseOp::Machine { machine }
            }
            1 => {
                ensure(
                    matches!(def, PoseNodeKind::Rest),
                    "pose_plan Rest op does not match source node",
                )?;
                PoseOp::Rest
            }
            2 => {
                ensure(
                    matches!(def, PoseNodeKind::Clip { .. }),
                    "pose_plan Clip op does not match source node",
                )?;
                PoseOp::Clip {
                    clip: read_index(r, source.clips.len(), "pose_plan clip")?,
                    looping: read_opt(r, |r| r.bool())?,
                    sync_to_machine: r.bool()?,
                }
            }
            3 => {
                ensure(
                    matches!(def, PoseNodeKind::Slot { .. }),
                    "pose_plan Slot op does not match source node",
                )?;
                let input = read_index(r, i, "pose_plan slot input")?;
                let slot = read_index(r, source.slots.len(), "pose_plan slot")?;
                PoseOp::Slot { input, slot }
            }
            4 => {
                ensure(
                    matches!(def, PoseNodeKind::Blend { .. }),
                    "pose_plan Blend op does not match source node",
                )?;
                let a = read_index(r, i, "pose_plan blend input a")?;
                let b = read_index(r, i, "pose_plan blend input b")?;
                let alpha = r.f32()?;
                ensure(
                    (0.0..=1.0).contains(&alpha),
                    "pose_plan blend alpha out of range",
                )?;
                let parameter = read_opt(r, |r| {
                    let idx = read_index(r, source.parameters.len(), "pose_plan blend parameter")?;
                    ensure(
                        matches!(source.parameters[idx].default, Value::Float(_)),
                        "pose_plan blend parameter must be float",
                    )?;
                    Ok(idx)
                })?;
                let mask = read_opt(r, |r| {
                    read_index(r, source.masks.len(), "pose_plan blend mask")
                })?;
                let additive = r.bool()?;
                let mesh_space = r.bool()?;
                PoseOp::Blend {
                    a,
                    b,
                    alpha,
                    parameter,
                    mask,
                    additive,
                    mesh_space,
                }
            }
            5 => {
                ensure(
                    matches!(def, PoseNodeKind::Ik { .. }),
                    "pose_plan Ik op does not match source node",
                )?;
                let input = read_index(r, i, "pose_plan ik input")?;
                let c_count = read_count(r, MAX_COLLECTION, 4, "pose_plan ik constraints")?;
                let mut seen_ik = BTreeSet::new();
                let mut constraints = Vec::with_capacity(c_count);
                for _ in 0..c_count {
                    let idx = read_index(r, source.ik.len(), "pose_plan ik constraint")?;
                    ensure(seen_ik.insert(idx), "duplicate pose_plan ik constraint")?;
                    constraints.push(idx);
                }
                PoseOp::Ik { input, constraints }
            }
            6 => {
                ensure(
                    i + 1 == count && matches!(def, PoseNodeKind::Output { .. }),
                    "pose_plan Output op must be the final instruction",
                )?;
                PoseOp::Output {
                    input: read_index(r, i, "pose_plan output input")?,
                }
            }
            7 => {
                let PoseNodeKind::Inertial { duration, .. } = def else {
                    return Err(Error(
                        "pose_plan Inertial op does not match source node".into(),
                    ));
                };
                ensure(
                    (0.01..=1.0).contains(duration),
                    "invalid Inertial duration in pose_plan",
                )?;
                PoseOp::Inertial {
                    input: read_index(r, i, "pose_plan inertial input")?,
                }
            }
            8 => {
                ensure(
                    matches!(def, PoseNodeKind::Gait { .. }),
                    "pose_plan Gait op does not match source node",
                )?;
                let input = read_index(r, i, "pose_plan gait input")?;
                let stride_parameter = read_opt(r, |r| {
                    let idx = read_index(
                        r,
                        source.parameters.len(),
                        "pose_plan gait stride parameter",
                    )?;
                    ensure(
                        matches!(source.parameters[idx].default, Value::Float(_)),
                        "pose_plan gait stride parameter must be float",
                    )?;
                    Ok(idx)
                })?;
                let yaw_parameter = read_opt(r, |r| {
                    let idx =
                        read_index(r, source.parameters.len(), "pose_plan gait yaw parameter")?;
                    ensure(
                        matches!(source.parameters[idx].default, Value::Float(_)),
                        "pose_plan gait yaw parameter must be float",
                    )?;
                    Ok(idx)
                })?;
                PoseOp::Gait {
                    input,
                    stride_parameter,
                    yaw_parameter,
                }
            }
            9 => {
                ensure(
                    matches!(def, PoseNodeKind::Ground { .. }),
                    "pose_plan Ground op does not match source node",
                )?;
                PoseOp::Ground {
                    input: read_index(r, i, "pose_plan ground input")?,
                }
            }
            10 => {
                ensure(
                    matches!(def, PoseNodeKind::BlendList { .. }),
                    "pose_plan BlendList op does not match source node",
                )?;
                let index = read_index(r, source.parameters.len(), "pose_plan blend_list index")?;
                ensure(
                    matches!(
                        source.parameters[index].default,
                        Value::Int(_) | Value::Bool(_)
                    ),
                    "pose_plan blend_list index must be int or bool",
                )?;
                let input_count = read_count(r, MAX_COLLECTION, 4, "pose_plan blend_list inputs")?;
                ensure(input_count > 0, "pose_plan blend_list requires inputs")?;
                let mut inputs = Vec::with_capacity(input_count);
                for _ in 0..input_count {
                    inputs.push(read_index(r, i, "pose_plan blend_list input")?);
                }
                let blend_time = r.f32()?;
                ensure(
                    blend_time >= 0.0,
                    "pose_plan blend_list blend_time negative",
                )?;
                let curve = read_transition_curve(r)?;
                PoseOp::BlendList {
                    index,
                    inputs,
                    blend_time,
                    curve,
                }
            }
            11 => {
                ensure(
                    matches!(def, PoseNodeKind::CachedPose { .. }),
                    "pose_plan CachedPose op does not match source node",
                )?;
                PoseOp::CachedPose {
                    input: read_index(r, i, "pose_plan cached_pose input")?,
                }
            }
            12 => {
                ensure(
                    matches!(def, PoseNodeKind::SubGraph { .. }),
                    "pose_plan SubGraph op does not match source node",
                )?;
                let graph = read_uid(r)?;
                ensure(
                    !graph.is_nil() && graph != source.uid,
                    "invalid SubGraph UID in pose_plan",
                )?;
                let input = read_opt(r, |r| read_index(r, i, "pose_plan subgraph input"))?;
                let param_count = read_count(r, MAX_COLLECTION, 8, "pose_plan subgraph params")?;
                let mut parameters = Vec::with_capacity(param_count);
                let mut targets = BTreeSet::new();
                for _ in 0..param_count {
                    let target = read_str(r)?;
                    ensure(
                        !target.trim().is_empty() && targets.insert(target.clone()),
                        "invalid or duplicate subgraph parameter mapping",
                    )?;
                    let src_idx = read_index(
                        r,
                        source.parameters.len(),
                        "pose_plan subgraph source param",
                    )?;
                    parameters.push((target, src_idx));
                }
                PoseOp::SubGraph {
                    graph,
                    input,
                    parameters,
                }
            }
            13 => {
                ensure(
                    matches!(def, PoseNodeKind::AimOffset { .. }),
                    "pose_plan AimOffset op does not match source node",
                )?;
                let input = read_index(r, i, "pose_plan aim_offset input")?;
                let x = read_index(r, source.parameters.len(), "pose_plan aim_offset x")?;
                let y = read_index(r, source.parameters.len(), "pose_plan aim_offset y")?;
                let pose = read_pose(r, source, false, 0)?;
                ensure(
                    matches!(pose, Pose::Plane { x: px, y: py, .. } if px == x && py == y),
                    "pose_plan aim_offset requires matching Plane pose",
                )?;
                let alpha = r.f32()?;
                ensure(
                    (0.0..=1.0).contains(&alpha),
                    "pose_plan aim_offset alpha out of range",
                )?;
                let alpha_parameter = read_opt(r, |r| {
                    let idx = read_index(
                        r,
                        source.parameters.len(),
                        "pose_plan aim_offset alpha param",
                    )?;
                    ensure(
                        matches!(source.parameters[idx].default, Value::Float(_)),
                        "pose_plan aim_offset alpha param must be float",
                    )?;
                    Ok(idx)
                })?;
                let mask = read_opt(r, |r| {
                    read_index(r, source.masks.len(), "pose_plan aim_offset mask")
                })?;
                PoseOp::AimOffset {
                    input,
                    x,
                    y,
                    pose,
                    alpha,
                    alpha_parameter,
                    mask,
                }
            }
            14 => {
                ensure(
                    matches!(def, PoseNodeKind::Fabrik { .. }),
                    "pose_plan Fabrik op does not match source node",
                )?;
                PoseOp::Fabrik {
                    input: read_index(r, i, "pose_plan fabrik input")?,
                }
            }
            15 => {
                ensure(
                    matches!(def, PoseNodeKind::Twist { .. }),
                    "pose_plan Twist op does not match source node",
                )?;
                PoseOp::Twist {
                    input: read_index(r, i, "pose_plan twist input")?,
                }
            }
            16 => {
                ensure(
                    matches!(def, PoseNodeKind::ModifyBone { .. }),
                    "pose_plan ModifyBone op does not match source node",
                )?;
                PoseOp::ModifyBone {
                    input: read_index(r, i, "pose_plan modify_bone input")?,
                }
            }
            17 => {
                ensure(
                    matches!(def, PoseNodeKind::SpringBone { .. }),
                    "pose_plan SpringBone op does not match source node",
                )?;
                PoseOp::SpringBone {
                    input: read_index(r, i, "pose_plan spring_bone input")?,
                }
            }
            tag => return Err(Error(format!("invalid pose_plan op tag {tag}"))),
        };
        plan.push(PoseInstruction { node, op });
    }
    ensure(
        matches!(plan.last().map(|s| &s.op), Some(PoseOp::Output { .. })),
        "pose_plan must end with an Output op",
    )?;
    Ok(Some(plan))
}

fn write_points(w: &mut Writer, points: &[Point]) -> Result<()> {
    write_usize(w, points.len())?;
    for point in points {
        let Point { clip, position } = *point;
        write_usize(w, clip)?;
        write_f64_checked(w, position[0])?;
        write_f64_checked(w, position[1])?;
    }
    Ok(())
}

fn read_points(r: &mut Reader<'_>, min_len: usize, clip_count: usize) -> Result<Vec<Point>> {
    let count = read_count(r, MAX_COLLECTION, 20, "blend points")?;
    ensure(count >= min_len, "insufficient blend points in pose")?;
    let mut points = Vec::with_capacity(count);
    for _ in 0..count {
        points.push(Point {
            clip: read_index(r, clip_count, "blend point clip")?,
            position: [r.f64()?, r.f64()?],
        });
    }
    Ok(points)
}

fn write_pose(w: &mut Writer, pose: &Pose) -> Result<()> {
    match pose {
        Pose::Shared(index) => {
            w.u8(0);
            write_usize(w, *index)
        }
        Pose::Clip(clip) => {
            w.u8(1);
            write_usize(w, *clip)
        }
        Pose::Select {
            parameter,
            off,
            on,
            blend,
        } => {
            w.u8(2);
            write_usize(w, *parameter)?;
            write_usize(w, *off)?;
            write_usize(w, *on)?;
            write_f32_checked(w, *blend)
        }
        Pose::Line { x, points } => {
            w.u8(3);
            write_usize(w, *x)?;
            write_points(w, points)
        }
        Pose::Plane {
            x,
            y,
            points,
            triangles,
            hull,
        } => {
            w.u8(4);
            write_usize(w, *x)?;
            write_usize(w, *y)?;
            write_points(w, points)?;
            write_usize(w, triangles.len())?;
            for &[a, b, c] in triangles {
                write_usize(w, a)?;
                write_usize(w, b)?;
                write_usize(w, c)?;
            }
            write_usize(w, hull.len())?;
            for &[a, b] in hull {
                write_usize(w, a)?;
                write_usize(w, b)?;
            }
            Ok(())
        }
    }
}

fn read_pose(
    r: &mut Reader<'_>,
    source: &GraphSource,
    allow_shared: bool,
    shared_count: usize,
) -> Result<Pose> {
    let clip_count = source.clips.len();
    let param_count = source.parameters.len();
    match r.u8()? {
        0 => {
            ensure(allow_shared, "nested shared pose is not allowed")?;
            Ok(Pose::Shared(read_index(r, shared_count, "shared pose")?))
        }
        1 => Ok(Pose::Clip(read_index(r, clip_count, "pose clip")?)),
        2 => {
            let parameter = read_index(r, param_count, "select parameter")?;
            ensure(
                matches!(source.parameters[parameter].default, Value::Bool(_)),
                "select parameter must be a bool",
            )?;
            let off = read_index(r, clip_count, "select off clip")?;
            let on = read_index(r, clip_count, "select on clip")?;
            let blend = r.f32()?;
            ensure(blend >= 0.0, "negative select blend duration")?;
            Ok(Pose::Select {
                parameter,
                off,
                on,
                blend,
            })
        }
        3 => {
            let x = read_index(r, param_count, "1D blend axis")?;
            ensure(
                matches!(source.parameters[x].default, Value::Float(_)),
                "1D blend axis must be a float",
            )?;
            let points = read_points(r, 2, clip_count)?;
            Ok(Pose::Line { x, points })
        }
        4 => {
            let x = read_index(r, param_count, "2D blend x axis")?;
            let y = read_index(r, param_count, "2D blend y axis")?;
            ensure(x != y, "2D blend axes must be distinct")?;
            ensure(
                matches!(source.parameters[x].default, Value::Float(_))
                    && matches!(source.parameters[y].default, Value::Float(_)),
                "2D blend axes must be floats",
            )?;
            let points = read_points(r, 3, clip_count)?;
            let tri_count = read_count(r, MAX_COLLECTION, 12, "2D blend triangles")?;
            ensure(tri_count >= 1, "2D blend needs at least one triangle")?;
            let mut triangles = Vec::with_capacity(tri_count);
            for _ in 0..tri_count {
                triangles.push([
                    read_index(r, points.len(), "triangle vertex 0")?,
                    read_index(r, points.len(), "triangle vertex 1")?,
                    read_index(r, points.len(), "triangle vertex 2")?,
                ]);
            }
            let hull_count = read_count(r, MAX_COLLECTION, 8, "2D blend hull")?;
            ensure(hull_count >= 1, "2D blend needs at least one hull edge")?;
            let mut hull = Vec::with_capacity(hull_count);
            for _ in 0..hull_count {
                hull.push([
                    read_index(r, points.len(), "hull vertex 0")?,
                    read_index(r, points.len(), "hull vertex 1")?,
                ]);
            }
            Ok(Pose::Plane {
                x,
                y,
                points,
                triangles,
                hull,
            })
        }
        tag => Err(Error(format!("invalid compiled pose tag {tag}"))),
    }
}

fn write_exits(w: &mut Writer, exits: &[Exit]) -> Result<()> {
    write_usize(w, exits.len())?;
    for exit in exits {
        let Exit {
            target,
            duration,
            phase,
            conditions,
            expr,
            interrupt,
            curve,
            sync_group,
        } = exit;
        write_usize(w, *target)?;
        write_f32_checked(w, *duration)?;
        write_f32_checked(w, *phase)?;
        write_usize(w, conditions.len())?;
        for pred in conditions {
            let Predicate { input, op, value } = pred;
            write_usize(w, *input)?;
            write_op(w, *op);
            write_value(w, *value)?;
        }
        write_opt(w, expr, |w, e| write_compiled_expr(w, e, 0))?;
        w.bool(*interrupt);
        write_transition_curve(w, *curve);
        write_opt(w, sync_group, |w, s| write_str(w, s))?;
    }
    Ok(())
}

fn read_exits(r: &mut Reader<'_>, source: &GraphSource, state_count: usize) -> Result<Vec<Exit>> {
    let count = read_count(r, MAX_COLLECTION, 20, "exits")?;
    let mut exits = Vec::with_capacity(count);
    for _ in 0..count {
        let target = read_index(r, state_count, "exit target")?;
        let duration = r.f32()?;
        ensure(duration >= 0.0, "negative exit duration")?;
        let phase = r.f32()?;
        ensure((0.0..=1.0).contains(&phase), "exit phase out of range")?;
        let cond_count = read_count(r, MAX_COLLECTION, 7, "exit conditions")?;
        let mut conditions = Vec::with_capacity(cond_count);
        for _ in 0..cond_count {
            let input = read_index(r, source.parameters.len(), "predicate parameter")?;
            let op = read_op(r)?;
            let value = read_value(r)?;
            ensure(
                discriminant(&value) == discriminant(&source.parameters[input].default),
                "predicate value type mismatch",
            )?;
            if matches!(value, Value::Bool(_) | Value::Trigger(_)) {
                ensure(
                    matches!(op, Op::Eq | Op::Ne),
                    "bool/trigger predicate only supports eq and ne",
                )?;
            }
            conditions.push(Predicate { input, op, value });
        }
        let expr = read_opt(r, |r| read_compiled_expr(r, source, 0))?;
        let interrupt = r.bool()?;
        let curve = read_transition_curve(r)?;
        let sync_group = read_opt(r, read_str)?;
        exits.push(Exit {
            target,
            duration,
            phase,
            conditions,
            expr,
            interrupt,
            curve,
            sync_group,
        });
    }
    Ok(exits)
}

fn write_state_plans(w: &mut Writer, states: &[StatePlan]) -> Result<()> {
    write_usize(w, states.len())?;
    for state in states {
        let StatePlan {
            pose,
            exits,
            groups,
        } = state;
        write_pose(w, pose)?;
        write_exits(w, exits)?;
        write_usize(w, groups.len())?;
        for &group in groups {
            write_usize(w, group)?;
        }
    }
    Ok(())
}

fn read_state_plans(
    r: &mut Reader<'_>,
    source: &GraphSource,
    expected_states: usize,
    group_count_bound: usize,
    shared_pose_count: usize,
) -> Result<Vec<StatePlan>> {
    let state_count = read_count(r, MAX_COLLECTION, 13, "state plans")?;
    ensure(
        state_count == expected_states,
        "state plan count does not match source states",
    )?;
    let mut states = Vec::with_capacity(state_count);
    for _ in 0..state_count {
        let pose = read_pose(r, source, true, shared_pose_count)?;
        let exits = read_exits(r, source, expected_states)?;
        let group_count = read_count(r, MAX_COLLECTION, 4, "state groups")?;
        let mut groups = Vec::with_capacity(group_count);
        for _ in 0..group_count {
            groups.push(read_index(r, group_count_bound, "state group")?);
        }
        states.push(StatePlan {
            pose,
            exits,
            groups,
        });
    }
    Ok(states)
}

impl Program {
    /// Encodes the compiled animation graph program into the compact `FLXAGR02`
    /// little-endian binary format with version header and 64-bit payload checksum.
    pub fn encode_binary(&self) -> Result<Vec<u8>> {
        let Self {
            source,
            actions,
            pose_plan,
            parameters,
            initial,
            states,
            marker_origins,
            poses,
            group_exits,
            global_exits,
            extra_machines,
            machine_names,
        } = self;

        let mut payload = Writer::default();
        write_graph_source(&mut payload, source)?;
        actions.encode_binary(&mut payload)?;
        write_pose_plan(&mut payload, pose_plan)?;

        write_usize(&mut payload, parameters.len())?;
        for (name, &index) in parameters {
            write_str(&mut payload, name)?;
            write_usize(&mut payload, index)?;
        }
        write_usize(&mut payload, *initial)?;

        write_usize(&mut payload, poses.len())?;
        for pose in poses {
            write_pose(&mut payload, pose)?;
        }

        write_state_plans(&mut payload, states)?;

        write_usize(&mut payload, marker_origins.len())?;
        for &origin in marker_origins {
            write_usize(&mut payload, origin)?;
        }

        write_usize(&mut payload, group_exits.len())?;
        for exits in group_exits {
            write_exits(&mut payload, exits)?;
        }

        write_exits(&mut payload, global_exits)?;

        write_usize(&mut payload, extra_machines.len())?;
        for machine in extra_machines {
            let CompiledMachine {
                initial,
                states,
                group_exits,
                global_exits,
            } = machine;
            write_usize(&mut payload, *initial)?;
            write_state_plans(&mut payload, states)?;
            write_usize(&mut payload, group_exits.len())?;
            for exits in group_exits {
                write_exits(&mut payload, exits)?;
            }
            write_exits(&mut payload, global_exits)?;
        }

        write_usize(&mut payload, machine_names.len())?;
        for (name, &index) in machine_names {
            write_str(&mut payload, name)?;
            write_usize(&mut payload, index)?;
        }

        let checksum = payload_checksum(&payload.0);
        let mut out = Writer(Vec::with_capacity(HEADER_LEN + payload.0.len()));
        out.bytes(ANIMATION_GRAPH_MAGIC);
        out.u32(ANIMATION_GRAPH_PLAN_VERSION);
        out.u64(checksum);
        out.bytes(&payload.0);
        ensure(
            out.0.len() as u64 <= MAX_COOKED_ENTRY,
            "animation graph exceeds cooked asset size limit",
        )?;
        Ok(out.0)
    }

    /// Decodes a `FLXAGR02` binary payload directly into a runtime `Program`
    /// without invoking `Program::compile` or `serde_json`.
    pub fn decode_binary(bytes: &[u8]) -> Result<Self> {
        ensure(
            bytes.len() as u64 <= MAX_COOKED_ENTRY,
            "animation graph exceeds size limit",
        )?;
        let mut header = Reader::new(bytes);
        ensure(
            header.bytes(8)? == ANIMATION_GRAPH_MAGIC,
            "invalid animation graph signature",
        )?;
        let version = header.u32()?;
        ensure(
            version == ANIMATION_GRAPH_PLAN_VERSION,
            &format!("unsupported animation graph plan version {version}"),
        )?;
        let expected_checksum = header.u64()?;
        let payload = &bytes[HEADER_LEN..];
        let actual_checksum = payload_checksum(payload);
        ensure(
            actual_checksum == expected_checksum,
            "animation graph payload checksum mismatch",
        )?;

        let mut r = Reader::new(payload);
        let source = read_graph_source(&mut r)?;
        let actions = ActionPlan::decode_binary(&mut r, &source)?;
        let pose_plan = read_pose_plan(&mut r, &source)?;

        let param_count = read_count(&mut r, MAX_COLLECTION, 8, "parameter map")?;
        ensure(
            param_count == source.parameters.len(),
            "parameter map length does not match source parameters",
        )?;
        let mut parameters = BTreeMap::new();
        for _ in 0..param_count {
            let name = read_str(&mut r)?;
            let index = read_index(&mut r, source.parameters.len(), "parameter")?;
            ensure(
                source.parameters[index].name == name,
                "parameter map entry does not match source parameter",
            )?;
            ensure(
                parameters.insert(name, index).is_none(),
                "duplicate parameter name in compiled table",
            )?;
        }

        ensure(!source.states.is_empty(), "animation graph has no states")?;
        let initial = read_index(&mut r, source.states.len(), "initial state")?;

        let pose_count = read_count(&mut r, MAX_COLLECTION, 5, "compiled poses")?;
        let mut poses = Vec::with_capacity(pose_count);
        for _ in 0..pose_count {
            poses.push(read_pose(&mut r, &source, false, 0)?);
        }

        let states = read_state_plans(
            &mut r,
            &source,
            source.states.len(),
            source.groups.len(),
            poses.len(),
        )?;

        let origin_count = read_count(&mut r, MAX_COLLECTION, 4, "marker origins")?;
        ensure(
            origin_count == source.clips.len(),
            "marker origins count does not match source clips",
        )?;
        let mut marker_origins = Vec::with_capacity(origin_count);
        for clip in &source.clips {
            let origin = read_usize(&mut r)?;
            if clip.markers.is_empty() {
                ensure(origin == 0, "non-zero marker origin for unmarked clip")?;
            } else {
                ensure(
                    origin < clip.markers.len(),
                    "marker origin out of clip marker bounds",
                )?;
            }
            marker_origins.push(origin);
        }

        let group_exit_count = read_count(&mut r, MAX_COLLECTION, 4, "group exits")?;
        ensure(
            group_exit_count == source.groups.len(),
            "group exits count does not match source groups",
        )?;
        let mut group_exits = Vec::with_capacity(group_exit_count);
        for _ in 0..group_exit_count {
            group_exits.push(read_exits(&mut r, &source, source.states.len())?);
        }

        let global_exits = read_exits(&mut r, &source, source.states.len())?;

        let extra_count = read_count(&mut r, MAX_COLLECTION, 16, "extra compiled machines")?;
        ensure(
            extra_count == source.machines.len(),
            "extra compiled machines count does not match source machines",
        )?;
        let mut extra_machines = Vec::with_capacity(extra_count);
        for src_machine in &source.machines {
            ensure(
                !src_machine.states.is_empty(),
                "extra machine has no states",
            )?;
            let m_initial = read_index(&mut r, src_machine.states.len(), "extra machine initial")?;
            let m_states = read_state_plans(
                &mut r,
                &source,
                src_machine.states.len(),
                src_machine.groups.len(),
                poses.len(),
            )?;
            let m_ge_count = read_count(&mut r, MAX_COLLECTION, 4, "extra machine group exits")?;
            ensure(
                m_ge_count == src_machine.groups.len(),
                "extra machine group exits count mismatch",
            )?;
            let mut m_group_exits = Vec::with_capacity(m_ge_count);
            for _ in 0..m_ge_count {
                m_group_exits.push(read_exits(&mut r, &source, src_machine.states.len())?);
            }
            let m_global_exits = read_exits(&mut r, &source, src_machine.states.len())?;
            extra_machines.push(CompiledMachine {
                initial: m_initial,
                states: m_states,
                group_exits: m_group_exits,
                global_exits: m_global_exits,
            });
        }

        let machine_name_count = read_count(&mut r, MAX_COLLECTION, 8, "machine names")?;
        ensure(
            machine_name_count == source.machines.len(),
            "machine name map count does not match source machines",
        )?;
        let mut machine_names = BTreeMap::new();
        for _ in 0..machine_name_count {
            let name = read_str(&mut r)?;
            let index = read_usize(&mut r)?;
            ensure(
                index >= 1 && index <= source.machines.len(),
                "machine name index out of bounds",
            )?;
            ensure(
                source.machines[index - 1].name == name,
                "machine name map entry does not match source machine",
            )?;
            ensure(
                machine_names.insert(name, index).is_none(),
                "duplicate machine name in compiled table",
            )?;
        }

        r.done()?;

        Ok(Self {
            source,
            actions,
            pose_plan,
            parameters,
            initial,
            states,
            marker_origins,
            poses,
            group_exits,
            global_exits,
            extra_machines,
            machine_names,
        })
    }

    /// Recompiles `self.source` and verifies that every compiled table matches
    /// this program. Intended for development tools and test verification rather
    /// than runtime loading.
    pub fn verify_compiled(&self) -> Result<()> {
        let compiled = Self::compile(self.source.clone())?;
        ensure(
            *self == compiled,
            "animation graph compiled execution plan does not match its source",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn full_featured_source() -> GraphSource {
        let clip_a = AssetUid::deterministic("test", "clip_a");
        let clip_b = AssetUid::deterministic("test", "clip_b");
        let clip_c = AssetUid::deterministic("test", "clip_c");
        let legs = json!([
            {"thigh":"LeftThigh","shin":"LeftShin","ankle":"LeftAnkle","pole":[-1.0,0.0,1.0],"sole_height":0.08},
            {"thigh":"RightThigh","shin":"RightShin","ankle":"RightAnkle","pole":[1.0,0.0,1.0],"sole_height":0.08}
        ]);
        serde_json::from_value(json!({
            "uid": AssetUid::deterministic("test", "full_graph"),
            "skeleton": AssetUid::deterministic("test", "hero_rig"),
            "parameters": [
                {"name":"speed", "default":{"float":0.0}},
                {"name":"strafe", "default":{"float":0.0}},
                {"name":"grounded", "default":{"bool":true}},
                {"name":"stance", "default":{"int":1}},
                {"name":"attack", "default":{"trigger":false}}
            ],
            "clips": [
                {
                    "name":"idle", "asset":clip_a, "start":0.0, "end":1.0, "speed":1.0, "looping":true,
                    "markers":[{"name":"L","time":0.2},{"name":"R","time":0.7}],
                    "events":[
                        {
                            "name":"step", "time":0.2, "socket":"hand",
                            "payload":{
                                "null":null, "flag":true, "pos":42, "neg":-7, "pi":3.125,
                                "label":"left", "arr":[1, -2, 0.5, "ok", false, null],
                                "nested":{"k":"v"}
                            }
                        },
                        {"name":"window", "time":0.3, "end":0.8, "payload":null}
                    ],
                    "curves":[{"name":"weight","keys":[[0.0,0.0],[0.5,1.0],[1.0,0.0]]}],
                    "motion":[{"time":0.0,"translation":[0.0,0.0,0.0],"yaw":0.0},
                              {"time":1.0,"translation":[0.0,0.0,1.5],"yaw":0.25}],
                    "motion_bone":"Root/Hips"
                },
                {
                    "name":"walk", "asset":clip_b, "start":0.25, "end":1.25, "speed":1.0, "looping":true,
                    "markers":[{"name":"R","time":0.1},{"name":"L","time":0.6}]
                },
                {
                    "name":"slash", "asset":clip_c, "start":0.0, "end":0.75, "speed":1.25, "looping":false
                }
            ],
            "states": [
                {"name":"Idle", "pose":{"kind":"reference","name":"IdleAlias"}},
                {"name":"Toggle", "pose":{"kind":"select","parameter":"grounded","off":"slash","on":"idle"}},
                {"name":"Line", "pose":{"kind":"blend1d","x":"speed","samples":[
                    {"x":0.0,"clip":"idle"},{"x":2.0,"clip":"walk"}
                ]}},
                {"name":"Plane", "pose":{"kind":"blend2d","x":"speed","y":"strafe","samples":[
                    {"x":0.0,"y":0.0,"clip":"idle"},
                    {"x":2.0,"y":0.0,"clip":"walk"},
                    {"x":0.0,"y":2.0,"clip":"walk"},
                    {"x":2.0,"y":1.0,"clip":"idle"}
                ]}}
            ],
            "groups": [
                {"name":"RootGroup", "initial":"Locomotion", "members":["Locomotion","Toggle"]},
                {"name":"Locomotion", "initial":"Idle", "members":["Idle","Line","Plane"]}
            ],
            "poses": [
                {"name":"BaseIdle", "pose":{"kind":"clip","clip":"idle"}},
                {"name":"IdleAlias", "pose":{"kind":"reference","name":"BaseIdle"}}
            ],
            "layout": {"Idle":[0.0,0.0], "Plane":[300.0,120.0]},
            "ik": [
                {"kind":"aim","name":"Look","bone":"Root/Head","axis":[0.0,0.0,1.0],"direction":[1.0,0.0,0.0],"weight":0.8},
                {"kind":"limb","name":"LeftArm","root":"Root/Shoulder","mid":"Root/Elbow","tip":"Root/Hand",
                 "target":[0.5,1.0,0.2],"pole":[0.0,0.0,-1.0],"normal":[0.0,1.0,0.0],"weight":0.9}
            ],
            "pose_graph": {"nodes":[
                {"id":"out","position":[1500.0,0.0],"kind":"output","input":"ground"},
                {"id":"machine","position":[0.0,0.0],"kind":"machine"},
                {"id":"rest","position":[0.0,200.0],"kind":"rest"},
                {"id":"extra","position":[0.0,400.0],"kind":"clip","clip":"walk"},
                {"id":"upper","position":[250.0,0.0],"kind":"slot","input":"machine","slot":"Upper"},
                {"id":"mix_a","position":[500.0,100.0],"kind":"blend","a":"rest","b":"extra","alpha":0.4,"additive":true},
                {"id":"mix_b","position":[750.0,0.0],"kind":"blend","a":"upper","b":"mix_a","alpha":0.25,"parameter":"speed","mask":"UpperBody","additive":false},
                {"id":"smooth","position":[1000.0,0.0],"kind":"inertial","input":"mix_b","duration":0.18},
                {"id":"ik","position":[1125.0,0.0],"kind":"ik","input":"smooth"},
                {"id":"gait","position":[1250.0,0.0],"kind":"gait","input":"ik","pelvis":"Root/Hips","spine":"Root/Spine","legs":legs,"stride":1.1,"yaw":0.2,"stride_parameter":"speed","yaw_parameter":"strafe"},
                {"id":"ground","position":[1375.0,0.0],"kind":"ground","input":"gait","pelvis":"Root/Hips","legs":legs,"plant":0.04,"release":0.1,"max_distance":0.5,"max_pelvis":0.2}
            ]},
            "initial": "RootGroup",
            "transitions": [
                {"from":"Idle","to":"Line","duration":0.2,"interrupt":true,"conditions":[
                    {"parameter":"speed","op":"gt","value":{"float":0.1}},
                    {"parameter":"stance","op":"ge","value":{"int":1}}
                ]},
                {"from":"Line","to":"Plane","duration":0.15,"exit_phase":0.5,"conditions":[
                    {"parameter":"strafe","op":"ne","value":{"float":0.0}},
                    {"parameter":"stance","op":"le","value":{"int":2}}
                ]},
                {"from":"Locomotion","to":"Toggle","duration":0.1,"conditions":[
                    {"parameter":"grounded","op":"eq","value":{"bool":false}},
                    {"parameter":"stance","op":"lt","value":{"int":9}}
                ]},
                {"from":"*","to":"Idle","duration":0.05,"conditions":[
                    {"parameter":"attack","op":"eq","value":{"trigger":true}}
                ]}
            ],
            "masks": [{"name":"UpperBody","branches":[{"bone":"Root/Spine","weight":0.75}]}],
            "slots": [
                {"name":"Upper","mask":"UpperBody","additive":false},
                {"name":"Additive","mask":null,"additive":true}
            ],
            "actions": [
                {
                    "name":"Combo","slot":"Upper","clip":"idle","priority":5,"fade_in":0.1,"fade_out":0.2,
                    "sections":[{"name":"startup","time":0.0},{"name":"active","time":0.3}],
                    "cancel":[[0.4,0.8]],
                    "blocks":["Additive"],
                    "segments":[{"name":"followup","clip":"slash","blend":0.05,"cancel":[[0.1,0.5]]}]
                }
            ],
            "sockets": [{"name":"hand","bone":"Root/Hand","translation":[0.1,0.2,0.3],"rotation":[0.0,0.0,0.0,1.0]}]
        }))
        .unwrap()
    }

    fn rewrite_checksum(bytes: &mut [u8]) {
        let checksum = payload_checksum(&bytes[HEADER_LEN..]);
        bytes[12..20].copy_from_slice(&checksum.to_le_bytes());
    }

    #[test]
    fn flxagr02_round_trips_all_program_features_and_verifies_compiled() {
        let program = Program::compile(full_featured_source()).unwrap();
        let bytes = program.encode_binary().unwrap();
        assert_eq!(&bytes[..8], ANIMATION_GRAPH_MAGIC);
        assert_eq!(
            u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            ANIMATION_GRAPH_PLAN_VERSION
        );
        assert_eq!(
            u64::from_le_bytes(bytes[12..20].try_into().unwrap()),
            payload_checksum(&bytes[HEADER_LEN..])
        );
        // Binary form should be more compact than pretty/compact JSON of Program.
        let json_len = serde_json::to_vec(&program).unwrap().len();
        assert!(
            bytes.len() < json_len,
            "expected binary ({}) < json ({json_len})",
            bytes.len()
        );

        let decoded = Program::decode_binary(&bytes).unwrap();
        assert_eq!(decoded, program);
        decoded.verify_compiled().unwrap();
        assert_eq!(decoded.encode_binary().unwrap(), bytes);
    }

    #[test]
    fn decode_binary_performs_zero_recompilation_and_verify_compiled_detects_drift() {
        let mut program = Program::compile(full_featured_source()).unwrap();
        let plane_index = program
            .source
            .states
            .iter()
            .position(|s| s.name == "Plane")
            .unwrap();
        let Pose::Plane { triangles, .. } = &mut program.states[plane_index].pose else {
            panic!("expected Plane pose");
        };
        assert!(triangles.len() >= 2);
        triangles.swap(0, 1);

        let bytes = program.encode_binary().unwrap();
        let decoded = Program::decode_binary(&bytes).unwrap();
        // Decoded triangles match the serialized order directly without recompiling.
        assert_eq!(decoded, program);
        // Explicit verification detects the divergence from Program::compile.
        assert!(decoded.verify_compiled().is_err());
    }

    #[test]
    fn decode_binary_rejects_bad_header_checksum_truncation_and_trailing_bytes() {
        let program = Program::compile(full_featured_source()).unwrap();
        let valid = program.encode_binary().unwrap();

        // Wrong magic (including legacy FLXAGR01)
        for bad_magic in [b"FLXAGR01", b"NOTVALID"] {
            let mut bad = valid.clone();
            bad[..8].copy_from_slice(bad_magic);
            assert!(Program::decode_binary(&bad).is_err());
        }

        // Wrong versions
        for version in [
            0_u32,
            1,
            2,
            3,
            4,
            5,
            ANIMATION_GRAPH_PLAN_VERSION + 1,
            u32::MAX,
        ] {
            let mut bad = valid.clone();
            bad[8..12].copy_from_slice(&version.to_le_bytes());
            assert!(Program::decode_binary(&bad).is_err(), "version {version}");
        }

        // Single-bit checksum tamper
        for idx in [
            HEADER_LEN,
            HEADER_LEN + 17,
            valid.len() / 2,
            valid.len() - 1,
        ] {
            let mut tampered = valid.clone();
            tampered[idx] ^= 0x01;
            let err = Program::decode_binary(&tampered).unwrap_err();
            assert!(err.0.contains("checksum"), "{err}");
        }

        // Truncated header and payload
        for len in [0, 7, 8, 12, 19, 20, valid.len() - 1] {
            assert!(Program::decode_binary(&valid[..len]).is_err(), "len {len}");
        }

        // Trailing bytes (both with stale and recomputed checksum)
        let mut trailing = valid.clone();
        trailing.push(0);
        assert!(Program::decode_binary(&trailing).is_err());
        rewrite_checksum(&mut trailing);
        let err = Program::decode_binary(&trailing).unwrap_err();
        assert!(err.0.contains("trailing"), "{err}");
    }

    #[test]
    fn decode_binary_rejects_forged_indices_even_with_valid_checksum() {
        let base = Program::compile(full_featured_source()).unwrap();

        type MutateProgram = fn(&mut Program);
        let cases: &[(&str, MutateProgram)] = &[
            ("initial out of bounds", |p| p.initial = 999),
            ("shared pose out of bounds", |p| {
                p.states[0].pose = Pose::Shared(999);
            }),
            ("nested shared pose", |p| {
                p.poses[0] = Pose::Shared(0);
            }),
            ("clip index out of bounds", |p| {
                p.poses[0] = Pose::Clip(999);
            }),
            ("state group out of bounds", |p| {
                p.states[0].groups.push(999);
            }),
            ("exit target out of bounds", |p| {
                p.states[0].exits[0].target = 999;
            }),
            ("exit negative duration", |p| {
                p.states[0].exits[0].duration = -0.1;
            }),
            ("predicate parameter out of bounds", |p| {
                p.states[0].exits[0].conditions[0].input = 999;
            }),
            ("predicate type mismatch", |p| {
                p.states[0].exits[0].conditions[0].value = Value::Bool(true);
            }),
            ("marker origin out of bounds", |p| {
                p.marker_origins[0] = 999;
            }),
            ("pose_plan missing for pose_graph", |p| {
                p.pose_plan = None;
            }),
            ("pose_plan forward input reference", |p| {
                let plan = p.pose_plan.as_mut().unwrap();
                let last = plan.len() - 1;
                plan[last].op = PoseOp::Output { input: last };
            }),
            ("pose_plan node out of bounds", |p| {
                p.pose_plan.as_mut().unwrap()[0].node = 999;
            }),
            ("plane triangle vertex out of bounds", |p| {
                if let Pose::Plane { triangles, .. } = &mut p.states[3].pose {
                    triangles[0][0] = 999;
                }
            }),
            ("parameter map index out of bounds", |p| {
                *p.parameters.get_mut("speed").unwrap() = 999;
            }),
        ];

        for &(label, mutate) in cases {
            let mut forged = base.clone();
            mutate(&mut forged);
            let bytes = forged.encode_binary().unwrap();
            assert!(Program::decode_binary(&bytes).is_err(), "{label}");
        }
    }

    #[test]
    fn legacy_without_pose_graph_round_trips_cleanly() {
        let mut source = full_featured_source();
        source.pose_graph = None;
        let program = Program::compile(source).unwrap();
        assert!(program.pose_plan.is_none());
        let bytes = program.encode_binary().unwrap();
        let decoded = Program::decode_binary(&bytes).unwrap();
        assert_eq!(decoded, program);
        decoded.verify_compiled().unwrap();
    }

    #[test]
    fn flxagr02_v6_round_trips_all_track2_v2_features_and_rejects_forged_v2_indices() {
        let clip_a = AssetUid::deterministic("v6", "clip_a");
        let clip_b = AssetUid::deterministic("v6", "clip_b");
        let clip_c = AssetUid::deterministic("v6", "clip_c");
        let sub_uid = AssetUid::deterministic("v6", "weapon_subgraph");
        let legs = json!([
            {"thigh":"FL_Thigh","shin":"FL_Shin","ankle":"FL_Ankle","pole":[0.0,0.0,1.0],"sole_height":0.05},
            {"thigh":"FR_Thigh","shin":"FR_Shin","ankle":"FR_Ankle","pole":[0.0,0.0,1.0],"sole_height":0.05},
            {"thigh":"BL_Thigh","shin":"BL_Shin","ankle":"BL_Ankle","pole":[0.0,0.0,1.0],"sole_height":0.05},
            {"thigh":"BR_Thigh","shin":"BR_Shin","ankle":"BR_Ankle","pole":[0.0,0.0,1.0],"sole_height":0.05}
        ]);
        let pose_nodes = json!([
            {"id":"m0","position":[0,0],"kind":"machine"},
            {"id":"m1","position":[0,100],"kind":"machine","machine":"Upper"},
            {"id":"cached","position":[100,0],"kind":"cached_pose","name":"BaseLoco","input":"m0"},
            {"id":"use_a","position":[200,0],"kind":"use_cached_pose","name":"BaseLoco"},
            {"id":"use_b","position":[200,100],"kind":"use_cached_pose","name":"BaseLoco"},
            {"id":"clip_indep","position":[100,200],"kind":"clip","clip":"aim","looping":true,"sync_to_machine":false},
            {"id":"list","position":[300,0],"kind":"blend_list","index":"weapon_idx","inputs":["use_a","m1","clip_indep"],"blend_time":0.15,"curve":"cubic"},
            {"id":"sub","position":[400,0],"kind":"sub_graph","graph":sub_uid,"input":"list","parameters":[{"target":"spd","source":"speed"}]},
            {"id":"mix","position":[500,0],"kind":"blend","a":"sub","b":"use_b","alpha":0.5,"mask":"UpperBody","additive":true,"mesh_space":true},
            {"id":"aim_off","position":[600,0],"kind":"aim_offset","input":"mix","x":"aim_yaw","y":"aim_pitch","alpha":0.8,"mask":"UpperBody","samples":[
                {"x":-1.0,"y":0.0,"clip":"idle"},{"x":1.0,"y":0.0,"clip":"run"},{"x":0.0,"y":1.0,"clip":"aim"}
            ]},
            {"id":"slot_n","position":[700,0],"kind":"slot","input":"aim_off","slot":"Action"},
            {"id":"in1","position":[800,0],"kind":"inertial","input":"slot_n","duration":0.12},
            {"id":"ik1","position":[900,0],"kind":"ik","input":"in1","constraints":["Look"]},
            {"id":"ik2","position":[950,0],"kind":"ik","input":"ik1","constraints":["RightArm"]},
            {"id":"fab","position":[1000,0],"kind":"fabrik","input":"ik2","chains":[
                {"name":"tail","bones":["Tail0","Tail1","Tail2"],"target":[0,1,2],"max_iterations":8,"tolerance":0.002,"weight":0.9,
                 "limits":[{"bone":"Tail1","kind":"cone","axis":[0,0,1],"max_angle":0.6},
                           {"bone":"Tail2","kind":"hinge","axis":[1,0,0],"min_angle":-0.5,"max_angle":0.5}]}
            ]},
            {"id":"tw","position":[1100,0],"kind":"twist","input":"fab","rules":[
                {"source":"R_Hand","axis":[1,0,0],"targets":[{"bone":"R_ForearmTwist","weight":0.5}]}
            ]},
            {"id":"mod_b","position":[1200,0],"kind":"modify_bone","input":"tw","ops":[
                {"bone":"Head","space":"model","mode":"add","translation":[0,0.1,0],"rotation":[0,0,0,1],"scale":[1,1,1],"weight":0.5}
            ]},
            {"id":"spr","position":[1300,0],"kind":"spring_bone","input":"mod_b",
             "chains":[{"name":"cape","bones":["Cape0","Cape1","Cape2"],"stiffness":0.6,"damping":0.3,"gravity":[0,-9.8,0],"wind":[1,0,0],"max_angle":1.2,"radius":0.04,"weight":1.0}],
             "colliders":[{"bone":"Spine1","offset":[0,0,0],"end_offset":[0,0.4,0],"radius":0.18}]},
            {"id":"gait","position":[1400,0],"kind":"gait","input":"spr","pelvis":"Pelvis",
             "spines":[{"bone":"Spine1","weight":0.4},{"bone":"Spine2","weight":0.6}],
             "legs":legs,"stride":1.0,"yaw":0.0,"stride_parameter":"speed"},
            {"id":"ground","position":[1500,0],"kind":"ground","input":"gait","pelvis":"Pelvis",
             "legs":legs,"plant":0.04,"release":0.1,"max_distance":0.5,"max_pelvis":0.2},
            {"id":"out","position":[1600,0],"kind":"output","input":"ground"}
        ]);
        let source: GraphSource = serde_json::from_value(json!({
            "uid": AssetUid::deterministic("v6", "hero_v2"),
            "skeleton": AssetUid::deterministic("v6", "quad_rig"),
            "root_motion_blend": "weighted",
            "parameters": [
                {"name":"speed", "default":{"float":0.0}},
                {"name":"aim_yaw", "default":{"float":0.0}},
                {"name":"aim_pitch", "default":{"float":0.0}},
                {"name":"weapon_idx", "default":{"int":0}},
                {"name":"grounded", "default":{"bool":true}},
                {"name":"fire", "default":{"trigger":false}, "auto_reset":true}
            ],
            "clips": [
                {"name":"idle", "asset":clip_a, "start":0.0, "end":1.0, "sync_group":"loco",
                 "markers":[{"name":"L","time":0.25},{"name":"R","time":0.75}],
                 "curves":[{"name":"glow","keys":[[0.0,0.2],[1.0,0.9]]}]},
                {"name":"run", "asset":clip_b, "start":0.0, "end":1.0, "sync_group":"loco",
                 "markers":[{"name":"L","time":0.25},{"name":"R","time":0.75}]},
                {"name":"aim", "asset":clip_c, "start":0.0, "end":0.5, "looping":false}
            ],
            "states": [
                {"name":"Idle", "pose":{"kind":"select","parameter":"grounded","off":"run","on":"idle","blend":0.15}},
                {"name":"Run", "pose":{"kind":"clip","clip":"run"}}
            ],
            "initial": "Idle",
            "transitions": [
                {
                    "from":"Idle", "to":"Run", "duration":0.2, "curve":"ease_in_out", "sync_group":"loco",
                    "expr":{
                        "kind":"any",
                        "items":[
                            {"kind":"compare","lhs":{"kind":"param","name":"speed"},"op":"gt","rhs":{"kind":"const","value":{"float":0.5}}},
                            {"kind":"not","item":{"kind":"compare","lhs":{"kind":"remaining_ratio"},"op":"gt","rhs":{"kind":"const","value":{"float":0.1}}}}
                        ]
                    }
                },
                {
                    "from":"Run", "to":"Idle", "duration":0.18, "curve":"inertialize",
                    "expr":{"kind":"compare","lhs":{"kind":"param","name":"fire"},"op":"eq","rhs":{"kind":"const","value":{"trigger":true}}}
                }
            ],
            "machines": [
                {
                    "name":"Upper",
                    "initial":"Relaxed",
                    "states":[
                        {"name":"Relaxed","pose":{"kind":"clip","clip":"idle"}},
                        {"name":"Combat","pose":{"kind":"clip","clip":"run"}}
                    ],
                    "transitions":[
                        {"from":"Relaxed","to":"Combat","duration":0.1,"curve":"hermite",
                         "conditions":[{"parameter":"speed","op":"gt","value":{"float":0.2}}]}
                    ]
                }
            ],
            "ik": [
                {"kind":"aim","name":"Look","bone":"Head","axis":[0.0,0.0,1.0],"direction":[0.0,0.0,1.0],"weight":0.8},
                {"kind":"limb","name":"RightArm","root":"R_Shoulder","mid":"R_Elbow","tip":"R_Hand",
                 "target":[0.5,1.0,0.2],"pole":[0.0,0.0,-1.0],"weight":1.0,"soft_limit":0.15,"max_stretch":1.15}
            ],
            "masks": [{"name":"UpperBody","branches":[{"bone":"Spine1","weight":1.0}]}],
            "slots": [{"name":"Action","mask":"UpperBody","additive":false}],
            "actions": [{
                "name":"Charge", "slot":"Action", "clip":"idle", "priority":2,
                "segments":[
                    {"name":"hold","clip":"run","blend":0.1,"looping":true,"next":"release",
                     "sections":[{"name":"mid","time":0.5}]},
                    {"name":"release","clip":"aim","blend":0.05,"looping":false}
                ]
            }],
            "curve_bindings": [
                {"curve":"glow","target":{"kind":"material_param","param":"emissive","slot":0},"scale":2.0,"bias":0.1},
                {"curve":"glow","target":{"kind":"parameter","name":"speed"},"scale":1.0,"bias":0.0},
                {"curve":"glow","target":{"kind":"ik_weight","name":"Look"},"scale":1.0,"bias":0.0},
                {"curve":"glow","target":{"kind":"morph","name":"Blink"},"scale":0.5,"bias":0.0}
            ],
            "pose_graph": {"nodes": pose_nodes}
        }))
        .unwrap();

        let program = Program::compile(source).unwrap();
        let bytes = program.encode_binary().unwrap();
        let decoded = Program::decode_binary(&bytes).unwrap();
        assert_eq!(decoded, program);
        decoded.verify_compiled().unwrap();
        assert_eq!(decoded.encode_binary().unwrap(), bytes);

        // Forged V2 indices must fail decode_binary even with valid checksum.
        type MutateProgram = fn(&mut Program);
        let forged_cases: &[(&str, MutateProgram)] = &[
            ("extra machine initial out of bounds", |p| {
                p.extra_machines[0].initial = 99;
            }),
            ("machine name map index out of bounds", |p| {
                *p.machine_names.get_mut("Upper").unwrap() = 99;
            }),
            ("pose_plan machine index out of bounds", |p| {
                for step in p.pose_plan.as_mut().unwrap() {
                    if let PoseOp::Machine { machine } = &mut step.op {
                        *machine = 99;
                        break;
                    }
                }
            }),
            ("pose_plan ik constraint out of bounds", |p| {
                for step in p.pose_plan.as_mut().unwrap() {
                    if let PoseOp::Ik { constraints, .. } = &mut step.op {
                        constraints.push(99);
                        break;
                    }
                }
            }),
            ("compiled expr parameter out of bounds", |p| {
                p.states[0].exits[0].expr = Some(CompiledExpr::Compare {
                    lhs: CompiledOperand::Param(99),
                    op: Op::Eq,
                    rhs: CompiledOperand::Const(Value::Float(1.0)),
                });
            }),
        ];
        for &(label, mutate) in forged_cases {
            let mut bad = program.clone();
            mutate(&mut bad);
            let bad_bytes = bad.encode_binary().unwrap();
            assert!(Program::decode_binary(&bad_bytes).is_err(), "{label}");
        }
    }
}
