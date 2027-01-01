//! Single-file `.wesl` 2.0 annotation frontend (`wesl 0.6.0` AST + span-attached `///` doc comments).
//!
//! Extracts `@shader`, `@lock_static_switches`, `@material_params`, `@material_texture`,
//! `@material_sampler`, `@keyword`, `@extra_pass`, and UI hints, automatically repacks
//! `MaterialParams` by WGSL alignment descending, auto-assigns `@group(1)` bindings, and emits
//! line-preserving cleaned WESL ready for linking and Naga compilation.

use falx_runtime::fileloader::{
    cooked::{FilterMode, WrapMode},
    material_v2::{
        DepthCompareOp, MaterialBlendMode, MaterialCullMode, MaterialRenderState,
        MaterialSamplerDesc, ParamValue,
    },
    shader::VariantValue,
    shader_v2::{
        ExtraPassDesc, MaterialLayout, MixVecChannel, ParamDeclInput, ParamType, PostStage,
        ReflectedSampler, ReflectedTexture, SamplerRef, ShaderDomain, ShaderUiSchema,
        ShadingModelId, StaticSamplerKind, TextureDim, TextureFallback, UiCustomDataField,
        UiGroupMeta, UiKeywordOption, UiKeywordSchema, UiParamSchema, UiTextureSchema,
        UiWidgetKind,
    },
    uid::AssetUid,
};
use falx_runtime::foundation::property_meta::PropertyUiMeta;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use wesl::syntax::{
    Attribute, CustomAttribute, DeclarationKind, Expression, GlobalDeclaration, LiteralExpression,
    Spanned, TranslationUnit, TypeExpression, UnaryOperator,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticItem {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShaderCompileDiagnostic {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<DiagnosticItem>,
}

impl ShaderCompileDiagnostic {
    pub fn new(
        file: impl Into<String>,
        line: u32,
        column: u32,
        message: impl Into<String>,
    ) -> Self {
        Self {
            file: file.into(),
            line,
            column,
            message: message.into(),
            snippet: None,
            errors: Vec::new(),
        }
    }

    pub fn with_source_snippet(mut self, source: &str) -> Self {
        if self.snippet.is_none() {
            self.snippet = extract_source_snippet(source, self.line, self.column);
        }
        for item in &mut self.errors {
            if item.snippet.is_none() && item.file == self.file {
                item.snippet = extract_source_snippet(source, item.line, item.column);
            }
        }
        self
    }

    pub fn from_items(items: Vec<DiagnosticItem>) -> Self {
        if let Some(first) = items.first().cloned() {
            Self {
                file: first.file,
                line: first.line,
                column: first.column,
                message: first.message,
                snippet: first.snippet,
                errors: items,
            }
        } else {
            Self::new("", 1, 1, "unknown shader compilation error")
        }
    }

    pub fn all_items(&self) -> Vec<DiagnosticItem> {
        if !self.errors.is_empty() {
            return self.errors.clone();
        }
        vec![DiagnosticItem {
            file: self.file.clone(),
            line: self.line,
            column: self.column,
            message: self.message.clone(),
            snippet: self.snippet.clone(),
        }]
    }
}

/// Renders a concise 3-line source excerpt with a caret pointing at `(line, column)`.
pub fn extract_source_snippet(source: &str, line: u32, column: u32) -> Option<String> {
    if line == 0 || source.is_empty() {
        return None;
    }
    let lines: Vec<&str> = source.lines().collect();
    let idx = (line as usize).checked_sub(1)?;
    if idx >= lines.len() {
        return None;
    }
    let start = idx.saturating_sub(1);
    let end = (idx + 1).min(lines.len().saturating_sub(1));
    let width = (end + 1).to_string().len().max(2);
    let mut out = String::new();
    for (i, text) in lines.iter().enumerate().take(end + 1).skip(start) {
        let ln = i + 1;
        out.push_str(&format!("{ln:>width$} | {text}\n"));
        if i == idx {
            let caret_col = (column.max(1) as usize).saturating_sub(1).min(text.chars().count());
            let pad = " ".repeat(width);
            let spaces = " ".repeat(caret_col);
            out.push_str(&format!("{pad} | {spaces}^\n"));
        }
    }
    Some(out.trim_end_matches('\n').to_owned())
}

impl std::fmt::Display for ShaderCompileDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}:{}: {}", self.file, self.line, self.column, self.message)
    }
}

impl std::error::Error for ShaderCompileDiagnostic {}

pub fn byte_offset_to_line_col(source: &str, offset: usize) -> (u32, u32) {
    let clamped = offset.min(source.len());
    let prefix = &source[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() as u32 + 1;
    let col = prefix
        .rsplit_once('\n')
        .map_or(prefix.len(), |(_, tail)| tail.len()) as u32
        + 1;
    (line, col)
}

#[derive(Clone, Debug)]
pub struct KeywordDecl {
    pub name: String,
    pub is_bool: bool,
    pub default_value: VariantValue,
    pub allowed_values: Vec<VariantValue>,
    pub locked_for_children: bool,
}

#[derive(Clone, Debug, Default)]
pub struct HookPresence {
    pub eval_surface: bool,
    pub eval_vertex: bool,
    pub eval_alpha_clip: bool,
    pub eval_custom_lighting: bool,
    pub eval_post: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PostInputUsage {
    pub reads_depth: bool,
    pub reads_linear_depth: bool,
    pub reads_world_pos: bool,
    pub reads_velocity: bool,
}

#[derive(Clone, Debug)]
pub struct ExtraPassEntry {
    pub desc: ExtraPassDesc,
    pub vertex_fn: Option<String>,
    pub fragment_fn: Option<String>,
}

/// Explicit non-Surface pass entry declared via `@pass(role(...), ...)` on a `@vertex`,
/// `@fragment`, or `@compute` entry function.
#[derive(Clone, Debug)]
pub struct ExplicitPassDecl {
    pub pass_name: String,
    pub role: String,
    pub vertex_entry: Option<String>,
    pub fragment_entry: Option<String>,
    pub compute_entry: Option<String>,
    pub render_state: MaterialRenderState,
}

#[derive(Clone, Debug)]
pub struct ParsedSurfaceShader {
    pub source_path: String,
    pub cleaned_wesl: String,
    /// Number of header lines prepended before original `.wesl` lines (for exact line back-mapping).
    pub header_line_offset: u32,
    pub domain: ShaderDomain,
    pub hidden: bool,
    pub category: Option<String>,
    pub post_stage: Option<PostStage>,
    pub post_order: i32,
    pub post_inputs: PostInputUsage,
    pub shading_model: ShadingModelId,
    pub lock_static_switches: bool,
    pub default_render_state: MaterialRenderState,
    pub layout: MaterialLayout,
    pub ui_schema: ShaderUiSchema,
    pub keywords: Vec<KeywordDecl>,
    pub hooks: HookPresence,
    pub extra_passes: Vec<ExtraPassEntry>,
    pub explicit_passes: Vec<ExplicitPassDecl>,
}

#[derive(Clone, Debug, Default)]
struct DocMeta {
    display_name: Option<String>,
    group: Option<String>,
    group_order: Option<i32>,
    order: Option<i32>,
    tooltip: Option<String>,
    category: Option<String>,
    unit: Option<String>,
    step: Option<f64>,
    speed: Option<f64>,
    logarithmic: bool,
    channel_hints: [Option<String>; 4],
    option_labels: BTreeMap<String, String>,
}

fn extract_adjacent_doc_meta(source: &str, decl_byte_start: usize) -> DocMeta {
    let prefix = &source[..decl_byte_start.min(source.len())];
    let lines: Vec<&str> = prefix.lines().collect();
    let mut doc_lines = Vec::new();
    for line in lines.iter().rev() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("///") {
            doc_lines.push(rest.trim());
        } else if trimmed.is_empty() && doc_lines.is_empty() {
            continue;
        } else if trimmed.starts_with('@') && doc_lines.is_empty() {
            // Attributes on lines above the declaration; keep scanning upward for `///`.
            continue;
        } else {
            break;
        }
    }
    doc_lines.reverse();
    let mut meta = DocMeta::default();
    if doc_lines.is_empty() {
        return meta;
    }
    let joined = doc_lines.join(" | ");
    for segment in joined.split('|') {
        let seg = segment.trim();
        if seg.is_empty() {
            continue;
        }
        if let Some(rest) = strip_key_ci(seg, "group:") {
            meta.group = Some(rest.to_owned());
        } else if let Some(rest) = strip_key_ci(seg, "group_order:") {
            meta.group_order = rest.parse::<i32>().ok();
        } else if let Some(rest) = strip_key_ci(seg, "order:") {
            meta.order = rest.parse::<i32>().ok();
        } else if let Some(rest) = strip_key_ci(seg, "tip:") {
            meta.tooltip = Some(rest.to_owned());
        } else if let Some(rest) = strip_key_ci(seg, "unit:") {
            if !rest.is_empty() {
                meta.unit = Some(rest.to_owned());
            }
        } else if let Some(rest) = strip_key_ci(seg, "step:") {
            meta.step = rest.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0);
        } else if let Some(rest) = strip_key_ci(seg, "speed:") {
            meta.speed = rest.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0);
        } else if seg.eq_ignore_ascii_case("log") || seg.eq_ignore_ascii_case("logarithmic") {
            meta.logarithmic = true;
        } else if let Some(rest) = strip_key_ci(seg, "category:") {
            if !rest.is_empty() {
                meta.category = Some(rest.to_owned());
            }
        } else if let Some(rest) = strip_key_ci(seg, "labels:") {
            for part in rest.split(',') {
                let p = part.trim();
                if let Some((key, label)) = p.split_once('=').or_else(|| p.split_once(':')) {
                    let key = key.trim();
                    let label = label.trim();
                    if !key.is_empty() && !label.is_empty() {
                        meta.option_labels.insert(key.to_owned(), label.to_owned());
                    }
                }
            }
        } else if let Some(rest) = strip_key_ci(seg, "channels:") {
            for part in rest.split(',') {
                let p = part.trim();
                if let Some((ch, desc)) = p.split_once('=').or_else(|| p.split_once(':')) {
                    let ch = ch.trim().to_ascii_uppercase();
                    let desc = desc.trim().to_owned();
                    for c in ch.chars() {
                        match c {
                            'R' | 'X' => meta.channel_hints[0] = Some(desc.clone()),
                            'G' | 'Y' => meta.channel_hints[1] = Some(desc.clone()),
                            'B' | 'Z' => meta.channel_hints[2] = Some(desc.clone()),
                            'A' | 'W' => meta.channel_hints[3] = Some(desc.clone()),
                            _ => {}
                        }
                    }
                }
            }
        } else if meta.display_name.is_none() {
            meta.display_name = Some(seg.to_owned());
        } else if meta.tooltip.is_none() {
            meta.tooltip = Some(seg.to_owned());
        }
    }
    meta
}

fn strip_key_ci<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    if s.as_bytes()
        .get(..key.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(key.as_bytes()))
    {
        Some(s[key.len()..].trim())
    } else {
        None
    }
}

fn diag_item(file: &str, source: &str, offset: usize, message: impl Into<String>) -> DiagnosticItem {
    let (line, column) = byte_offset_to_line_col(source, offset);
    DiagnosticItem {
        file: file.to_owned(),
        line,
        column,
        message: message.into(),
        snippet: extract_source_snippet(source, line, column),
    }
}

fn diag(file: &str, source: &str, offset: usize, message: impl Into<String>) -> ShaderCompileDiagnostic {
    let item = diag_item(file, source, offset, message);
    ShaderCompileDiagnostic::from_items(vec![item])
}

fn parse_ui_meta_attr(
    ca: &CustomAttribute,
    file: &str,
    source: &str,
    span_start: usize,
) -> std::result::Result<PropertyUiMeta, ShaderCompileDiagnostic> {
    let args = ca
        .arguments
        .as_ref()
        .ok_or_else(|| diag(file, source, span_start, "@ui_meta(...) expects one or more entries"))?;
    let mut meta = PropertyUiMeta::default();
    for arg in args {
        let Some((key, vals)) = parse_named_call_arg(arg.node()) else {
            return Err(diag(
                file,
                source,
                arg.span().start,
                "invalid entry inside @ui_meta(...)",
            ));
        };
        match key.as_str() {
            "unit" => {
                let raw = vals
                    .first()
                    .and_then(|e| expr_to_ident(e))
                    .ok_or_else(|| diag(file, source, arg.span().start, "@ui_meta unit(...) expects identifier"))?;
                let mapped = match raw.as_str() {
                    "deg" => "°".to_owned(),
                    "pct" | "percent" => "%".to_owned(),
                    "x" | "mul" => "×".to_owned(),
                    _ => raw,
                };
                meta.unit = Some(mapped);
            }
            "step" => {
                let v = vals
                    .first()
                    .and_then(|e| expr_to_f64(e))
                    .ok_or_else(|| diag(file, source, arg.span().start, "@ui_meta step(...) expects number"))?;
                meta.step = Some(v);
            }
            "speed" => {
                let v = vals
                    .first()
                    .and_then(|e| expr_to_f64(e))
                    .ok_or_else(|| diag(file, source, arg.span().start, "@ui_meta speed(...) expects number"))?;
                meta.speed = Some(v);
            }
            "min" => {
                let v = vals
                    .first()
                    .and_then(|e| expr_to_f64(e))
                    .ok_or_else(|| diag(file, source, arg.span().start, "@ui_meta min(...) expects number"))?;
                meta.min = Some(v);
            }
            "max" => {
                let v = vals
                    .first()
                    .and_then(|e| expr_to_f64(e))
                    .ok_or_else(|| diag(file, source, arg.span().start, "@ui_meta max(...) expects number"))?;
                meta.max = Some(v);
            }
            "log" | "logarithmic" => {
                meta.logarithmic = vals.first().and_then(|e| expr_to_bool(e)).unwrap_or(true);
            }
            "read_only" => {
                meta.read_only = vals.first().and_then(|e| expr_to_bool(e)).unwrap_or(true);
            }
            "color" => {
                meta.color = vals.first().and_then(|e| expr_to_bool(e)).unwrap_or(true);
            }
            "hdr" => {
                meta.hdr = vals.first().and_then(|e| expr_to_bool(e)).unwrap_or(true);
            }
            "hidden" => {
                meta.hidden = vals.first().and_then(|e| expr_to_bool(e)).unwrap_or(true);
            }
            "widget" => {
                let w = vals
                    .first()
                    .and_then(|e| expr_to_ident(e))
                    .ok_or_else(|| diag(file, source, arg.span().start, "@ui_meta widget(...) expects identifier"))?;
                meta.widget = Some(w);
            }
            "label" => {
                let l = vals
                    .first()
                    .and_then(|e| expr_to_ident(e))
                    .ok_or_else(|| diag(file, source, arg.span().start, "@ui_meta label(...) expects identifier"))?;
                meta.label = Some(l);
            }
            other => {
                return Err(diag(
                    file,
                    source,
                    arg.span().start,
                    format!("unknown @ui_meta key '{other}'"),
                ));
            }
        }
    }
    Ok(meta)
}

fn parse_custom_data_lanes(components: &str, expected_len: usize) -> Option<Vec<usize>> {
    if components.len() != expected_len {
        return None;
    }
    let mut lanes = Vec::with_capacity(expected_len);
    for ch in components.chars() {
        let lane = match ch {
            'x' | 'r' => 0usize,
            'y' | 'g' => 1usize,
            'z' | 'b' => 2usize,
            'w' | 'a' => 3usize,
            _ => return None,
        };
        if lanes.contains(&lane) {
            return None;
        }
        lanes.push(lane);
    }
    Some(lanes)
}

fn default_custom_data_components(ty: ParamType) -> Option<(&'static str, usize)> {
    match ty {
        ParamType::F32 => Some(("x", 1)),
        ParamType::Vec2 => Some(("xy", 2)),
        ParamType::Vec3 => Some(("xyz", 3)),
        ParamType::Vec4 => Some(("xyzw", 4)),
        _ => None,
    }
}

fn param_value_to_f32_vec(v: &ParamValue) -> Vec<f32> {
    match v {
        ParamValue::F32(x) => vec![*x],
        ParamValue::Vec2(a) => a.to_vec(),
        ParamValue::Vec3(a) => a.to_vec(),
        ParamValue::Vec4(a) => a.to_vec(),
        _ => Vec::new(),
    }
}

fn expr_to_ident(expr: &Expression) -> Option<String> {
    match expr {
        Expression::TypeOrIdentifier(t) => Some(t.ident.name().to_string()),
        _ => None,
    }
}

fn expr_to_f64(expr: &Expression) -> Option<f64> {
    match expr {
        Expression::Literal(LiteralExpression::AbstractFloat(v)) => Some(*v),
        Expression::Literal(LiteralExpression::F32(v)) => Some(f64::from(*v)),
        Expression::Literal(LiteralExpression::AbstractInt(v)) => Some(*v as f64),
        Expression::Literal(LiteralExpression::I32(v)) => Some(f64::from(*v)),
        Expression::Literal(LiteralExpression::U32(v)) => Some(f64::from(*v)),
        Expression::Unary(u) if u.operator == UnaryOperator::Negation => {
            expr_to_f64(u.operand.node()).map(|v| -v)
        }
        _ => None,
    }
}

fn expr_to_f32(expr: &Expression) -> Option<f32> {
    match expr {
        Expression::Literal(LiteralExpression::AbstractFloat(v)) => Some(*v as f32),
        Expression::Literal(LiteralExpression::F32(v)) => Some(*v),
        Expression::Literal(LiteralExpression::AbstractInt(v)) => Some(*v as f32),
        Expression::Literal(LiteralExpression::I32(v)) => Some(*v as f32),
        Expression::Literal(LiteralExpression::U32(v)) => Some(*v as f32),
        Expression::Unary(u) if u.operator == UnaryOperator::Negation => {
            expr_to_f32(u.operand.node()).map(|v| -v)
        }
        _ => None,
    }
}

fn expr_to_i32(expr: &Expression) -> Option<i32> {
    match expr {
        Expression::Literal(LiteralExpression::AbstractInt(v)) => i32::try_from(*v).ok(),
        Expression::Literal(LiteralExpression::I32(v)) => Some(*v),
        Expression::Literal(LiteralExpression::U32(v)) => i32::try_from(*v).ok(),
        Expression::Unary(u) if u.operator == UnaryOperator::Negation => {
            expr_to_i32(u.operand.node()).map(|v| -v)
        }
        _ => None,
    }
}

fn expr_to_u32(expr: &Expression) -> Option<u32> {
    match expr {
        Expression::Literal(LiteralExpression::AbstractInt(v)) => u32::try_from(*v).ok(),
        Expression::Literal(LiteralExpression::U32(v)) => Some(*v),
        Expression::Literal(LiteralExpression::I32(v)) => u32::try_from(*v).ok(),
        _ => None,
    }
}

fn expr_to_bool(expr: &Expression) -> Option<bool> {
    match expr {
        Expression::Literal(LiteralExpression::Bool(b)) => Some(*b),
        Expression::TypeOrIdentifier(t) => match t.ident.name().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn expr_to_param_value(expr: &Expression, ty: ParamType) -> Option<ParamValue> {
    match ty {
        ParamType::F32 => expr_to_f32(expr).map(ParamValue::F32),
        ParamType::I32 => expr_to_i32(expr).map(ParamValue::I32),
        ParamType::U32 => expr_to_u32(expr).map(ParamValue::U32),
        ParamType::Bool => expr_to_bool(expr).map(ParamValue::Bool),
        ParamType::Vec2 => match expr {
            Expression::FunctionCall(call) => {
                let vals: Option<Vec<f32>> =
                    call.arguments.iter().map(|a| expr_to_f32(a.node())).collect();
                match vals?.as_slice() {
                    [x] => Some(ParamValue::Vec2([*x, *x])),
                    [x, y] => Some(ParamValue::Vec2([*x, *y])),
                    _ => None,
                }
            }
            _ => expr_to_f32(expr).map(|v| ParamValue::Vec2([v, v])),
        },
        ParamType::Vec3 => match expr {
            Expression::FunctionCall(call) => {
                let vals: Option<Vec<f32>> =
                    call.arguments.iter().map(|a| expr_to_f32(a.node())).collect();
                match vals?.as_slice() {
                    [x] => Some(ParamValue::Vec3([*x, *x, *x])),
                    [x, y, z] => Some(ParamValue::Vec3([*x, *y, *z])),
                    _ => None,
                }
            }
            _ => expr_to_f32(expr).map(|v| ParamValue::Vec3([v, v, v])),
        },
        ParamType::Vec4 => match expr {
            Expression::FunctionCall(call) => {
                let vals: Option<Vec<f32>> =
                    call.arguments.iter().map(|a| expr_to_f32(a.node())).collect();
                match vals?.as_slice() {
                    [x] => Some(ParamValue::Vec4([*x, *x, *x, *x])),
                    [x, y, z, w] => Some(ParamValue::Vec4([*x, *y, *z, *w])),
                    _ => None,
                }
            }
            _ => expr_to_f32(expr).map(|v| ParamValue::Vec4([v, v, v, v])),
        },
        ParamType::Mat4 => match expr {
            Expression::FunctionCall(call) => {
                let vals: Option<Vec<f32>> =
                    call.arguments.iter().map(|a| expr_to_f32(a.node())).collect();
                let arr: [f32; 16] = vals?.try_into().ok()?;
                Some(ParamValue::Mat4(arr))
            }
            _ => None,
        },
    }
}

fn type_expr_to_param_type(ty: &TypeExpression) -> Option<ParamType> {
    let name = ty.ident.name();
    match name.as_str() {
        "f32" => Some(ParamType::F32),
        "i32" => Some(ParamType::I32),
        "u32" => Some(ParamType::U32),
        "bool" => Some(ParamType::Bool),
        "vec2" | "vec2f" => Some(ParamType::Vec2),
        "vec3" | "vec3f" => Some(ParamType::Vec3),
        "vec4" | "vec4f" => Some(ParamType::Vec4),
        "mat4x4" | "mat4x4f" => Some(ParamType::Mat4),
        _ => None,
    }
}

fn type_expr_to_texture_dim(ty: &TypeExpression) -> Option<TextureDim> {
    match ty.ident.name().as_str() {
        "texture_2d" => Some(TextureDim::D2),
        "texture_cube" => Some(TextureDim::Cube),
        "texture_2d_array" => Some(TextureDim::D2Array),
        "texture_3d" => Some(TextureDim::D3),
        _ => None,
    }
}

fn custom_attrs(attrs: &[Spanned<Attribute>]) -> Vec<(usize, &CustomAttribute)> {
    attrs
        .iter()
        .filter_map(|a| match a.node() {
            Attribute::Custom(c) => Some((a.span().start, c)),
            _ => None,
        })
        .collect()
}

fn parse_named_call_arg(expr: &Expression) -> Option<(String, Vec<&Expression>)> {
    match expr {
        Expression::FunctionCall(call) => {
            let name = call.ty.ident.name().to_string();
            let args = call.arguments.iter().map(|a| a.node()).collect();
            Some((name, args))
        }
        Expression::TypeOrIdentifier(t) => Some((t.ident.name().to_string(), vec![])),
        _ => None,
    }
}

struct ShaderHeaderAttrs {
    domain: Option<ShaderDomain>,
    hidden: Option<bool>,
    category: Option<String>,
    post_stage: Option<PostStage>,
    post_order: Option<i32>,
}

fn parse_render_state_from_args(
    args: &[Spanned<Expression>],
    state: &mut MaterialRenderState,
    shading_model: &mut Option<ShadingModelId>,
    mut shader_meta: Option<&mut ShaderHeaderAttrs>,
    file: &str,
    source: &str,
    span_start: usize,
) -> std::result::Result<(), ShaderCompileDiagnostic> {
    for arg in args {
        let Some((key, vals)) = parse_named_call_arg(arg.node()) else {
            return Err(diag(
                file,
                source,
                arg.span().start,
                "invalid argument inside @shader / @extra_pass",
            ));
        };
        match key.as_str() {
            "domain" => {
                let Some(val_name) = vals.first().and_then(|e| expr_to_ident(e)) else {
                    return Err(diag(
                        file,
                        source,
                        span_start,
                        "domain(...) expects surface/system/post_process/ui/skybox/compute",
                    ));
                };
                let parsed = ShaderDomain::parse_name(&val_name).ok_or_else(|| {
                    diag(
                        file,
                        source,
                        arg.span().start,
                        format!("unknown shader domain '{val_name}'"),
                    )
                })?;
                if let Some(meta) = shader_meta.as_deref_mut() {
                    meta.domain = Some(parsed);
                }
            }
            "hidden" => {
                let b = vals.first().and_then(|e| expr_to_bool(e)).unwrap_or(true);
                if let Some(meta) = shader_meta.as_deref_mut() {
                    meta.hidden = Some(b);
                }
            }
            "category" => {
                let parts: Vec<String> = vals.iter().filter_map(|e| expr_to_ident(e)).collect();
                if parts.is_empty() {
                    return Err(diag(
                        file,
                        source,
                        span_start,
                        "category(...) expects one or more identifiers",
                    ));
                }
                if let Some(meta) = shader_meta.as_deref_mut() {
                    meta.category = Some(parts.join("/"));
                }
            }
            "post_stage" => {
                let Some(val_name) = vals.first().and_then(|e| expr_to_ident(e)) else {
                    return Err(diag(
                        file,
                        source,
                        span_start,
                        "post_stage(...) expects before_transparency/before_tonemap/after_tonemap",
                    ));
                };
                let parsed = PostStage::parse_name(&val_name).ok_or_else(|| {
                    diag(
                        file,
                        source,
                        arg.span().start,
                        format!("unknown post_stage '{val_name}'"),
                    )
                })?;
                if let Some(meta) = shader_meta.as_deref_mut() {
                    meta.post_stage = Some(parsed);
                }
            }
            "post_order" => {
                let Some(ord) = vals.first().and_then(|e| expr_to_i32(e)) else {
                    return Err(diag(
                        file,
                        source,
                        span_start,
                        "post_order(...) expects integer",
                    ));
                };
                if let Some(meta) = shader_meta.as_deref_mut() {
                    meta.post_order = Some(ord);
                }
            }
            "shading_model" => {
                let Some(val_name) = vals.first().and_then(|e| expr_to_ident(e)) else {
                    return Err(diag(file, source, span_start, "shading_model(...) expects an identifier"));
                };
                *shading_model = Some(ShadingModelId::parse_name(&val_name).ok_or_else(|| {
                    diag(file, source, arg.span().start, format!("unknown shading_model '{val_name}'"))
                })?);
            }
            "blend" | "alpha_mode" => {
                let Some(val_name) = vals.first().and_then(|e| expr_to_ident(e)) else {
                    return Err(diag(file, source, span_start, "blend(...) expects an identifier"));
                };
                state.blend = match val_name.to_ascii_lowercase().as_str() {
                    "opaque" | "replace" => MaterialBlendMode::Opaque,
                    "mask" | "alpha_mask" | "cutout" => MaterialBlendMode::Mask,
                    "blend" | "alpha" | "transparent" => MaterialBlendMode::Blend,
                    "additive" | "add" => MaterialBlendMode::Additive,
                    "premultiply" | "premultiplied" => MaterialBlendMode::Premultiply,
                    other => {
                        return Err(diag(
                            file,
                            source,
                            arg.span().start,
                            format!("unknown blend mode '{other}'"),
                        ));
                    }
                };
            }
            "cull" => {
                let Some(val_name) = vals.first().and_then(|e| expr_to_ident(e)) else {
                    return Err(diag(file, source, span_start, "cull(...) expects back/front/none"));
                };
                state.cull = match val_name.to_ascii_lowercase().as_str() {
                    "none" | "off" => MaterialCullMode::None,
                    "front" => MaterialCullMode::Front,
                    "back" => MaterialCullMode::Back,
                    other => {
                        return Err(diag(
                            file,
                            source,
                            arg.span().start,
                            format!("unknown cull mode '{other}'"),
                        ));
                    }
                };
            }
            "depth_write" => {
                let Some(b) = vals.first().and_then(|e| expr_to_bool(e)) else {
                    return Err(diag(file, source, span_start, "depth_write(...) expects bool"));
                };
                state.depth_write = b;
            }
            "depth_test" => {
                let Some(val_name) = vals.first().and_then(|e| expr_to_ident(e)) else {
                    return Err(diag(file, source, span_start, "depth_test(...) expects compare op"));
                };
                state.depth_test = match val_name.to_ascii_lowercase().as_str() {
                    "never" => DepthCompareOp::Never,
                    "less" => DepthCompareOp::Less,
                    "less_equal" | "lequal" => DepthCompareOp::LessEqual,
                    "equal" => DepthCompareOp::Equal,
                    "greater_equal" | "gequal" => DepthCompareOp::GreaterEqual,
                    "greater" => DepthCompareOp::Greater,
                    "always" => DepthCompareOp::Always,
                    other => {
                        return Err(diag(
                            file,
                            source,
                            arg.span().start,
                            format!("unknown depth_test '{other}'"),
                        ));
                    }
                };
            }
            "queue_offset" => {
                let Some(q) = vals.first().and_then(|e| expr_to_i32(e)) else {
                    return Err(diag(file, source, span_start, "queue_offset(...) expects integer"));
                };
                state.queue_offset = i16::try_from(q).map_err(|_| {
                    diag(file, source, arg.span().start, "queue_offset out of i16 range")
                })?;
            }
            other => {
                // Allow shorthand shading model name directly inside @shader(default_lit)
                if let Some(sm) = ShadingModelId::parse_name(other) {
                    *shading_model = Some(sm);
                } else if !matches!(other, "name" | "stage" | "role" | "vertex") {
                    return Err(diag(
                        file,
                        source,
                        arg.span().start,
                        format!("unknown @shader option '{other}'"),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Replaces byte ranges in `source` with spaces while preserving `\n` so every untouched
/// line keeps its exact original 1-based line number.
fn blank_preserving_newlines(buf: &mut [u8], start: usize, end: usize) {
    let s = start.min(buf.len());
    let e = end.min(buf.len());
    for byte in &mut buf[s..e] {
        if *byte != b'\n' && *byte != b'\r' {
            *byte = b' ';
        }
    }
}

fn parse_sampler_desc_attr(
    attr: &CustomAttribute,
    file: &str,
    source: &str,
    offset: usize,
) -> std::result::Result<MaterialSamplerDesc, ShaderCompileDiagnostic> {
    let mut desc = MaterialSamplerDesc::default();
    let Some(args) = &attr.arguments else {
        return Ok(desc);
    };
    for arg in args {
        let Some((key, vals)) = parse_named_call_arg(arg.node()) else {
            return Err(diag(file, source, arg.span().start, "invalid @sampler_desc arg"));
        };
        let parse_wrap = |v: &str| match v.to_ascii_lowercase().as_str() {
            "repeat" => Some(WrapMode::Repeat),
            "clamp" | "clamp_to_edge" => Some(WrapMode::ClampToEdge),
            "mirror" | "mirror_repeat" => Some(WrapMode::MirrorRepeat),
            _ => None,
        };
        let parse_filter = |v: &str| match v.to_ascii_lowercase().as_str() {
            "nearest" | "point" => Some(FilterMode::Nearest),
            "linear" => Some(FilterMode::Linear),
            _ => None,
        };
        match key.as_str() {
            "address" | "wrap" => {
                let Some(w) = vals.first().and_then(|e| expr_to_ident(e)).and_then(|s| parse_wrap(&s)) else {
                    return Err(diag(file, source, offset, "address(...) expects repeat/clamp/mirror"));
                };
                desc.wrap_u = w;
                desc.wrap_v = w;
                desc.wrap_w = w;
            }
            "address_u" | "wrap_u" => {
                if let Some(w) = vals.first().and_then(|e| expr_to_ident(e)).and_then(|s| parse_wrap(&s)) {
                    desc.wrap_u = w;
                }
            }
            "address_v" | "wrap_v" => {
                if let Some(w) = vals.first().and_then(|e| expr_to_ident(e)).and_then(|s| parse_wrap(&s)) {
                    desc.wrap_v = w;
                }
            }
            "filtering" => {
                let Some(f) = vals.first().and_then(|e| expr_to_ident(e)).and_then(|s| parse_filter(&s)) else {
                    return Err(diag(file, source, offset, "filtering(...) expects nearest/linear"));
                };
                desc.min_filter = f;
                desc.mag_filter = f;
                desc.mip_filter = f;
            }
            "min_filter" => {
                let Some(f) = vals.first().and_then(|e| expr_to_ident(e)).and_then(|s| parse_filter(&s)) else {
                    return Err(diag(file, source, offset, "min_filter(...) expects nearest/linear"));
                };
                desc.min_filter = f;
            }
            "mag_filter" => {
                let Some(f) = vals.first().and_then(|e| expr_to_ident(e)).and_then(|s| parse_filter(&s)) else {
                    return Err(diag(file, source, offset, "mag_filter(...) expects nearest/linear"));
                };
                desc.mag_filter = f;
            }
            "mip_filter" => {
                let Some(f) = vals.first().and_then(|e| expr_to_ident(e)).and_then(|s| parse_filter(&s)) else {
                    return Err(diag(file, source, offset, "mip_filter(...) expects nearest/linear"));
                };
                desc.mip_filter = f;
            }
            "aniso" | "anisotropy" => {
                if let Some(a) = vals.first().and_then(|e| expr_to_u32(e)) {
                    desc.anisotropy = a.clamp(1, 16) as u16;
                }
            }
            other => {
                return Err(diag(
                    file,
                    source,
                    arg.span().start,
                    format!("unknown @sampler_desc option '{other}'"),
                ));
            }
        }
    }
    Ok(desc)
}

/// Finds byte spans `(start, end)` of top-level `enable`/`requires`/`diagnostic`/`import`
/// statements (including any leading `@if(...)` attributes on them) before the first global
/// declaration, leaving comments and `///` doc comments intact.
fn find_top_directive_and_import_spans(source: &str, limit: usize) -> Vec<(usize, usize)> {
    let bytes = source.as_bytes();
    let end = limit.min(bytes.len());
    let mut i = 0usize;
    let mut spans = Vec::new();
    while i < end {
        // Skip whitespace and comments.
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if i + 1 < end && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < end && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < end && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i + 1 < end && depth > 0 {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }

        let stmt_start = i;
        // Skip any leading `@attr(...)` attributes (e.g., `@if(FOO) import ...;`).
        while i < end && bytes[i] == b'@' {
            i += 1;
            while i < end && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            while i < end && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < end && bytes[i] == b'(' {
                let mut pdepth = 0usize;
                while i < end {
                    if bytes[i] == b'(' {
                        pdepth += 1;
                    } else if bytes[i] == b')' {
                        pdepth -= 1;
                        if pdepth == 0 {
                            i += 1;
                            break;
                        }
                    }
                    i += 1;
                }
            }
            while i < end && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
        }

        let kw_start = i;
        while i < end && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
        let kw = &source[kw_start..i];
        if matches!(kw, "import" | "enable" | "requires" | "diagnostic") {
            while i < end {
                if i + 1 < end && bytes[i] == b'/' && bytes[i + 1] == b'/' {
                    while i < end && bytes[i] != b'\n' {
                        i += 1;
                    }
                } else if bytes[i] == b';' {
                    i += 1;
                    spans.push((stmt_start, i));
                    break;
                } else {
                    i += 1;
                }
            }
        } else {
            break;
        }
    }
    spans
}

/// Scans non-comment code in a user `eval_post` shader for `.depth`, `.linear_depth`,
/// `.world_pos`, and `.velocity` member accesses so the synthesized wrapper only samples
/// optional inputs that the shader actually consumes (allowing WESL/Naga DCE to strip unused ones).
fn detect_post_input_usage(source: &str) -> PostInputUsage {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut usage = PostInputUsage::default();
    while i < len {
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i + 1 < len && depth > 0 {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if bytes[i] == b'.' {
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            match &source[start..i] {
                "depth" => usage.reads_depth = true,
                "linear_depth" => {
                    usage.reads_depth = true;
                    usage.reads_linear_depth = true;
                }
                "world_pos" => {
                    usage.reads_depth = true;
                    usage.reads_world_pos = true;
                }
                "velocity" => usage.reads_velocity = true,
                _ => {}
            }
            continue;
        }
        i += 1;
    }
    usage
}

/// Parses a single-file `.wesl` 2.0 Surface Shader and builds its packed `MaterialLayout`,
/// separated `ShaderUiSchema`, keyword declarations, hooks, and cleaned WESL source.
pub fn parse_surface_wesl(
    shader_uid: AssetUid,
    display_name: &str,
    source_path: &str,
    source: &str,
) -> std::result::Result<ParsedSurfaceShader, ShaderCompileDiagnostic> {
    let tu: TranslationUnit = source.parse().map_err(|e| {
        let msg = format!("WESL syntax error: {e}");
        let mut d = ShaderCompileDiagnostic::new(source_path, 1, 1, msg);
        d.snippet = extract_source_snippet(source, 1, 1);
        d
    })?;

    let mut shading_model: Option<ShadingModelId> = None;
    let mut shader_attrs = ShaderHeaderAttrs {
        domain: None,
        hidden: None,
        category: None,
        post_stage: None,
        post_order: None,
    };
    let mut lock_static_switches = false;
    let mut default_render_state = MaterialRenderState::default();
    let mut param_decls: Vec<ParamDeclInput> = Vec::new();
    let mut ui_params: Vec<UiParamSchema> = Vec::new();
    let mut ui_custom_data: Vec<UiCustomDataField> = Vec::new();
    let mut custom_data_used_lanes = [[false; 4]; 2];
    let mut textures: Vec<ReflectedTexture> = Vec::new();
    let mut ui_textures: Vec<UiTextureSchema> = Vec::new();
    let mut samplers: Vec<ReflectedSampler> = Vec::new();
    let mut keywords: Vec<KeywordDecl> = Vec::new();
    let mut ui_keywords: Vec<UiKeywordSchema> = Vec::new();
    let mut group_orders: BTreeMap<String, i32> = BTreeMap::new();
    let mut hooks = HookPresence::default();
    let mut extra_passes_map: BTreeMap<String, ExtraPassEntry> = BTreeMap::new();
    let mut explicit_passes: Vec<ExplicitPassDecl> = Vec::new();
    let mut collected_errors: Vec<DiagnosticItem> = Vec::new();

    // Byte ranges in `source` to strip (custom attributes & replaced MaterialParams/texture/sampler decls).
    let mut blank_ranges: Vec<(usize, usize)> = Vec::new();
    let mut public_fn_offsets: Vec<(usize, usize)> = Vec::new();
    let mut next_group1_binding: u32 = 1; // @binding(0) is always `materials: array<MaterialParams>`

    for decl in &tu.global_declarations {
        let decl_span = decl.span();
        match decl.node() {
            GlobalDeclaration::Struct(st) => {
                let mut is_mat_params = false;
                let mut is_custom_data = false;
                for (span_start, ca) in custom_attrs(&st.attributes) {
                    match ca.name.as_str() {
                        "shader" => {
                            let doc = extract_adjacent_doc_meta(source, span_start);
                            if shader_attrs.category.is_none() {
                                shader_attrs.category = doc.category;
                            }
                            if let Some(args) = &ca.arguments {
                                parse_render_state_from_args(
                                    args,
                                    &mut default_render_state,
                                    &mut shading_model,
                                    Some(&mut shader_attrs),
                                    source_path,
                                    source,
                                    span_start,
                                )?;
                            }
                        }
                        "lock_static_switches" => lock_static_switches = true,
                        "material_params" => is_mat_params = true,
                        "custom_data" => is_custom_data = true,
                        other => {
                            collected_errors.push(diag_item(
                                source_path,
                                source,
                                span_start,
                                format!("unknown struct custom attribute '@{other}'"),
                            ));
                        }
                    }
                }
                if is_mat_params {
                    if st.ident.name().as_str() != "MaterialParams" {
                        collected_errors.push(diag_item(
                            source_path,
                            source,
                            decl_span.start,
                            "@material_params struct must be named 'MaterialParams'",
                        ));
                    }
                    // Strip the original struct declaration; we emit the alignment-repacked struct in header.
                    blank_ranges.push((decl_span.start, decl_span.end));
                    for (idx, member) in st.members.iter().enumerate() {
                        let m_span = member.span();
                        let field_name = member.ident.name().to_string();
                        let Some(ty) = type_expr_to_param_type(&member.ty) else {
                            collected_errors.push(diag_item(
                                source_path,
                                source,
                                m_span.start,
                                format!(
                                    "unsupported MaterialParams field type '{}' for '{field_name}'",
                                    member.ty
                                ),
                            ));
                            continue;
                        };
                        let doc = extract_adjacent_doc_meta(source, m_span.start);
                        let mut default_val = ty.default_value();
                        let mut widget = UiWidgetKind::Default;
                        let mut group = doc.group.unwrap_or_else(|| "Surface".into());
                        let mut order = doc.order.unwrap_or((idx as i32) * 10);
                        let mut hidden = false;
                        let mut visible_if: Option<String> = None;
                        let mut ui_meta: Option<PropertyUiMeta> = if doc.unit.is_some()
                            || doc.step.is_some()
                            || doc.speed.is_some()
                            || doc.logarithmic
                        {
                            Some(PropertyUiMeta {
                                unit: doc.unit,
                                step: doc.step,
                                speed: doc.speed,
                                logarithmic: doc.logarithmic,
                                ..Default::default()
                            })
                        } else {
                            None
                        };

                        for (a_start, ca) in custom_attrs(&member.attributes) {
                            match ca.name.as_str() {
                                "default" => {
                                    let Some(arg) = ca.arguments.as_ref().and_then(|v| v.first()) else {
                                        collected_errors.push(diag_item(
                                            source_path,
                                            source,
                                            a_start,
                                            "@default expects a value",
                                        ));
                                        continue;
                                    };
                                    match expr_to_param_value(arg.node(), ty) {
                                        Some(v) => default_val = v,
                                        None => collected_errors.push(diag_item(
                                            source_path,
                                            source,
                                            a_start,
                                            format!("@default value does not match field type {ty:?}"),
                                        )),
                                    }
                                }
                                "range" => {
                                    let Some(args) = ca.arguments.as_ref().filter(|a| a.len() == 2) else {
                                        collected_errors.push(diag_item(
                                            source_path,
                                            source,
                                            a_start,
                                            "@range(min, max) expects 2 numbers",
                                        ));
                                        continue;
                                    };
                                    match (expr_to_f32(args[0].node()), expr_to_f32(args[1].node())) {
                                        (Some(min), Some(max)) => {
                                            widget = UiWidgetKind::Slider { min, max };
                                        }
                                        _ => collected_errors.push(diag_item(
                                            source_path,
                                            source,
                                            a_start,
                                            "@range min and max must be numeric",
                                        )),
                                    }
                                }
                                "color" => widget = UiWidgetKind::Color { hdr: false },
                                "hdr" => widget = UiWidgetKind::Color { hdr: true },
                                "channel_mask" => widget = UiWidgetKind::ChannelMask,
                                "enum_ui" => {
                                    let labels: Vec<String> = ca
                                        .arguments
                                        .iter()
                                        .flatten()
                                        .filter_map(|e| expr_to_ident(e.node()))
                                        .collect();
                                    widget = UiWidgetKind::Enum { labels };
                                }
                                "mixvec" => {
                                    let mut channels = Vec::new();
                                    for arg in ca.arguments.iter().flatten() {
                                        if let Some((label, vals)) = parse_named_call_arg(arg.node()) {
                                            let min = vals.first().and_then(|e| expr_to_f32(e));
                                            let max = vals.get(1).and_then(|e| expr_to_f32(e));
                                            channels.push(MixVecChannel { label, min, max });
                                        }
                                    }
                                    widget = UiWidgetKind::MixVec { channels };
                                }
                                "ui_meta" => match parse_ui_meta_attr(ca, source_path, source, a_start) {
                                    Ok(parsed_meta) => {
                                        let slot = ui_meta.get_or_insert_with(PropertyUiMeta::default);
                                        if parsed_meta.label.is_some() {
                                            slot.label = parsed_meta.label;
                                        }
                                        if parsed_meta.tooltip.is_some() {
                                            slot.tooltip = parsed_meta.tooltip;
                                        }
                                        if parsed_meta.widget.is_some() {
                                            slot.widget = parsed_meta.widget;
                                        }
                                        if parsed_meta.min.is_some() {
                                            slot.min = parsed_meta.min;
                                        }
                                        if parsed_meta.max.is_some() {
                                            slot.max = parsed_meta.max;
                                        }
                                        if parsed_meta.step.is_some() {
                                            slot.step = parsed_meta.step;
                                        }
                                        if parsed_meta.speed.is_some() {
                                            slot.speed = parsed_meta.speed;
                                        }
                                        if parsed_meta.unit.is_some() {
                                            slot.unit = parsed_meta.unit;
                                        }
                                        slot.logarithmic |= parsed_meta.logarithmic;
                                        slot.read_only |= parsed_meta.read_only;
                                        slot.color |= parsed_meta.color;
                                        slot.hdr |= parsed_meta.hdr;
                                        slot.hidden |= parsed_meta.hidden;
                                    }
                                    Err(d) => collected_errors.extend(d.all_items()),
                                },
                                "ui_group" => {
                                    if let Some(g) = ca
                                        .arguments
                                        .as_ref()
                                        .and_then(|v| v.first())
                                        .and_then(|e| expr_to_ident(e.node()))
                                    {
                                        group = g;
                                    }
                                }
                                "ui_order" => {
                                    if let Some(o) = ca
                                        .arguments
                                        .as_ref()
                                        .and_then(|v| v.first())
                                        .and_then(|e| expr_to_i32(e.node()))
                                    {
                                        order = o;
                                    }
                                }
                                "hidden" => hidden = true,
                                "visible_if" => {
                                    if let Some(expr) = ca.arguments.as_ref().and_then(|v| v.first()) {
                                        visible_if = Some(expr.to_string());
                                    }
                                }
                                other => {
                                    collected_errors.push(diag_item(
                                        source_path,
                                        source,
                                        a_start,
                                        format!("unknown param custom attribute '@{other}'"),
                                    ));
                                }
                            }
                        }

                        if let Some(go) = doc.group_order {
                            group_orders.insert(group.clone(), go);
                        } else {
                            let next_ord = (group_orders.len() as i32) * 10;
                            group_orders.entry(group.clone()).or_insert(next_ord);
                        }

                        param_decls.push(ParamDeclInput {
                            name: field_name.clone(),
                            ty,
                            default_value: default_val,
                        });
                        ui_params.push(UiParamSchema {
                            name: field_name.clone(),
                            display_name: doc.display_name.unwrap_or(field_name),
                            group,
                            order,
                            tooltip: doc.tooltip.unwrap_or_default(),
                            hidden,
                            visible_if,
                            widget,
                            ui_meta,
                        });
                    }
                } else if is_custom_data {
                    // Editor-only per-entity Object.custom_data[2] semantic schema; stripped from WGSL.
                    blank_ranges.push((decl_span.start, decl_span.end));
                    for member in &st.members {
                        let m_span = member.span();
                        let field_name = member.ident.name().to_string();
                        let Some(ty) = type_expr_to_param_type(&member.ty) else {
                            collected_errors.push(diag_item(
                                source_path,
                                source,
                                m_span.start,
                                format!("unsupported @custom_data field type '{}' for '{field_name}'", member.ty),
                            ));
                            continue;
                        };
                        let Some((default_swiz, expected_len)) = default_custom_data_components(ty) else {
                            collected_errors.push(diag_item(
                                source_path,
                                source,
                                m_span.start,
                                format!("@custom_data field '{field_name}' must be f32/vec2/vec3/vec4"),
                            ));
                            continue;
                        };
                        let doc = extract_adjacent_doc_meta(source, m_span.start);
                        let mut slot_idx: Option<u8> = None;
                        let mut components: String = default_swiz.to_owned();
                        let mut widget = UiWidgetKind::Default;
                        let mut default_val = ty.default_value();

                        for (a_start, ca) in custom_attrs(&member.attributes) {
                            match ca.name.as_str() {
                                "slot" | "custom_data" => {
                                    let Some(args) = ca.arguments.as_ref().filter(|a| !a.is_empty()) else {
                                        collected_errors.push(diag_item(
                                            source_path,
                                            source,
                                            a_start,
                                            "@slot expects slot index 0 or 1 (and optional swizzle like x/xy/rgb)",
                                        ));
                                        continue;
                                    };
                                    match expr_to_u32(args[0].node()) {
                                        Some(s) if s <= 1 => slot_idx = Some(s as u8),
                                        _ => {
                                            collected_errors.push(diag_item(
                                                source_path,
                                                source,
                                                a_start,
                                                "@slot index must be 0 or 1 (Object.custom_data[2])",
                                            ));
                                            continue;
                                        }
                                    }
                                    if let Some(swiz_arg) = args.get(1) {
                                        if let Some(swiz) = expr_to_ident(swiz_arg.node()) {
                                            components = swiz;
                                        } else {
                                            collected_errors.push(diag_item(
                                                source_path,
                                                source,
                                                swiz_arg.span().start,
                                                "@slot swizzle must be an identifier (e.g. x, xy, rgb, xyzw)",
                                            ));
                                        }
                                    }
                                }
                                "default" => {
                                    if let Some(arg) = ca.arguments.as_ref().and_then(|v| v.first())
                                        && let Some(v) = expr_to_param_value(arg.node(), ty)
                                    {
                                        default_val = v;
                                    } else {
                                        collected_errors.push(diag_item(
                                            source_path,
                                            source,
                                            a_start,
                                            format!("@custom_data @default does not match {ty:?}"),
                                        ));
                                    }
                                }
                                "range" => {
                                    if let Some(args) = ca.arguments.as_ref().filter(|a| a.len() == 2)
                                        && let (Some(min), Some(max)) = (
                                            expr_to_f32(args[0].node()),
                                            expr_to_f32(args[1].node()),
                                        )
                                    {
                                        widget = UiWidgetKind::Slider { min, max };
                                    } else {
                                        collected_errors.push(diag_item(
                                            source_path,
                                            source,
                                            a_start,
                                            "@range(min, max) expects 2 numbers",
                                        ));
                                    }
                                }
                                "color" => widget = UiWidgetKind::Color { hdr: false },
                                "hdr" => widget = UiWidgetKind::Color { hdr: true },
                                "enum_ui" => {
                                    let labels: Vec<String> = ca
                                        .arguments
                                        .iter()
                                        .flatten()
                                        .filter_map(|e| expr_to_ident(e.node()))
                                        .collect();
                                    widget = UiWidgetKind::Enum { labels };
                                }
                                other => {
                                    collected_errors.push(diag_item(
                                        source_path,
                                        source,
                                        a_start,
                                        format!("unknown @custom_data attribute '@{other}'"),
                                    ));
                                }
                            }
                        }

                        let Some(slot) = slot_idx else {
                            collected_errors.push(diag_item(
                                source_path,
                                source,
                                m_span.start,
                                format!("@custom_data field '{field_name}' requires @slot(0|1[, swizzle])"),
                            ));
                            continue;
                        };
                        let Some(lanes) = parse_custom_data_lanes(&components, expected_len) else {
                            collected_errors.push(diag_item(
                                source_path,
                                source,
                                m_span.start,
                                format!(
                                    "@custom_data field '{field_name}': invalid swizzle '{components}' for {expected_len}-component type"
                                ),
                            ));
                            continue;
                        };
                        let mut overlap = false;
                        for &lane in &lanes {
                            if custom_data_used_lanes[slot as usize][lane] {
                                overlap = true;
                            }
                        }
                        if overlap {
                            collected_errors.push(diag_item(
                                source_path,
                                source,
                                m_span.start,
                                format!(
                                    "@custom_data field '{field_name}': slot {slot}.{components} overlaps an earlier field"
                                ),
                            ));
                            continue;
                        }
                        for lane in lanes {
                            custom_data_used_lanes[slot as usize][lane] = true;
                        }
                        ui_custom_data.push(UiCustomDataField {
                            name: field_name.clone(),
                            display_name: doc.display_name.unwrap_or(field_name),
                            slot,
                            components,
                            tooltip: doc.tooltip.unwrap_or_default(),
                            widget,
                            default_value: param_value_to_f32_vec(&default_val),
                        });
                    }
                } else {
                    for attr in &st.attributes {
                        if matches!(attr.node(), Attribute::Custom(_)) {
                            blank_ranges.push((attr.span().start, attr.span().end));
                        }
                    }
                }
            }
            GlobalDeclaration::Declaration(d) => {
                let name = d.ident.name().to_string();
                let mut is_mat_tex = false;
                let mut is_mat_sampler = false;
                let mut is_keyword = false;
                let doc = extract_adjacent_doc_meta(source, decl_span.start);

                let mut default_fallback = TextureFallback::White;
                let mut expected_srgb = false;
                let mut sampler_ref = SamplerRef::default();
                let mut bind_keyword: Option<String> = None;
                let mut sampler_desc = MaterialSamplerDesc::default();
                let mut group = doc.group.clone().unwrap_or_else(|| "Maps".into());
                let mut order = doc.order.unwrap_or(0);
                let mut hidden = false;
                let mut visible_if: Option<String> = None;
                let mut lock_child = false;
                let mut surface_option = false;
                let mut allowed_override_vals: Vec<VariantValue> = Vec::new();
                let mut enum_keyword_options: Vec<UiKeywordOption> = Vec::new();
                let mut enum_keyword_span: Option<usize> = None;

                for (a_start, ca) in custom_attrs(&d.attributes) {
                    match ca.name.as_str() {
                        "shader" => {
                            let doc = extract_adjacent_doc_meta(source, a_start);
                            if shader_attrs.category.is_none() {
                                shader_attrs.category = doc.category;
                            }
                            if let Some(args) = &ca.arguments {
                                parse_render_state_from_args(
                                    args,
                                    &mut default_render_state,
                                    &mut shading_model,
                                    Some(&mut shader_attrs),
                                    source_path,
                                    source,
                                    a_start,
                                )?;
                            }
                        }
                        "material_texture" => is_mat_tex = true,
                        "material_sampler" => is_mat_sampler = true,
                        "keyword" => {
                            is_keyword = true;
                            if doc.group.is_none() {
                                group = "Features".into();
                            }
                        }
                        "default_tex" => {
                            let val = ca
                                .arguments
                                .as_ref()
                                .and_then(|v| v.first())
                                .and_then(|e| expr_to_ident(e.node()))
                                .ok_or_else(|| {
                                    diag(source_path, source, a_start, "@default_tex expects white/black/flat_normal/orm/error")
                                })?;
                            default_fallback = TextureFallback::parse_name(&val).ok_or_else(|| {
                                diag(source_path, source, a_start, format!("unknown @default_tex '{val}'"))
                            })?;
                        }
                        "srgb" => expected_srgb = true,
                        "linear" => expected_srgb = false,
                        "sampler" => {
                            let val = ca
                                .arguments
                                .as_ref()
                                .and_then(|v| v.first())
                                .and_then(|e| expr_to_ident(e.node()))
                                .ok_or_else(|| {
                                    diag(source_path, source, a_start, "@sampler expects static or custom sampler name")
                                })?;
                            sampler_ref = if let Some(s) = StaticSamplerKind::parse_name(&val) {
                                SamplerRef::Static(s)
                            } else {
                                SamplerRef::Custom(val)
                            };
                        }
                        "sampler_desc" => {
                            sampler_desc = parse_sampler_desc_attr(ca, source_path, source, a_start)?;
                        }
                        "bind_keyword" => {
                            let kw = ca
                                .arguments
                                .as_ref()
                                .and_then(|v| v.first())
                                .and_then(|e| expr_to_ident(e.node()))
                                .ok_or_else(|| {
                                    diag(source_path, source, a_start, "@bind_keyword expects keyword identifier")
                                })?;
                            bind_keyword = Some(kw);
                        }
                        "ui_group" => {
                            if let Some(g) = ca
                                .arguments
                                .as_ref()
                                .and_then(|v| v.first())
                                .and_then(|e| expr_to_ident(e.node()))
                            {
                                group = g;
                            }
                        }
                        "ui_order" => {
                            if let Some(o) = ca
                                .arguments
                                .as_ref()
                                .and_then(|v| v.first())
                                .and_then(|e| expr_to_i32(e.node()))
                            {
                                order = o;
                            }
                        }
                        "hidden" => hidden = true,
                        "visible_if" => {
                            if let Some(expr) = ca.arguments.as_ref().and_then(|v| v.first()) {
                                visible_if = Some(expr.to_string());
                            }
                        }
                        "lock_child" => lock_child = true,
                        "surface_option" => surface_option = true,
                        "enum_keyword" => {
                            let args = ca.arguments.as_ref().ok_or_else(|| {
                                diag(
                                    source_path,
                                    source,
                                    a_start,
                                    "@enum_keyword(...) expects at least one option",
                                )
                            })?;
                            if args.is_empty() {
                                return Err(diag(
                                    source_path,
                                    source,
                                    a_start,
                                    "@enum_keyword(...) expects at least one option",
                                ));
                            }
                            enum_keyword_span = Some(a_start);
                            enum_keyword_options.clear();
                            allowed_override_vals.clear();
                            let mut next_val: i32 = 0;
                            for arg in args {
                                let Some((opt_name, opt_vals)) = parse_named_call_arg(arg.node()) else {
                                    return Err(diag(
                                        source_path,
                                        source,
                                        arg.span().start,
                                        "@enum_keyword option must be Ident or Ident(integer)",
                                    ));
                                };
                                let opt_int = if opt_vals.is_empty() {
                                    let v = next_val;
                                    next_val += 1;
                                    v
                                } else if opt_vals.len() == 1 {
                                    let v = expr_to_i32(opt_vals[0]).ok_or_else(|| {
                                        diag(
                                            source_path,
                                            source,
                                            arg.span().start,
                                            format!("@enum_keyword option '{opt_name}(...)' expects integer value"),
                                        )
                                    })?;
                                    next_val = v.saturating_add(1);
                                    v
                                } else {
                                    return Err(diag(
                                        source_path,
                                        source,
                                        arg.span().start,
                                        format!("@enum_keyword option '{opt_name}(...)' accepts at most 1 integer argument"),
                                    ));
                                };
                                if enum_keyword_options.iter().any(|o| o.name == opt_name) {
                                    return Err(diag(
                                        source_path,
                                        source,
                                        arg.span().start,
                                        format!("duplicate @enum_keyword option name '{opt_name}'"),
                                    ));
                                }
                                let variant_val = VariantValue::Int(opt_int);
                                if allowed_override_vals.contains(&variant_val) {
                                    return Err(diag(
                                        source_path,
                                        source,
                                        arg.span().start,
                                        format!("duplicate @enum_keyword integer value {opt_int}"),
                                    ));
                                }
                                let label = doc
                                    .option_labels
                                    .get(&opt_name)
                                    .cloned()
                                    .unwrap_or_else(|| opt_name.clone());
                                allowed_override_vals.push(variant_val.clone());
                                enum_keyword_options.push(UiKeywordOption {
                                    value: variant_val,
                                    name: opt_name,
                                    label,
                                });
                            }
                        }
                        "allowed" => {
                            for arg in ca.arguments.iter().flatten() {
                                if let Some(b) = expr_to_bool(arg.node()) {
                                    allowed_override_vals.push(VariantValue::Bool(b));
                                } else if let Some(i) = expr_to_i32(arg.node()) {
                                    allowed_override_vals.push(VariantValue::Int(i));
                                }
                            }
                        }
                        other => {
                            return Err(diag(
                                source_path,
                                source,
                                a_start,
                                format!("unknown declaration custom attribute '@{other}'"),
                            ));
                        }
                    }
                }

                if is_mat_tex {
                    if !matches!(d.kind, DeclarationKind::Var(_)) {
                        return Err(diag(source_path, source, decl_span.start, "@material_texture must decorate a `var`"));
                    }
                    let ty = d.ty.as_ref().ok_or_else(|| {
                        diag(source_path, source, decl_span.start, "@material_texture requires explicit texture type")
                    })?;
                    let dim = type_expr_to_texture_dim(ty).ok_or_else(|| {
                        diag(source_path, source, decl_span.start, format!("unsupported texture type '{ty}'"))
                    })?;
                    let binding = next_group1_binding;
                    next_group1_binding += 1;
                    // Strip original decl; re-emitted with auto `@group(1) @binding(binding)` in header.
                    blank_ranges.push((decl_span.start, decl_span.end));
                    if let Some(go) = doc.group_order {
                        group_orders.insert(group.clone(), go);
                    } else {
                        let next_ord = (group_orders.len() as i32) * 10;
                        group_orders.entry(group.clone()).or_insert(next_ord);
                    }
                    textures.push(ReflectedTexture {
                        name: name.clone(),
                        binding,
                        dim,
                        default_fallback,
                        expected_srgb,
                        sampler_ref,
                    });
                    ui_textures.push(UiTextureSchema {
                        name: name.clone(),
                        display_name: doc.display_name.unwrap_or(name),
                        group,
                        order,
                        tooltip: doc.tooltip.unwrap_or_default(),
                        channel_hints: doc.channel_hints,
                        bind_keyword,
                        hidden,
                        visible_if,
                    });
                } else if is_mat_sampler {
                    if !matches!(d.kind, DeclarationKind::Var(_)) {
                        return Err(diag(source_path, source, decl_span.start, "@material_sampler must decorate a `var`"));
                    }
                    let binding = next_group1_binding;
                    next_group1_binding += 1;
                    blank_ranges.push((decl_span.start, decl_span.end));
                    samplers.push(ReflectedSampler {
                        name,
                        binding,
                        default_desc: sampler_desc,
                    });
                } else if is_keyword || d.kind == DeclarationKind::Override {
                    for attr in &d.attributes {
                        if matches!(attr.node(), Attribute::Custom(_)) {
                            blank_ranges.push((attr.span().start, attr.span().end));
                        }
                    }
                    let is_bool = d
                        .ty
                        .as_ref()
                        .is_some_and(|t| t.ident.name().as_str() == "bool")
                        || d.initializer
                            .as_ref()
                            .is_some_and(|e| expr_to_bool(e.node()).is_some());
                    let default_value = if is_bool {
                        VariantValue::Bool(
                            d.initializer
                                .as_ref()
                                .and_then(|e| expr_to_bool(e.node()))
                                .unwrap_or(false),
                        )
                    } else {
                        VariantValue::Int(
                            d.initializer
                                .as_ref()
                                .and_then(|e| expr_to_i32(e.node()))
                                .unwrap_or(0),
                        )
                    };
                    if let Some(ek_span) = enum_keyword_span {
                        if is_bool {
                            return Err(diag(
                                source_path,
                                source,
                                ek_span,
                                "@enum_keyword can only decorate integer `override` keywords, not `bool`",
                            ));
                        }
                        if !allowed_override_vals.contains(&default_value) {
                            return Err(diag(
                                source_path,
                                source,
                                decl_span.start,
                                format!(
                                    "default value {:?} for @enum_keyword '{}' is not listed in its options",
                                    default_value, name
                                ),
                            ));
                        }
                    }
                    if allowed_override_vals.is_empty() {
                        if is_bool {
                            allowed_override_vals =
                                vec![VariantValue::Bool(false), VariantValue::Bool(true)];
                        } else {
                            allowed_override_vals = vec![default_value.clone()];
                        }
                    }
                    if is_keyword {
                        if !surface_option && !hidden {
                            if let Some(go) = doc.group_order {
                                group_orders.insert(group.clone(), go);
                            } else {
                                let next_ord = (group_orders.len() as i32) * 10;
                                group_orders.entry(group.clone()).or_insert(next_ord);
                            }
                        }
                        ui_keywords.push(UiKeywordSchema {
                            name: name.clone(),
                            display_name: doc.display_name.unwrap_or_else(|| name.clone()),
                            group,
                            order,
                            tooltip: doc.tooltip.unwrap_or_default(),
                            locked_for_children: lock_child || lock_static_switches,
                            default_value: default_value.clone(),
                            allowed_values: allowed_override_vals.clone(),
                            options: enum_keyword_options,
                            hidden,
                            visible_if,
                            surface_option,
                        });
                    }
                    keywords.push(KeywordDecl {
                        name,
                        is_bool,
                        default_value,
                        allowed_values: allowed_override_vals,
                        locked_for_children: lock_child || lock_static_switches,
                    });
                } else {
                    for attr in &d.attributes {
                        if matches!(attr.node(), Attribute::Custom(_)) {
                            blank_ranges.push((attr.span().start, attr.span().end));
                        }
                    }
                }
            }
            GlobalDeclaration::Function(func) => {
                let fn_name = func.ident.name().to_string();
                let mut is_hook_or_extra = false;
                match fn_name.as_str() {
                    "eval_surface" => {
                        hooks.eval_surface = true;
                        is_hook_or_extra = true;
                    }
                    "eval_vertex" => {
                        hooks.eval_vertex = true;
                        is_hook_or_extra = true;
                    }
                    "eval_alpha_clip" => {
                        hooks.eval_alpha_clip = true;
                        is_hook_or_extra = true;
                    }
                    "eval_custom_lighting" => {
                        hooks.eval_custom_lighting = true;
                        is_hook_or_extra = true;
                    }
                    "eval_post" => {
                        hooks.eval_post = true;
                        is_hook_or_extra = true;
                    }
                    _ => {}
                }
                for (a_start, ca) in custom_attrs(&func.attributes) {
                    match ca.name.as_str() {
                        "shader" => {
                            let doc = extract_adjacent_doc_meta(source, a_start);
                            if shader_attrs.category.is_none() {
                                shader_attrs.category = doc.category;
                            }
                            if let Some(args) = &ca.arguments {
                                parse_render_state_from_args(
                                    args,
                                    &mut default_render_state,
                                    &mut shading_model,
                                    Some(&mut shader_attrs),
                                    source_path,
                                    source,
                                    a_start,
                                )?;
                            }
                        }
                        "lock_static_switches" => lock_static_switches = true,
                        "pass" => {
                            let mut role: Option<String> = None;
                            let mut pass_name: Option<String> = None;
                            let mut vertex_arg: Option<String> = None;
                            let mut pass_state = MaterialRenderState::default();
                            let mut ignored_sm = None;
                            if let Some(args) = &ca.arguments {
                                for arg in args {
                                    if let Some((k, vals)) = parse_named_call_arg(arg.node()) {
                                        if k == "role" {
                                            if let Some(r) = vals.first().and_then(|e| expr_to_ident(e)) {
                                                role = Some(r);
                                            }
                                        } else if k == "name" {
                                            if let Some(n) = vals.first().and_then(|e| expr_to_ident(e)) {
                                                pass_name = Some(n);
                                            }
                                        } else if k == "vertex"
                                            && let Some(v) = vals.first().and_then(|e| expr_to_ident(e))
                                        {
                                            vertex_arg = Some(v);
                                        }
                                    }
                                }
                                parse_render_state_from_args(
                                    args,
                                    &mut pass_state,
                                    &mut ignored_sm,
                                    None,
                                    source_path,
                                    source,
                                    a_start,
                                )?;
                            }
                            let role = role.ok_or_else(|| {
                                diag(
                                    source_path,
                                    source,
                                    a_start,
                                    "@pass(...) requires role(<identifier>)",
                                )
                            })?;
                            let pass_name = pass_name.unwrap_or_else(|| role.clone());
                            let is_cs = func.attributes.iter().any(|a| matches!(a.node(), Attribute::Compute));
                            let is_fs = func.attributes.iter().any(|a| matches!(a.node(), Attribute::Fragment));
                            let is_vs = func.attributes.iter().any(|a| matches!(a.node(), Attribute::Vertex));
                            let (vertex_entry, fragment_entry, compute_entry) = if is_cs {
                                if vertex_arg.is_some() {
                                    return Err(diag(
                                        source_path,
                                        source,
                                        a_start,
                                        "@pass on @compute function cannot specify vertex(...)",
                                    ));
                                }
                                (None, None, Some(fn_name.clone()))
                            } else if is_fs {
                                (
                                    Some(vertex_arg.unwrap_or_else(|| "vertex_main".to_owned())),
                                    Some(fn_name.clone()),
                                    None,
                                )
                            } else if is_vs {
                                if vertex_arg.is_some() {
                                    return Err(diag(
                                        source_path,
                                        source,
                                        a_start,
                                        "@pass on @vertex function cannot specify vertex(...)",
                                    ));
                                }
                                (Some(fn_name.clone()), None, None)
                            } else {
                                return Err(diag(
                                    source_path,
                                    source,
                                    a_start,
                                    "@pass(...) must decorate a @vertex, @fragment, or @compute entry function",
                                ));
                            };
                            if explicit_passes.iter().any(|p| p.pass_name == pass_name) {
                                return Err(diag(
                                    source_path,
                                    source,
                                    a_start,
                                    format!("duplicate @pass name '{pass_name}'"),
                                ));
                            }
                            if explicit_passes.iter().any(|p| p.role == role) {
                                return Err(diag(
                                    source_path,
                                    source,
                                    a_start,
                                    format!("duplicate @pass role '{role}'"),
                                ));
                            }
                            explicit_passes.push(ExplicitPassDecl {
                                pass_name,
                                role,
                                vertex_entry,
                                fragment_entry,
                                compute_entry,
                                render_state: pass_state,
                            });
                        }
                        "extra_pass" => {
                            is_hook_or_extra = true;
                            let mut pass_name = fn_name.clone();
                            let mut ignored_sm = None;
                            let mut stage_hint: Option<String> = None;
                            if let Some(args) = &ca.arguments {
                                for arg in args {
                                    if let Some((k, vals)) = parse_named_call_arg(arg.node()) {
                                        if k == "name" {
                                            if let Some(n) = vals.first().and_then(|e| expr_to_ident(e)) {
                                                pass_name = n;
                                            }
                                        } else if k == "stage"
                                            && let Some(s) = vals.first().and_then(|e| expr_to_ident(e))
                                        {
                                            stage_hint = Some(s);
                                        }
                                    }
                                }
                            }
                            let entry = extra_passes_map.entry(pass_name.clone()).or_insert_with(|| {
                                ExtraPassEntry {
                                    desc: ExtraPassDesc {
                                        name: pass_name.clone(),
                                        role: format!("extra_{pass_name}"),
                                        render_state: MaterialRenderState::default(),
                                    },
                                    vertex_fn: None,
                                    fragment_fn: None,
                                }
                            });
                            if let Some(args) = &ca.arguments {
                                parse_render_state_from_args(
                                    args,
                                    &mut entry.desc.render_state,
                                    &mut ignored_sm,
                                    None,
                                    source_path,
                                    source,
                                    a_start,
                                )?;
                            }
                            let is_vs = stage_hint.as_deref() == Some("vertex")
                                || func.attributes.iter().any(|a| matches!(a.node(), Attribute::Vertex));
                            if is_vs {
                                entry.vertex_fn = Some(fn_name.clone());
                            } else {
                                entry.fragment_fn = Some(fn_name.clone());
                            }
                        }
                        other => {
                            return Err(diag(
                                source_path,
                                source,
                                a_start,
                                format!("unknown function custom attribute '@{other}'"),
                            ));
                        }
                    }
                }
                for attr in &func.attributes {
                    if matches!(attr.node(), Attribute::Custom(_)) {
                        blank_ranges.push((attr.span().start, attr.span().end));
                    }
                }
                if is_hook_or_extra {
                    // Remember functions whose `fn` keyword needs `public fn` so pass wrappers can call them.
                    public_fn_offsets.push((decl_span.start, decl_span.end));
                }
            }
            _ => {}
        }
    }

    // Validate custom sampler references
    let custom_sampler_names: HashMap<&str, u32> = samplers
        .iter()
        .map(|s| (s.name.as_str(), s.binding))
        .collect();
    for tex in &textures {
        if let SamplerRef::Custom(ref name) = tex.sampler_ref
            && !custom_sampler_names.contains_key(name.as_str())
        {
            return Err(diag(
                source_path,
                source,
                0,
                format!(
                    "texture '{}' references undeclared @material_sampler '{}'",
                    tex.name, name
                ),
            ));
        }
    }

    let resolved_domain = shader_attrs.domain.unwrap_or_else(|| {
        if !explicit_passes.is_empty() {
            let roles: Vec<&str> = explicit_passes.iter().map(|p| p.role.as_str()).collect();
            ShaderDomain::infer_from_roles(&roles)
        } else if hooks.eval_post {
            ShaderDomain::PostProcess
        } else {
            ShaderDomain::Surface
        }
    });
    if hooks.eval_post && resolved_domain != ShaderDomain::PostProcess {
        return Err(diag(
            source_path,
            source,
            0,
            format!(
                "`fn eval_post(...)` requires `@shader(domain(post_process))` (found domain '{}')",
                resolved_domain.as_str()
            ),
        ));
    }
    let is_eval_post =
        resolved_domain == ShaderDomain::PostProcess && hooks.eval_post && explicit_passes.is_empty();
    let resolved_hidden = shader_attrs
        .hidden
        .unwrap_or(!(resolved_domain.is_surface() || is_eval_post));
    let resolved_post_stage = if is_eval_post {
        Some(shader_attrs.post_stage.unwrap_or_default())
    } else {
        shader_attrs.post_stage
    };
    let resolved_post_order = if is_eval_post {
        shader_attrs.post_order.unwrap_or(100)
    } else {
        shader_attrs.post_order.unwrap_or(0)
    };
    let is_direct_non_surface = !explicit_passes.is_empty()
        || (!resolved_domain.is_surface()
            && !hooks.eval_surface
            && !hooks.eval_post
            && param_decls.is_empty()
            && textures.is_empty()
            && samplers.is_empty());

    let resolved_sm = if is_direct_non_surface || is_eval_post {
        shading_model.unwrap_or(ShadingModelId::Unlit)
    } else {
        shading_model.unwrap_or(ShadingModelId::DefaultLit)
    };
    if !is_direct_non_surface
        && !is_eval_post
        && resolved_sm == ShadingModelId::CustomForward
        && !hooks.eval_custom_lighting
    {
        return Err(diag(
            source_path,
            source,
            0,
            "shading_model(custom_forward) requires `fn eval_custom_lighting(...) -> vec4<f32>`",
        ));
    }

    let layout = MaterialLayout::build(&param_decls, textures, samplers).map_err(|e| {
        diag(source_path, source, 0, format!("material layout build failed: {e}"))
    })?;

    let mut post_inputs = PostInputUsage::default();
    let (cleaned_wesl, header_line_offset) = if is_direct_non_surface {
        let mut cleaned_body = source.as_bytes().to_vec();
        for (s, e) in blank_ranges {
            blank_preserving_newlines(&mut cleaned_body, s, e);
        }
        let cleaned_body = String::from_utf8(cleaned_body).map_err(|e| {
            diag(source_path, source, 0, format!("utf-8 error: {e}"))
        })?;
        (cleaned_body, 0u32)
    } else {
        // Hoist global directives and WESL imports above the auto-generated `@group(1)` Material ABI
        // while blanking their original spans (preserving newlines) so every user declaration keeps an
        // exact `original_line + header_line_offset` mapping.
        let first_decl_start = tu
            .global_declarations
            .first()
            .map_or(source.len(), |d| d.span().start);
        let mut hoisted_top = String::new();
        for (s, e) in find_top_directive_and_import_spans(source, first_decl_start) {
            hoisted_top.push_str(source[s..e].trim());
            hoisted_top.push('\n');
            blank_ranges.push((s, e));
        }

        // Synthesize cleaned WESL preserving line numbers of user code!
        let mut cleaned_body = source.as_bytes().to_vec();
        for (s, e) in blank_ranges {
            blank_preserving_newlines(&mut cleaned_body, s, e);
        }
        let mut cleaned_body = String::from_utf8(cleaned_body).map_err(|e| {
            diag(source_path, source, 0, format!("utf-8 error: {e}"))
        })?;
        if is_eval_post {
            post_inputs = detect_post_input_usage(&cleaned_body);
        }
        // Promote hook / extra_pass functions to `public fn` (in reverse offset order so offsets stay valid,
        // without inserting any newlines so line numbers remain 1-to-1).
        public_fn_offsets.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
        for (start, end) in public_fn_offsets {
            let slice = &cleaned_body[start..end.min(cleaned_body.len())];
            if let Some(rel) = slice.find("fn ") {
                let before = slice[..rel].trim_end();
                if !before.ends_with("public") {
                    cleaned_body.insert_str(start + rel, "public ");
                }
            }
        }

        let mut header = String::new();
        header.push_str("// [falx-shader-build 2.0 auto-generated @group(1) Material ABI]\n");
        header.push_str(&hoisted_top);
        let auto_common_syms = [
            "user_globals",
            "sampler_linear_repeat",
            "sampler_linear_clamp",
            "sampler_nearest_clamp",
            "sampler_aniso_repeat",
        ];
        let missing_common: Vec<&str> = auto_common_syms
            .iter()
            .copied()
            .filter(|sym| !hoisted_top.contains(sym))
            .collect();
        if !missing_common.is_empty() {
            header.push_str(&format!(
                "import falx::scene_common::{{{}}};\n",
                missing_common.join(", ")
            ));
        }
        if is_eval_post {
            if !hoisted_top.contains("PostIn") {
                header.push_str("import falx::post_common::PostIn;\n");
            }
            let auto_post_syms = [
                "post_sample_scene",
                "post_sample_depth",
                "post_sample_linear_depth",
                "post_sample_world_pos",
                "post_sample_velocity",
                "post_sample_gbuffer_a",
            ];
            let missing_post: Vec<&str> = auto_post_syms
                .iter()
                .copied()
                .filter(|sym| !hoisted_top.contains(sym))
                .collect();
            if !missing_post.is_empty() {
                header.push_str(&format!(
                    "import falx::post_inputs::{{{}}};\n",
                    missing_post.join(", ")
                ));
            }
        }
        header.push_str("public struct MaterialParams {\n");
        if layout.params.is_empty() {
            header.push_str("    _falx_empty_pad: vec4<f32>,\n");
        } else {
            for p in &layout.params {
                header.push_str(&format!("    {}: {},\n", p.name, p.ty.wgsl_storage_type()));
            }
        }
        header.push_str("};\n");
        header.push_str(
            "@group(1) @binding(0) public var<storage, read> material_heap: array<vec4<u32>>;\n",
        );
        header.push_str("public fn falx_load_material(base_qword: u32) -> MaterialParams {\n");
        if layout.params.is_empty() {
            header.push_str("    let _falx_unused_base = base_qword;\n");
            header.push_str("    return MaterialParams(vec4<f32>(0.0));\n");
        } else {
            let mut needed_qwords: Vec<u32> = Vec::new();
            for p in &layout.params {
                let q = p.offset / 16;
                let count = if p.ty == ParamType::Mat4 { 4 } else { 1 };
                for dq in 0..count {
                    let qi = q + dq;
                    if !needed_qwords.contains(&qi) {
                        needed_qwords.push(qi);
                    }
                }
            }
            needed_qwords.sort_unstable();
            for q in &needed_qwords {
                header.push_str(&format!("    let _q{q} = material_heap[base_qword + {q}u];\n"));
            }
            header.push_str("    return MaterialParams(\n");
            for p in &layout.params {
                let q = p.offset / 16;
                let lane = match (p.offset % 16) / 4 {
                    0 => "x",
                    1 => "y",
                    2 => "z",
                    _ => "w",
                };
                let expr = match p.ty {
                    ParamType::F32 => format!("bitcast<f32>(_q{q}.{lane})"),
                    ParamType::I32 => format!("bitcast<i32>(_q{q}.{lane})"),
                    ParamType::U32 | ParamType::Bool => format!("_q{q}.{lane}"),
                    ParamType::Vec2 => {
                        let swiz = if (p.offset % 16) == 0 { "xy" } else { "zw" };
                        format!("bitcast<vec2<f32>>(_q{q}.{swiz})")
                    }
                    ParamType::Vec3 => format!("bitcast<vec3<f32>>(_q{q}.xyz)"),
                    ParamType::Vec4 => format!("bitcast<vec4<f32>>(_q{q})"),
                    ParamType::Mat4 => format!(
                        "mat4x4<f32>(bitcast<vec4<f32>>(_q{q}), bitcast<vec4<f32>>(_q{}), bitcast<vec4<f32>>(_q{}), bitcast<vec4<f32>>(_q{}))",
                        q + 1,
                        q + 2,
                        q + 3
                    ),
                };
                header.push_str(&format!("        {expr},\n"));
            }
            header.push_str("    );\n");
        }
        header.push_str("}\n");
        for t in &layout.textures {
            header.push_str(&format!(
                "@group(1) @binding({}) public var {}: {};\n",
                t.binding,
                t.name,
                t.dim.wgsl_type()
            ));
        }
        for s in &layout.samplers {
            header.push_str(&format!(
                "@group(1) @binding({}) public var {}: sampler;\n",
                s.binding, s.name
            ));
        }
        let offset = header.bytes().filter(|&b| b == b'\n').count() as u32;
        (format!("{header}{cleaned_body}"), offset)
    };

    let mut groups: Vec<UiGroupMeta> = group_orders
        .into_iter()
        .map(|(name, order)| UiGroupMeta { name, order })
        .collect();
    groups.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
    ui_params.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
    ui_textures.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
    ui_keywords.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));

    if !collected_errors.is_empty() {
        return Err(ShaderCompileDiagnostic::from_items(collected_errors));
    }

    let ui_schema = ShaderUiSchema {
        shader_uid,
        display_name: display_name.to_owned(),
        domain: resolved_domain,
        hidden: resolved_hidden,
        category: shader_attrs.category.clone(),
        post_stage: resolved_post_stage,
        post_order: resolved_post_order,
        shading_model: resolved_sm,
        lock_static_switches,
        default_render_state,
        groups,
        params: ui_params,
        textures: ui_textures,
        keywords: ui_keywords,
        custom_data: ui_custom_data,
    };

    Ok(ParsedSurfaceShader {
        source_path: source_path.to_owned(),
        cleaned_wesl,
        header_line_offset,
        domain: resolved_domain,
        hidden: resolved_hidden,
        category: shader_attrs.category,
        post_stage: resolved_post_stage,
        post_order: resolved_post_order,
        post_inputs,
        shading_model: resolved_sm,
        lock_static_switches,
        default_render_state,
        layout,
        ui_schema,
        keywords,
        hooks,
        extra_passes: extra_passes_map.into_values().collect(),
        explicit_passes,
    })
}
