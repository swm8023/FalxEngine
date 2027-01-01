//! Automatic per-pass keyword scope inference, dead-branch constant folding,
//! per-variant `ShaderCapabilities` reflection (WPO / AlphaClip / PDO / ActiveParams / ActiveTextures),
//! and WebGPU 16-texture/16-sampler budget & uniformity validation.

use crate::frontend::{ParsedSurfaceShader, ShaderCompileDiagnostic, byte_offset_to_line_col};
use crate::synthesize::SynthesizedPass;
use falx_runtime::fileloader::{
    shader::{Binding, BindingKind, BufferField, EntryInput, Stage, VariantValue},
    shader_v2::{
        MaterialLayout, OpticalFieldRef, ShaderCapabilities, ShadingModelId, TransmissionCaps,
        VertexStreamMask,
    },
};
use naga::{
    AddressSpace, BuiltIn, Expression as NagaExpr, ImageClass, ImageDimension, ScalarKind,
    ShaderStage as NagaStage, Statement as NagaStmt, TypeInner,
};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use wesl::{
    CompileOptions, Compiler, Mangler,
    mangler::EscapeMangler,
    pass::{Feature, Features},
    resolver::Resolver,
    syntax::{Attribute, Expression as WeslExpr, GlobalDeclaration, ModulePath, Statement as WeslStmt, TranslationUnit},
};

pub const WEBGPU_MAX_SAMPLED_TEXTURES_PER_STAGE: usize = 16;
pub const WEBGPU_MAX_SAMPLERS_PER_STAGE: usize = 16;

/// Collects all identifier names referenced inside `@if(...)` / `@elif(...)` attributes
/// remaining in a stripped `TranslationUnit`.
fn collect_condcomp_identifiers(tu: &TranslationUnit) -> BTreeSet<String> {
    fn walk_expr(expr: &WeslExpr, out: &mut BTreeSet<String>) {
        match expr {
            WeslExpr::TypeOrIdentifier(t) => {
                let name = t.ident.name();
                if name.as_str() != "true" && name.as_str() != "false" {
                    out.insert(name.to_string());
                }
            }
            WeslExpr::Unary(u) => walk_expr(u.operand.node(), out),
            WeslExpr::Binary(b) => {
                walk_expr(b.left.node(), out);
                walk_expr(b.right.node(), out);
            }
            WeslExpr::Parenthesized(p) => walk_expr(p.expression.node(), out),
            WeslExpr::FunctionCall(c) => {
                for a in &c.arguments {
                    walk_expr(a.node(), out);
                }
            }
            _ => {}
        }
    }
    fn walk_attrs(attrs: &[wesl::syntax::Spanned<Attribute>], out: &mut BTreeSet<String>) {
        for attr in attrs {
            match attr.node() {
                Attribute::If(e) | Attribute::Elif(e) => walk_expr(e.node(), out),
                _ => {}
            }
        }
    }
    fn walk_stmt(stmt: &WeslStmt, out: &mut BTreeSet<String>) {
        match stmt {
            WeslStmt::Compound(c) => {
                walk_attrs(&c.attributes, out);
                for s in &c.statements {
                    walk_stmt(s.node(), out);
                }
            }
            WeslStmt::If(i) => {
                walk_attrs(&i.attributes, out);
                for s in &i.if_clause.body.statements {
                    walk_stmt(s.node(), out);
                }
                for e in &i.else_if_clauses {
                    walk_attrs(&e.attributes, out);
                    for s in &e.body.statements {
                        walk_stmt(s.node(), out);
                    }
                }
                if let Some(el) = &i.else_clause {
                    walk_attrs(&el.attributes, out);
                    for s in &el.body.statements {
                        walk_stmt(s.node(), out);
                    }
                }
            }
            WeslStmt::Switch(sw) => {
                walk_attrs(&sw.attributes, out);
                for c in &sw.clauses {
                    walk_attrs(&c.attributes, out);
                    for s in &c.body.statements {
                        walk_stmt(s.node(), out);
                    }
                }
            }
            WeslStmt::Loop(l) => {
                walk_attrs(&l.attributes, out);
                for s in &l.body.statements {
                    walk_stmt(s.node(), out);
                }
            }
            WeslStmt::For(f) => {
                walk_attrs(&f.attributes, out);
                for s in &f.body.statements {
                    walk_stmt(s.node(), out);
                }
            }
            WeslStmt::While(w) => {
                walk_attrs(&w.attributes, out);
                for s in &w.body.statements {
                    walk_stmt(s.node(), out);
                }
            }
            WeslStmt::Declaration(d) => walk_attrs(&d.attributes, out),
            WeslStmt::Assignment(a) => walk_attrs(&a.attributes, out),
            WeslStmt::Return(r) => walk_attrs(&r.attributes, out),
            WeslStmt::FunctionCall(c) => walk_attrs(&c.attributes, out),
            _ => {}
        }
    }
    let mut flags = BTreeSet::new();
    for decl in &tu.global_declarations {
        match decl.node() {
            GlobalDeclaration::Declaration(d) => walk_attrs(&d.attributes, &mut flags),
            GlobalDeclaration::Struct(s) => {
                walk_attrs(&s.attributes, &mut flags);
                for m in &s.members {
                    walk_attrs(&m.attributes, &mut flags);
                }
            }
            GlobalDeclaration::Function(f) => {
                walk_attrs(&f.attributes, &mut flags);
                for s in &f.body.statements {
                    walk_stmt(s.node(), &mut flags);
                }
            }
            _ => {}
        }
    }
    flags
}

/// Automatically infers the exact set of keywords (`@if` + `override`) reachable by a Pass's
/// vertex and fragment entry points (zero manual `validPassNames` required).
pub fn infer_pass_keyword_scope(
    resolver: &impl Resolver,
    pass_module: &ModulePath,
    pass: &SynthesizedPass,
    parsed: &ParsedSurfaceShader,
) -> std::result::Result<Vec<String>, ShaderCompileDiagnostic> {
    let mut stage_entries: Vec<(Stage, &str)> = vec![(Stage::Vertex, pass.vertex_entry.as_str())];
    if let Some(fs) = &pass.fragment_entry {
        stage_entries.push((Stage::Fragment, fs.as_str()));
    }
    infer_entries_keyword_scope(resolver, pass_module, &stage_entries, parsed)
}

/// Automatically infers the exact set of keywords (`@if` + `override`) reachable from an arbitrary
/// list of `(Stage, entry_name)` entry points (used by both Surface passes and non-Surface `@pass`es).
pub fn infer_entries_keyword_scope(
    resolver: &impl Resolver,
    pass_module: &ModulePath,
    stage_entries: &[(Stage, &str)],
    parsed: &ParsedSurfaceShader,
) -> std::result::Result<Vec<String>, ShaderCompileDiagnostic> {
    let keep: Vec<String> = stage_entries.iter().map(|(_, e)| (*e).to_owned()).collect();

    // Step 1: WESL AST reachability with `strip: true`, `keep: Some(pass_entries)`, `condcomp: false`
    // collects every `@if(...)` / `@elif(...)` flag reachable from this pass.
    let mut opts_ast = CompileOptions {
        strip: true,
        keep: Some(keep.clone()),
        keep_main: false,
        condcomp: false,
        ..Default::default()
    };
    opts_ast.features = Features {
        default: Feature::Keep,
        flags: std::collections::HashMap::new(),
    };
    let linked_ast = Compiler::new_with_resolver(opts_ast, resolver)
        .compile_module(pass_module)
        .map_err(|e| map_wesl_error(&parsed.source_path, parsed.header_line_offset, &e.to_string()))?;
    let mut inferred = collect_condcomp_identifiers(&linked_ast.syntax);

    // Step 2: Compile a probe module with all discovered `@if` flags enabled so every override
    // inside reachable branches is visible to Naga `compact`.
    let mut probe_flags = std::collections::HashMap::new();
    for flag in &inferred {
        probe_flags.insert(flag.clone(), Feature::Enable);
    }
    let opts_probe = CompileOptions {
        strip: true,
        keep: Some(keep),
        keep_main: false,
        condcomp: true,
        features: Features {
            default: Feature::Disable,
            flags: probe_flags,
        },
        ..Default::default()
    };
    let mut linked_probe = Compiler::new_with_resolver(opts_probe, resolver)
        .compile_module(pass_module)
        .map_err(|e| map_wesl_error(&parsed.source_path, parsed.header_line_offset, &e.to_string()))?;
    linked_probe.syntax.sort_declarations();
    let wgsl = linked_probe.to_string();

    if let Ok(module) = naga::front::wgsl::parse_str(&wgsl) {
        for &(stage_kind, entry_name) in stage_entries {
            let stage = match stage_kind {
                Stage::Vertex => NagaStage::Vertex,
                Stage::Fragment => NagaStage::Fragment,
                Stage::Compute => NagaStage::Compute,
            };
            let mut selected = module.clone();
            selected
                .entry_points
                .retain(|ep| ep.stage == stage && ep.name == entry_name);
            if selected.entry_points.is_empty() {
                continue;
            }
            naga::compact::compact(&mut selected, naga::compact::KeepUnused::No);
            for (_, ov) in selected.overrides.iter() {
                if let Some(name) = &ov.name {
                    // Strip WESL module-mangling prefix if present, match against declared keywords.
                    if let Some(matched) = match_declared_keyword(name, parsed) {
                        inferred.insert(matched);
                    } else if parsed.domain.is_surface()
                        && (name == "USE_ALPHA_MASK" || name == "USE_PLANAR_CLIP")
                    {
                        inferred.insert(name.clone());
                    }
                }
            }
        }
    }

    Ok(inferred.into_iter().collect())
}

fn unmangle_wesl_ident(name: &str) -> String {
    // WESL `EscapeMangler` only prefixes cross-module imports with their root package namespace
    // (`falx_` or `package_`). Root-module globals with underscores (e.g. `inverse_vp`,
    // `deferred_params`, `scene_color`, `depth_tex`, `USE_ALPHA_MASK`) are unmangled and must
    // NOT be fed to `EscapeMangler::unmangle` (which would split `inverse_vp` -> `vp`).
    if !(name.starts_with("falx_") || name.starts_with("package_")) {
        return name.to_owned();
    }
    EscapeMangler
        .unmangle(name)
        .map(|(_, item)| item)
        .unwrap_or_else(|| name.to_owned())
}

fn match_declared_keyword(mangled: &str, parsed: &ParsedSurfaceShader) -> Option<String> {
    let raw = unmangle_wesl_ident(mangled);
    if parsed.keywords.iter().any(|k| k.name == raw) {
        return Some(raw);
    }
    None
}

pub fn map_wesl_error(source_path: &str, header_offset: u32, raw: &str) -> ShaderCompileDiagnostic {
    // Try extracting line:col from WESL/Naga diagnostic strings and adjusting by header_offset.
    let (line, col) = extract_line_col_from_msg(raw, header_offset);
    ShaderCompileDiagnostic {
        file: source_path.to_owned(),
        line,
        column: col,
        message: raw.to_owned(),
    }
}

fn extract_line_col_from_msg(msg: &str, header_offset: u32) -> (u32, u32) {
    // Matches patterns like `wgsl:12:5` or `line 12` or `:12:5:`
    for token in msg.split_whitespace() {
        let parts: Vec<&str> = token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != ':').split(':').collect();
        if parts.len() >= 2
            && let (Ok(l), Ok(c)) = (parts[parts.len() - 2].parse::<u32>(), parts[parts.len() - 1].parse::<u32>())
            && l > 0
        {
            return (l.saturating_sub(header_offset).max(1), c.max(1));
        }
    }
    (1, 1)
}

#[derive(Clone, Debug)]
pub struct SpecializedStageV2 {
    pub kind: Stage,
    pub entry: String,
    pub module: naga::Module,
    pub info: naga::valid::ModuleInfo,
    pub wgsl: String,
    pub constants: Vec<(String, f64)>,
    pub bindings: Vec<Binding>,
    pub inputs: Vec<EntryInput>,
    pub workgroup_size: [u32; 3],
    /// Metallic-channel `@material_texture` name reflected from pre-pruned `eval_surface` (when any).
    pub unpruned_metallic_texture: Option<String>,
}

fn naga_validator() -> naga::valid::Validator {
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
}

/// Evaluates constant boolean expressions (including integer `==`/`!=` comparisons on constants)
/// so both bool and int/enum keywords fold cleanly.
fn const_i64_expr(
    expr: naga::Handle<NagaExpr>,
    expressions: &naga::Arena<NagaExpr>,
    global_expressions: &naga::Arena<NagaExpr>,
    constants: &naga::Arena<naga::Constant>,
) -> Option<i64> {
    match &expressions[expr] {
        NagaExpr::Literal(naga::Literal::I32(v)) => Some(i64::from(*v)),
        NagaExpr::Literal(naga::Literal::U32(v)) => Some(i64::from(*v)),
        NagaExpr::Literal(naga::Literal::AbstractInt(v)) => Some(*v),
        NagaExpr::Constant(c) => match &global_expressions[constants[*c].init] {
            NagaExpr::Literal(naga::Literal::I32(v)) => Some(i64::from(*v)),
            NagaExpr::Literal(naga::Literal::U32(v)) => Some(i64::from(*v)),
            NagaExpr::Literal(naga::Literal::AbstractInt(v)) => Some(*v),
            _ => None,
        },
        _ => None,
    }
}

fn const_bool_expr(
    expr: naga::Handle<NagaExpr>,
    expressions: &naga::Arena<NagaExpr>,
    global_expressions: &naga::Arena<NagaExpr>,
    constants: &naga::Arena<naga::Constant>,
) -> Option<bool> {
    match &expressions[expr] {
        NagaExpr::Literal(naga::Literal::Bool(b)) => Some(*b),
        NagaExpr::Constant(c) => match &global_expressions[constants[*c].init] {
            NagaExpr::Literal(naga::Literal::Bool(b)) => Some(*b),
            _ => None,
        },
        NagaExpr::Unary {
            op: naga::UnaryOperator::LogicalNot,
            expr: inner,
        } => const_bool_expr(*inner, expressions, global_expressions, constants).map(|b| !b),
        NagaExpr::Binary { op, left, right } => match op {
            naga::BinaryOperator::LogicalAnd => {
                let l = const_bool_expr(*left, expressions, global_expressions, constants);
                let r = const_bool_expr(*right, expressions, global_expressions, constants);
                match (l, r) {
                    (Some(false), _) | (_, Some(false)) => Some(false),
                    (Some(true), Some(true)) => Some(true),
                    _ => None,
                }
            }
            naga::BinaryOperator::LogicalOr => {
                let l = const_bool_expr(*left, expressions, global_expressions, constants);
                let r = const_bool_expr(*right, expressions, global_expressions, constants);
                match (l, r) {
                    (Some(true), _) | (_, Some(true)) => Some(true),
                    (Some(false), Some(false)) => Some(false),
                    _ => None,
                }
            }
            naga::BinaryOperator::Equal => {
                if let (Some(l), Some(r)) = (
                    const_i64_expr(*left, expressions, global_expressions, constants),
                    const_i64_expr(*right, expressions, global_expressions, constants),
                ) {
                    Some(l == r)
                } else {
                    None
                }
            }
            naga::BinaryOperator::NotEqual => {
                if let (Some(l), Some(r)) = (
                    const_i64_expr(*left, expressions, global_expressions, constants),
                    const_i64_expr(*right, expressions, global_expressions, constants),
                ) {
                    Some(l != r)
                } else {
                    None
                }
            }
            _ => None,
        },
        _ => None,
    }
}

fn prune_block_v2(
    block: &mut naga::Block,
    expressions: &naga::Arena<NagaExpr>,
    global_expressions: &naga::Arena<NagaExpr>,
    constants: &naga::Arena<naga::Constant>,
) {
    let mut out = naga::Block::new();
    for (stmt, span) in block.span_iter().map(|(s, sp)| (s.clone(), *sp)) {
        match stmt {
            NagaStmt::If {
                condition,
                mut accept,
                mut reject,
            } => {
                if let Some(cond) =
                    const_bool_expr(condition, expressions, global_expressions, constants)
                {
                    let mut chosen = if cond { accept } else { reject };
                    prune_block_v2(&mut chosen, expressions, global_expressions, constants);
                    for (inner, inner_span) in chosen.span_iter() {
                        out.push(inner.clone(), *inner_span);
                    }
                } else {
                    prune_block_v2(&mut accept, expressions, global_expressions, constants);
                    prune_block_v2(&mut reject, expressions, global_expressions, constants);
                    out.push(
                        NagaStmt::If {
                            condition,
                            accept,
                            reject,
                        },
                        span,
                    );
                }
            }
            NagaStmt::Block(mut inner) => {
                prune_block_v2(&mut inner, expressions, global_expressions, constants);
                out.push(NagaStmt::Block(inner), span);
            }
            NagaStmt::Loop {
                mut body,
                mut continuing,
                break_if,
            } => {
                prune_block_v2(&mut body, expressions, global_expressions, constants);
                prune_block_v2(&mut continuing, expressions, global_expressions, constants);
                out.push(
                    NagaStmt::Loop {
                        body,
                        continuing,
                        break_if,
                    },
                    span,
                );
            }
            NagaStmt::Switch {
                selector,
                mut cases,
            } => {
                if let Some(sel) =
                    const_i64_expr(selector, expressions, global_expressions, constants)
                {
                    let chosen_idx = cases
                        .iter()
                        .position(|c| match c.value {
                            naga::SwitchValue::I32(v) => i64::from(v) == sel,
                            naga::SwitchValue::U32(v) => i64::from(v) == sel,
                            naga::SwitchValue::Default => false,
                        })
                        .or_else(|| {
                            cases
                                .iter()
                                .position(|c| matches!(c.value, naga::SwitchValue::Default))
                        });
                    if let Some(idx) = chosen_idx {
                        let c = &mut cases[idx];
                        prune_block_v2(&mut c.body, expressions, global_expressions, constants);
                        for (inner, inner_span) in c.body.span_iter() {
                            if !matches!(inner, NagaStmt::Break) {
                                out.push(inner.clone(), *inner_span);
                            }
                        }
                    }
                } else {
                    for case in &mut cases {
                        prune_block_v2(&mut case.body, expressions, global_expressions, constants);
                    }
                    out.push(NagaStmt::Switch { selector, cases }, span);
                }
            }
            other => out.push(other, span),
        }
    }
    *block = out;
}

pub fn prune_and_compact(module: &mut naga::Module) {
    let global_expressions = module.global_expressions.clone();
    let constants = module.constants.clone();
    for (_, func) in module.functions.iter_mut() {
        let expressions = func.expressions.clone();
        prune_block_v2(&mut func.body, &expressions, &global_expressions, &constants);
        // Clear `named_expressions` before `naga::compact`: Naga treats every named expression
        // as unconditionally alive, which both retains dead texture/param reads from pruned
        // branches and panics if a pruned `Call`'s `CallResult` references a compacted function.
        func.named_expressions.clear();
    }
    for ep in &mut module.entry_points {
        let expressions = ep.function.expressions.clone();
        prune_block_v2(
            &mut ep.function.body,
            &expressions,
            &global_expressions,
            &constants,
        );
        ep.function.named_expressions.clear();
    }
    for (_, c) in module.constants.iter_mut() {
        // Clear constant names so `naga::compact` strips unused specialized override constants
        // (Naga treats all named constants as unconditionally live), enabling exact Blake3 dedup
        // when outer branches prune nested keywords (e.g. USE_DETAIL=false pruning USE_DETAIL_NORMAL).
        c.name = None;
    }
    naga::compact::compact(module, naga::compact::KeepUnused::No);
}

/// Links, specializes (`@if` + `override`), prunes dead branches, compacts, validates WebGPU
/// texture/sampler budgets, and extracts exact bindings & inputs for one stage.
pub fn compile_specialized_stage(
    resolver: &impl Resolver,
    pass_module: &ModulePath,
    stage: Stage,
    entry: &str,
    values: &BTreeMap<String, VariantValue>,
    parsed: &ParsedSurfaceShader,
) -> std::result::Result<SpecializedStageV2, ShaderCompileDiagnostic> {
    let mut flags = std::collections::HashMap::new();
    for (k, v) in values {
        if let VariantValue::Bool(b) = v {
            flags.insert(k.clone(), if *b { Feature::Enable } else { Feature::Disable });
        }
    }
    let opts = CompileOptions {
        strip: true,
        keep: Some(vec![entry.to_owned()]),
        keep_main: false,
        condcomp: true,
        sourcemap: true,
        features: Features {
            default: Feature::Disable,
            flags,
        },
        ..Default::default()
    };
    let mut linked = Compiler::new_with_resolver(opts, resolver)
        .compile_module(pass_module)
        .map_err(|e| map_wesl_error(&parsed.source_path, parsed.header_line_offset, &e.to_string()))?;
    linked.syntax.sort_declarations();
    let linked_wgsl = linked.to_string();

    let raw_module = naga::front::wgsl::parse_str(&linked_wgsl).map_err(|e| {
        let msg = e.emit_to_string(&linked_wgsl);
        let (line, col) = e
            .location(&linked_wgsl)
            .map_or((1, 1), |loc| (loc.line_number.saturating_sub(parsed.header_line_offset).max(1), loc.line_position.max(1)));
        ShaderCompileDiagnostic {
            file: parsed.source_path.clone(),
            line,
            column: col,
            message: format!("WGSL parse error in {entry}: {msg}"),
        }
    })?;

    let naga_stage = match stage {
        Stage::Vertex => NagaStage::Vertex,
        Stage::Fragment => NagaStage::Fragment,
        Stage::Compute => NagaStage::Compute,
    };
    let mut selected = raw_module;
    selected
        .entry_points
        .retain(|ep| ep.stage == naga_stage && ep.name == entry);
    if selected.entry_points.is_empty() {
        return Err(ShaderCompileDiagnostic {
            file: parsed.source_path.clone(),
            line: 1,
            column: 1,
            message: format!("missing {stage:?} entry point '{entry}'"),
        });
    }
    naga::compact::compact(&mut selected, naga::compact::KeepUnused::No);

    // Map override values (both raw & WESL-mangled names).
    let mut override_map: naga::back::PipelineConstants = Default::default();
    let mut constants = Vec::new();
    for (_, ov) in selected.overrides.iter() {
        let key = ov
            .id
            .map_or_else(|| ov.name.clone().unwrap_or_default(), |id| id.to_string());
        let matched_name = ov
            .name
            .as_deref()
            .and_then(|n| {
                if values.contains_key(n) {
                    Some(n.to_owned())
                } else {
                    match_declared_keyword(n, parsed)
                }
            });
        if let Some(name) = matched_name
            && let Some(val) = values.get(&name)
        {
            let numeric = match val {
                VariantValue::Bool(b) => if *b { 1.0 } else { 0.0 },
                VariantValue::Int(i) => f64::from(*i),
                VariantValue::Enum(_) => 0.0,
            };
            override_map.insert(key.clone(), numeric);
            constants.push((key, numeric));
        }
    }

    let info_pre = naga_validator().validate(&selected).map_err(|e| {
        let msg = e.emit_to_string(&linked_wgsl);
        let (line, col) = extract_line_col_from_msg(&msg, parsed.header_line_offset);
        ShaderCompileDiagnostic {
            file: parsed.source_path.clone(),
            line,
            column: col,
            message: format!("WGSL validation error in {entry}: {msg}"),
        }
    })?;

    let unpruned_metallic_texture = if stage == Stage::Fragment {
        detect_metallic_texture(parsed, &selected)
    } else {
        None
    };

    let (specialized, _) = naga::back::pipeline_constants::process_overrides(
        &selected,
        &info_pre,
        None,
        &override_map,
    )
    .map_err(|e| ShaderCompileDiagnostic {
        file: parsed.source_path.clone(),
        line: 1,
        column: 1,
        message: format!("override specialization error in {entry}: {e}"),
    })?;
    let mut module = specialized.into_owned();
    prune_and_compact(&mut module);
    let info = naga_validator().validate(&module).map_err(|e| {
        let msg = e.emit_to_string(&linked_wgsl);
        let (line, col) = extract_line_col_from_msg(&msg, parsed.header_line_offset);
        ShaderCompileDiagnostic {
            file: parsed.source_path.clone(),
            line,
            column: col,
            message: format!("post-prune validation error in {entry}: {msg}"),
        }
    })?;

    let bindings = reflect_stage_bindings(&module, &info, stage, &parsed.source_path)?;
    // Enforce WebGPU baseline texture & sampler stage budgets with clear diagnostics.
    let sampled_tex_count = bindings
        .iter()
        .filter(|b| {
            matches!(
                b.kind,
                BindingKind::Texture2D
                    | BindingKind::Texture2DArray
                    | BindingKind::Texture3D
                    | BindingKind::TextureCube
                    | BindingKind::DepthTexture2D
            )
        })
        .count();
    if sampled_tex_count > WEBGPU_MAX_SAMPLED_TEXTURES_PER_STAGE {
        let (line, col) = byte_offset_to_line_col(&parsed.cleaned_wesl, 0);
        return Err(ShaderCompileDiagnostic {
            file: parsed.source_path.clone(),
            line: line.saturating_sub(parsed.header_line_offset).max(1),
            column: col,
            message: format!(
                "stage '{entry}' uses {sampled_tex_count} sampled textures, exceeding WebGPU baseline limit of {WEBGPU_MAX_SAMPLED_TEXTURES_PER_STAGE} (pack into texture_2d_array or gate unused maps with static @keyword)"
            ),
        });
    }
    let sampler_count = bindings
        .iter()
        .filter(|b| matches!(b.kind, BindingKind::Sampler | BindingKind::ComparisonSampler))
        .count();
    if sampler_count > WEBGPU_MAX_SAMPLERS_PER_STAGE {
        return Err(ShaderCompileDiagnostic {
            file: parsed.source_path.clone(),
            line: 1,
            column: 1,
            message: format!(
                "stage '{entry}' uses {sampler_count} samplers, exceeding WebGPU baseline limit of {WEBGPU_MAX_SAMPLERS_PER_STAGE} (reuse @group(0) static samplers)"
            ),
        });
    }

    let mut inputs = Vec::new();
    let workgroup_size = module.entry_points[0].workgroup_size;
    for arg in &module.entry_points[0].function.arguments {
        collect_entry_inputs(&module, arg.ty, arg.binding.as_ref(), &mut inputs);
    }
    inputs.sort_by_key(|i| i.location);

    // Emit canonical post-pruned WGSL string for Blake3 deduplication & WebGPU backend.
    // Because `process_overrides` + `prune_and_compact` already specialized and stripped all
    // `override` declarations from `module`, WebGPU must receive empty pipeline `constants`.
    let (canonical_wgsl, stage_constants) = match naga::back::wgsl::write_string(
        &module,
        &info,
        naga::back::wgsl::WriterFlags::empty(),
    ) {
        Ok(wgsl) => (wgsl, Vec::new()),
        Err(_) => (linked_wgsl, constants),
    };

    Ok(SpecializedStageV2 {
        kind: stage,
        entry: entry.to_owned(),
        module,
        info,
        wgsl: canonical_wgsl,
        constants: stage_constants,
        bindings,
        inputs,
        workgroup_size,
        unpruned_metallic_texture,
    })
}

fn reflect_stage_bindings(
    module: &naga::Module,
    info: &naga::valid::ModuleInfo,
    stage: Stage,
    path: &str,
) -> std::result::Result<Vec<Binding>, ShaderCompileDiagnostic> {
    let active = info.get_entry_point(0);
    let mut layouter = naga::proc::Layouter::default();
    layouter.update(module.to_ctx()).map_err(|e| ShaderCompileDiagnostic {
        file: path.to_owned(),
        line: 1,
        column: 1,
        message: format!("layout error: {e}"),
    })?;
    let mut out = Vec::new();
    for (handle, var) in module.global_variables.iter() {
        let Some(binding) = var.binding.filter(|_| !active[handle].is_empty()) else {
            continue;
        };
        let inner = &module.types[var.ty].inner;
        let kind = match (var.space, inner) {
            (AddressSpace::Uniform, _) => BindingKind::Uniform,
            (AddressSpace::Storage { access }, _) => BindingKind::Storage {
                read_only: !access.intersects(naga::StorageAccess::STORE | naga::StorageAccess::ATOMIC),
            },
            (AddressSpace::Handle, TypeInner::Sampler { comparison: false }) => BindingKind::Sampler,
            (AddressSpace::Handle, TypeInner::Sampler { comparison: true }) => BindingKind::ComparisonSampler,
            (
                AddressSpace::Handle,
                TypeInner::Image {
                    dim: ImageDimension::D2,
                    arrayed: false,
                    class: ImageClass::Depth { multi: false },
                },
            ) => BindingKind::DepthTexture2D,
            (
                AddressSpace::Handle,
                TypeInner::Image {
                    dim: ImageDimension::Cube,
                    arrayed: false,
                    class: ImageClass::Sampled { kind: ScalarKind::Float, multi: false },
                },
            ) => BindingKind::TextureCube,
            (
                AddressSpace::Handle,
                TypeInner::Image {
                    dim: ImageDimension::D2,
                    arrayed: false,
                    class: ImageClass::Sampled { kind: ScalarKind::Float, multi: false },
                },
            ) => BindingKind::Texture2D,
            (
                AddressSpace::Handle,
                TypeInner::Image {
                    dim: ImageDimension::D2,
                    arrayed: true,
                    class: ImageClass::Sampled { kind: ScalarKind::Float, multi: false },
                },
            ) => BindingKind::Texture2DArray,
            (
                AddressSpace::Handle,
                TypeInner::Image {
                    dim: ImageDimension::D3,
                    arrayed: false,
                    class: ImageClass::Sampled { kind: ScalarKind::Float, multi: false },
                },
            ) => BindingKind::Texture3D,
            _ => {
                return Err(ShaderCompileDiagnostic {
                    file: path.to_owned(),
                    line: 1,
                    column: 1,
                    message: format!("unsupported WGSL binding {}:{}", binding.group, binding.binding),
                });
            }
        };
        let minimum_size = matches!(kind, BindingKind::Uniform | BindingKind::Storage { .. })
            .then(|| layouter[var.ty].size);
        let mut fields = Vec::new();
        reflect_buffer_fields(module, var.ty, "", 0, &mut fields);
        out.push(Binding {
            group: binding.group,
            binding: binding.binding,
            name: var
                .name
                .as_deref()
                .map(unmangle_wesl_ident)
                .unwrap_or_default(),
            kind,
            stages: vec![stage],
            minimum_size,
            fields,
        });
    }
    out.sort_by_key(|b| (b.group, b.binding));
    Ok(out)
}

fn reflect_buffer_fields(
    module: &naga::Module,
    ty: naga::Handle<naga::Type>,
    prefix: &str,
    offset: u32,
    fields: &mut Vec<BufferField>,
) {
    match &module.types[ty].inner {
        TypeInner::Struct { members, .. } => {
            for member in members {
                let Some(name) = &member.name else { continue };
                let full = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}.{name}")
                };
                reflect_buffer_fields(module, member.ty, &full, offset + member.offset, fields);
            }
        }
        TypeInner::Array { base, .. } if prefix.is_empty() => {
            reflect_buffer_fields(module, *base, "", offset, fields);
        }
        _ if !prefix.is_empty() => {
            fields.push(BufferField {
                name: prefix.to_owned(),
                offset,
                ty: format!("{:?}", module.types[ty].inner),
            });
        }
        _ => {}
    }
}

fn collect_entry_inputs(
    module: &naga::Module,
    ty: naga::Handle<naga::Type>,
    binding: Option<&naga::Binding>,
    inputs: &mut Vec<EntryInput>,
) {
    if let Some(naga::Binding::Location { location, .. }) = binding {
        inputs.push(EntryInput {
            location: *location,
            ty: format!("{:?}", module.types[ty].inner),
        });
    } else if binding.is_none()
        && let TypeInner::Struct { members, .. } = &module.types[ty].inner
    {
        for m in members {
            collect_entry_inputs(module, m.ty, m.binding.as_ref(), inputs);
        }
    }
}

fn block_has_kill(block: &naga::Block) -> bool {
    for stmt in block.iter() {
        match stmt {
            NagaStmt::Kill => return true,
            NagaStmt::Block(b) => {
                if block_has_kill(b) {
                    return true;
                }
            }
            NagaStmt::If { accept, reject, .. } => {
                if block_has_kill(accept) || block_has_kill(reject) {
                    return true;
                }
            }
            NagaStmt::Switch { cases, .. } => {
                if cases.iter().any(|c| block_has_kill(&c.body)) {
                    return true;
                }
            }
            NagaStmt::Loop {
                body, continuing, ..
            } if block_has_kill(body) || block_has_kill(continuing) => {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn module_has_kill(module: &naga::Module) -> bool {
    module.entry_points.iter().any(|ep| block_has_kill(&ep.function.body))
        || module.functions.iter().any(|(_, f)| block_has_kill(&f.body))
}

fn module_writes_frag_depth(module: &naga::Module) -> bool {
    let Some(ep) = module.entry_points.first() else {
        return false;
    };
    let Some(res) = &ep.function.result else {
        return false;
    };
    if matches!(res.binding, Some(naga::Binding::BuiltIn(BuiltIn::FragDepth))) {
        return true;
    }
    if let TypeInner::Struct { members, .. } = &module.types[res.ty].inner {
        return members
            .iter()
            .any(|m| matches!(m.binding, Some(naga::Binding::BuiltIn(BuiltIn::FragDepth))));
    }
    false
}

/// Checks if a post-prune `eval_vertex` function inside the compacted vertex module actually
/// computes non-zero `world_offset` (member 0 of `VertexOutput`).
fn expr_is_zero_vec3(
    expr: naga::Handle<NagaExpr>,
    expressions: &naga::Arena<NagaExpr>,
    global_expressions: &naga::Arena<NagaExpr>,
    constants: &naga::Arena<naga::Constant>,
) -> bool {
    match &expressions[expr] {
        NagaExpr::ZeroValue(_) => true,
        NagaExpr::Splat { value, .. } => expr_is_zero_scalar(*value, expressions, global_expressions, constants),
        NagaExpr::Compose { components, .. } => components
            .iter()
            .all(|c| expr_is_zero_scalar(*c, expressions, global_expressions, constants)),
        NagaExpr::Constant(c) => match &global_expressions[constants[*c].init] {
            NagaExpr::ZeroValue(_) => true,
            NagaExpr::Compose { components, .. } => components
                .iter()
                .all(|comp| matches!(global_expressions[*comp], NagaExpr::Literal(naga::Literal::F32(v)) if v == 0.0)),
            _ => false,
        },
        _ => false,
    }
}

fn expr_is_zero_scalar(
    expr: naga::Handle<NagaExpr>,
    expressions: &naga::Arena<NagaExpr>,
    global_expressions: &naga::Arena<NagaExpr>,
    constants: &naga::Arena<naga::Constant>,
) -> bool {
    match &expressions[expr] {
        NagaExpr::Literal(naga::Literal::F32(v)) => *v == 0.0,
        NagaExpr::Literal(naga::Literal::AbstractFloat(v)) => *v == 0.0,
        NagaExpr::Literal(naga::Literal::I32(0) | naga::Literal::U32(0) | naga::Literal::AbstractInt(0)) => true,
        NagaExpr::ZeroValue(_) => true,
        NagaExpr::Constant(c) => matches!(
            &global_expressions[constants[*c].init],
            NagaExpr::Literal(naga::Literal::F32(v)) if *v == 0.0
        ),
        _ => false,
    }
}

fn stmt_block_has_nonzero_wpo(
    block: &naga::Block,
    func: &naga::Function,
    module: &naga::Module,
) -> bool {
    for stmt in block.iter() {
        match stmt {
            NagaStmt::Store { pointer, value } => {
                // Check if storing to `.world_offset` (index 0 of VertexOutput) or whole VertexOutput.
                match &func.expressions[*pointer] {
                    NagaExpr::AccessIndex { index: 0, .. } => {
                        if !expr_is_zero_vec3(
                            *value,
                            &func.expressions,
                            &module.global_expressions,
                            &module.constants,
                        ) {
                            return true;
                        }
                    }
                    NagaExpr::LocalVariable(_) => {
                        // Assigning whole struct (e.g. `var out = default_vertex_output()`):
                        // only counts as WPO if value is NOT a Call to `default_vertex_output` or ZeroValue.
                        match &func.expressions[*value] {
                            NagaExpr::ZeroValue(_) => {}
                            NagaExpr::CallResult(callee) => {
                                let raw_name = module.functions[*callee].name.as_deref().unwrap_or("");
                                let name = unmangle_wesl_ident(raw_name);
                                if name != "default_vertex_output" {
                                    return true;
                                }
                            }
                            NagaExpr::Compose { components, .. } => {
                                if let Some(&first) = components.first()
                                    && !expr_is_zero_vec3(
                                        first,
                                        &func.expressions,
                                        &module.global_expressions,
                                        &module.constants,
                                    )
                                {
                                    return true;
                                }
                            }
                            _ => return true,
                        }
                    }
                    _ => {}
                }
            }
            NagaStmt::Return { value: Some(val) } => {
                if let NagaExpr::Compose { components, .. } = &func.expressions[*val]
                    && let Some(&first) = components.first()
                    && !expr_is_zero_vec3(
                        first,
                        &func.expressions,
                        &module.global_expressions,
                        &module.constants,
                    )
                {
                    return true;
                }
            }
            NagaStmt::Block(b) => {
                if stmt_block_has_nonzero_wpo(b, func, module) {
                    return true;
                }
            }
            NagaStmt::If { accept, reject, .. } => {
                if stmt_block_has_nonzero_wpo(accept, func, module)
                    || stmt_block_has_nonzero_wpo(reject, func, module)
                {
                    return true;
                }
            }
            NagaStmt::Switch { cases, .. } => {
                if cases
                    .iter()
                    .any(|c| stmt_block_has_nonzero_wpo(&c.body, func, module))
                {
                    return true;
                }
            }
            NagaStmt::Loop {
                body, continuing, ..
            } if stmt_block_has_nonzero_wpo(body, func, module)
                || stmt_block_has_nonzero_wpo(continuing, func, module) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn detect_has_wpo(parsed: &ParsedSurfaceShader, vs_module: &naga::Module) -> bool {
    if !parsed.hooks.eval_vertex {
        return false;
    }
    // Locate the surviving `eval_vertex` function inside the compacted vertex module.
    for (_, func) in vs_module.functions.iter() {
        let raw_name = func.name.as_deref().unwrap_or("");
        if unmangle_wesl_ident(raw_name) == "eval_vertex" {
            return stmt_block_has_nonzero_wpo(&func.body, func, vs_module);
        }
    }
    false
}

fn collect_active_material_params(
    module: &naga::Module,
    layout: &MaterialLayout,
    out: &mut BTreeSet<u16>,
) {
    let mut param_struct_types: HashSet<naga::Handle<naga::Type>> = HashSet::new();
    for (handle, ty) in module.types.iter() {
        if let Some(name) = &ty.name
            && unmangle_wesl_ident(name) == "MaterialParams"
            && matches!(ty.inner, TypeInner::Struct { .. })
        {
            param_struct_types.insert(handle);
        }
    }
    if param_struct_types.is_empty() {
        return;
    }

    let mut scan_fn = |func: &naga::Function| {
        for (_, expr) in func.expressions.iter() {
            if let NagaExpr::AccessIndex { base, index } = expr {
                // Determine if base resolves to MaterialParams struct (or pointer to it).
                if let Some(struct_ty) = resolve_struct_type(module, func, *base)
                    && param_struct_types.contains(&struct_ty)
                    && let TypeInner::Struct { members, .. } = &module.types[struct_ty].inner
                    && let Some(member) = members.get(*index as usize)
                    && let Some(m_name) = &member.name
                    && let Some(p_idx) = layout.param_index(m_name)
                {
                    out.insert(p_idx as u16);
                }
            }
        }
    };
    for (_, f) in module.functions.iter() {
        if f.name
            .as_deref()
            .is_some_and(|n| unmangle_wesl_ident(n) == "falx_load_material")
        {
            continue;
        }
        scan_fn(f);
    }
    for ep in &module.entry_points {
        scan_fn(&ep.function);
    }
}

fn resolve_struct_type(
    module: &naga::Module,
    func: &naga::Function,
    expr: naga::Handle<NagaExpr>,
) -> Option<naga::Handle<naga::Type>> {
    match &func.expressions[expr] {
        NagaExpr::FunctionArgument(i) => {
            let ty = func.arguments.get(*i as usize)?.ty;
            Some(unwrap_pointer(module, ty))
        }
        NagaExpr::LocalVariable(lv) => Some(unwrap_pointer(module, func.local_variables[*lv].ty)),
        NagaExpr::Load { pointer } => resolve_struct_type(module, func, *pointer),
        NagaExpr::Access { base, .. } | NagaExpr::AccessIndex { base, .. } => {
            let parent = resolve_struct_type(module, func, *base)?;
            match &module.types[parent].inner {
                TypeInner::Array { base: elem, .. } => Some(unwrap_pointer(module, *elem)),
                _ => None,
            }
        }
        NagaExpr::GlobalVariable(gv) => Some(unwrap_pointer(module, module.global_variables[*gv].ty)),
        NagaExpr::CallResult(callee) => module.functions[*callee]
            .result
            .as_ref()
            .map(|r| unwrap_pointer(module, r.ty)),
        _ => None,
    }
}

fn unwrap_pointer(module: &naga::Module, ty: naga::Handle<naga::Type>) -> naga::Handle<naga::Type> {
    match module.types[ty].inner {
        TypeInner::Pointer { base, .. } => base,
        _ => ty,
    }
}

fn expr_is_zero_f32(
    expr: naga::Handle<NagaExpr>,
    expressions: &naga::Arena<NagaExpr>,
    global_expressions: &naga::Arena<NagaExpr>,
    constants: &naga::Arena<naga::Constant>,
) -> bool {
    match &expressions[expr] {
        NagaExpr::ZeroValue(_) => true,
        NagaExpr::Literal(naga::Literal::F32(v)) => *v == 0.0,
        NagaExpr::Literal(naga::Literal::AbstractFloat(v)) => *v == 0.0,
        NagaExpr::Constant(c) => match &global_expressions[constants[*c].init] {
            NagaExpr::ZeroValue(_) => true,
            NagaExpr::Literal(naga::Literal::F32(v)) => *v == 0.0,
            NagaExpr::Literal(naga::Literal::AbstractFloat(v)) => *v == 0.0,
            _ => false,
        },
        _ => false,
    }
}

fn direct_material_param_ref(
    module: &naga::Module,
    func: &naga::Function,
    expr: naga::Handle<NagaExpr>,
    param_struct_types: &HashSet<naga::Handle<naga::Type>>,
) -> Option<OpticalFieldRef> {
    match &func.expressions[expr] {
        NagaExpr::AccessIndex { base, index } => {
            if let Some(struct_ty) = resolve_struct_type(module, func, *base)
                && param_struct_types.contains(&struct_ty)
                && let TypeInner::Struct { members, .. } = &module.types[struct_ty].inner
                && let Some(member) = members.get(*index as usize)
                && let Some(m_name) = &member.name
            {
                return Some(OpticalFieldRef {
                    param: m_name.clone(),
                    component: None,
                });
            }
            if let Some(mut inner) =
                direct_material_param_ref(module, func, *base, param_struct_types)
                && inner.component.is_none()
                && *index < 4
            {
                inner.component = Some(*index as u8);
                return Some(inner);
            }
            None
        }
        NagaExpr::Swizzle {
            vector, pattern, ..
        } => {
            let mut inner = direct_material_param_ref(module, func, *vector, param_struct_types)?;
            if inner.component.is_none() {
                inner.component = Some(pattern[0] as u8);
                return Some(inner);
            }
            None
        }
        NagaExpr::Load { pointer } => {
            direct_material_param_ref(module, func, *pointer, param_struct_types)
        }
        _ => None,
    }
}

type LocalStoresMap =
    std::collections::HashMap<naga::Handle<naga::LocalVariable>, Vec<naga::Handle<NagaExpr>>>;
type CallArgsMap = std::collections::HashMap<
    naga::Handle<NagaExpr>,
    (naga::Handle<naga::Function>, Vec<naga::Handle<NagaExpr>>),
>;

fn collect_local_stores_and_calls(
    block: &naga::Block,
    func: &naga::Function,
    local_stores: &mut LocalStoresMap,
    call_args: &mut CallArgsMap,
) {
    for stmt in block.iter() {
        match stmt {
            NagaStmt::Store { pointer, value } => {
                if let NagaExpr::LocalVariable(lv) = &func.expressions[*pointer] {
                    local_stores.entry(*lv).or_default().push(*value);
                } else if let NagaExpr::AccessIndex { base, .. } = &func.expressions[*pointer]
                    && let NagaExpr::LocalVariable(lv) = &func.expressions[*base]
                {
                    local_stores.entry(*lv).or_default().push(*value);
                }
            }
            NagaStmt::Call {
                function,
                arguments,
                result: Some(res),
            } => {
                call_args.insert(*res, (*function, arguments.clone()));
            }
            NagaStmt::Block(b) => collect_local_stores_and_calls(b, func, local_stores, call_args),
            NagaStmt::If { accept, reject, .. } => {
                collect_local_stores_and_calls(accept, func, local_stores, call_args);
                collect_local_stores_and_calls(reject, func, local_stores, call_args);
            }
            NagaStmt::Switch { cases, .. } => {
                for c in cases {
                    collect_local_stores_and_calls(&c.body, func, local_stores, call_args);
                }
            }
            NagaStmt::Loop {
                body, continuing, ..
            } => {
                collect_local_stores_and_calls(body, func, local_stores, call_args);
                collect_local_stores_and_calls(continuing, func, local_stores, call_args);
            }
            _ => {}
        }
    }
}

fn resolve_material_texture_name(
    parsed: &ParsedSurfaceShader,
    module: &naga::Module,
    gv: naga::Handle<naga::GlobalVariable>,
) -> Option<String> {
    let var = &module.global_variables[gv];
    if !matches!(module.types[var.ty].inner, TypeInner::Image { .. }) {
        return None;
    }
    if let Some(binding) = &var.binding
        && binding.group == 1
        && let Some(tex) = parsed
            .layout
            .textures
            .iter()
            .find(|t| t.binding == binding.binding)
    {
        return Some(tex.name.clone());
    }
    let raw = var.name.as_deref()?;
    let unmangled = unmangle_wesl_ident(raw);
    parsed
        .layout
        .textures
        .iter()
        .find(|t| t.name == unmangled)
        .map(|t| t.name.clone())
}

#[allow(clippy::too_many_arguments)]
fn trace_expr_param_and_texture(
    parsed: &ParsedSurfaceShader,
    module: &naga::Module,
    func: &naga::Function,
    expr: naga::Handle<NagaExpr>,
    param_struct_types: &HashSet<naga::Handle<naga::Type>>,
    local_stores: &LocalStoresMap,
    call_args: &CallArgsMap,
    visited: &mut HashSet<naga::Handle<NagaExpr>>,
    out_param: &mut Option<OpticalFieldRef>,
    out_tex: &mut Option<String>,
) {
    if !visited.insert(expr) {
        return;
    }
    if out_param.is_none()
        && let Some(pref) = direct_material_param_ref(module, func, expr, param_struct_types)
    {
        *out_param = Some(pref);
    }
    match &func.expressions[expr] {
        NagaExpr::GlobalVariable(gv) => {
            if out_tex.is_none() {
                *out_tex = resolve_material_texture_name(parsed, module, *gv);
            }
        }
        NagaExpr::LocalVariable(lv) => {
            if let Some(vals) = local_stores.get(lv) {
                for &v in vals {
                    trace_expr_param_and_texture(
                        parsed,
                        module,
                        func,
                        v,
                        param_struct_types,
                        local_stores,
                        call_args,
                        visited,
                        out_param,
                        out_tex,
                    );
                }
            }
        }
        NagaExpr::CallResult(_) => {
            if let Some((_callee, args)) = call_args.get(&expr) {
                for &arg in args {
                    trace_expr_param_and_texture(
                        parsed,
                        module,
                        func,
                        arg,
                        param_struct_types,
                        local_stores,
                        call_args,
                        visited,
                        out_param,
                        out_tex,
                    );
                }
            }
        }
        NagaExpr::Load { pointer } => {
            trace_expr_param_and_texture(
                parsed,
                module,
                func,
                *pointer,
                param_struct_types,
                local_stores,
                call_args,
                visited,
                out_param,
                out_tex,
            );
        }
        NagaExpr::AccessIndex { base, .. } | NagaExpr::Access { base, .. } => {
            trace_expr_param_and_texture(
                parsed,
                module,
                func,
                *base,
                param_struct_types,
                local_stores,
                call_args,
                visited,
                out_param,
                out_tex,
            );
        }
        NagaExpr::Swizzle { vector, .. } => {
            trace_expr_param_and_texture(
                parsed,
                module,
                func,
                *vector,
                param_struct_types,
                local_stores,
                call_args,
                visited,
                out_param,
                out_tex,
            );
        }
        NagaExpr::ImageSample { image, .. } | NagaExpr::ImageLoad { image, .. } => {
            trace_expr_param_and_texture(
                parsed,
                module,
                func,
                *image,
                param_struct_types,
                local_stores,
                call_args,
                visited,
                out_param,
                out_tex,
            );
        }
        NagaExpr::Binary { left, right, .. } => {
            trace_expr_param_and_texture(
                parsed,
                module,
                func,
                *left,
                param_struct_types,
                local_stores,
                call_args,
                visited,
                out_param,
                out_tex,
            );
            trace_expr_param_and_texture(
                parsed,
                module,
                func,
                *right,
                param_struct_types,
                local_stores,
                call_args,
                visited,
                out_param,
                out_tex,
            );
        }
        NagaExpr::Select { accept, reject, .. } => {
            trace_expr_param_and_texture(
                parsed,
                module,
                func,
                *accept,
                param_struct_types,
                local_stores,
                call_args,
                visited,
                out_param,
                out_tex,
            );
            trace_expr_param_and_texture(
                parsed,
                module,
                func,
                *reject,
                param_struct_types,
                local_stores,
                call_args,
                visited,
                out_param,
                out_tex,
            );
        }
        NagaExpr::Math {
            arg,
            arg1,
            arg2,
            arg3,
            ..
        } => {
            for e in std::iter::once(*arg)
                .chain(*arg1)
                .chain(*arg2)
                .chain(*arg3)
            {
                trace_expr_param_and_texture(
                    parsed,
                    module,
                    func,
                    e,
                    param_struct_types,
                    local_stores,
                    call_args,
                    visited,
                    out_param,
                    out_tex,
                );
            }
        }
        NagaExpr::Unary { expr: inner, .. }
        | NagaExpr::As { expr: inner, .. }
        | NagaExpr::Splat { value: inner, .. } => {
            trace_expr_param_and_texture(
                parsed,
                module,
                func,
                *inner,
                param_struct_types,
                local_stores,
                call_args,
                visited,
                out_param,
                out_tex,
            );
        }
        NagaExpr::Compose { components, .. } => {
            for &c in components {
                trace_expr_param_and_texture(
                    parsed,
                    module,
                    func,
                    c,
                    param_struct_types,
                    local_stores,
                    call_args,
                    visited,
                    out_param,
                    out_tex,
                );
            }
        }
        _ => {}
    }
}

fn collect_surface_field_stores(
    block: &naga::Block,
    module: &naga::Module,
    func: &naga::Function,
    surface_struct_types: &HashSet<naga::Handle<naga::Type>>,
    out: &mut Vec<(String, naga::Handle<NagaExpr>)>,
) {
    for stmt in block.iter() {
        match stmt {
            NagaStmt::Store { pointer, value } => {
                if let NagaExpr::AccessIndex { base, index } = &func.expressions[*pointer]
                    && let Some(struct_ty) = resolve_struct_type(module, func, *base)
                    && surface_struct_types.contains(&struct_ty)
                    && let TypeInner::Struct { members, .. } = &module.types[struct_ty].inner
                    && let Some(member) = members.get(*index as usize)
                    && let Some(m_name) = &member.name
                {
                    out.push((m_name.clone(), *value));
                }
            }
            NagaStmt::Block(b) => {
                collect_surface_field_stores(b, module, func, surface_struct_types, out);
            }
            NagaStmt::If { accept, reject, .. } => {
                collect_surface_field_stores(accept, module, func, surface_struct_types, out);
                collect_surface_field_stores(reject, module, func, surface_struct_types, out);
            }
            NagaStmt::Switch { cases, .. } => {
                for c in cases {
                    collect_surface_field_stores(&c.body, module, func, surface_struct_types, out);
                }
            }
            NagaStmt::Loop {
                body, continuing, ..
            } => {
                collect_surface_field_stores(body, module, func, surface_struct_types, out);
                collect_surface_field_stores(continuing, module, func, surface_struct_types, out);
            }
            _ => {}
        }
    }
}

fn find_eval_surface(module: &naga::Module) -> Option<&naga::Function> {
    module.functions.iter().find_map(|(_, func)| {
        let raw = func.name.as_deref().unwrap_or("");
        (unmangle_wesl_ident(raw) == "eval_surface").then_some(func)
    })
}

fn find_named_struct_types(
    module: &naga::Module,
    target_name: &str,
) -> HashSet<naga::Handle<naga::Type>> {
    module
        .types
        .iter()
        .filter_map(|(handle, ty)| {
            let name = ty.name.as_deref()?;
            (unmangle_wesl_ident(name) == target_name && matches!(ty.inner, TypeInner::Struct { .. }))
                .then_some(handle)
        })
        .collect()
}

fn detect_metallic_texture(
    parsed: &ParsedSurfaceShader,
    fs_module: &naga::Module,
) -> Option<String> {
    let func = find_eval_surface(fs_module)?;
    let surface_types = find_named_struct_types(fs_module, "SurfaceData");
    if surface_types.is_empty() {
        return None;
    }
    let param_types = find_named_struct_types(fs_module, "MaterialParams");
    let mut local_stores = std::collections::HashMap::new();
    let mut call_args = std::collections::HashMap::new();
    collect_local_stores_and_calls(&func.body, func, &mut local_stores, &mut call_args);
    let mut stores = Vec::new();
    collect_surface_field_stores(&func.body, fs_module, func, &surface_types, &mut stores);
    for (field, val) in stores {
        if field == "metallic" {
            let mut visited = HashSet::new();
            let mut p = None;
            let mut tex = None;
            trace_expr_param_and_texture(
                parsed,
                fs_module,
                func,
                val,
                &param_types,
                &local_stores,
                &call_args,
                &mut visited,
                &mut p,
                &mut tex,
            );
            if tex.is_some() {
                return tex;
            }
        }
    }
    None
}

fn detect_transmission_caps(
    parsed: &ParsedSurfaceShader,
    fs: &SpecializedStageV2,
) -> TransmissionCaps {
    let fs_module = &fs.module;
    let Some(func) = find_eval_surface(fs_module) else {
        return TransmissionCaps::default();
    };
    let surface_types = find_named_struct_types(fs_module, "SurfaceData");
    if surface_types.is_empty() {
        return TransmissionCaps::default();
    }
    let param_types = find_named_struct_types(fs_module, "MaterialParams");
    let mut local_stores = std::collections::HashMap::new();
    let mut call_args = std::collections::HashMap::new();
    collect_local_stores_and_calls(&func.body, func, &mut local_stores, &mut call_args);
    let mut stores = Vec::new();
    collect_surface_field_stores(&func.body, fs_module, func, &surface_types, &mut stores);

    let mut caps = TransmissionCaps::default();
    for (field, val) in &stores {
        if field == "transmission"
            && !expr_is_zero_f32(
                *val,
                &func.expressions,
                &fs_module.global_expressions,
                &fs_module.constants,
            )
        {
            caps.enabled = true;
            let mut visited = HashSet::new();
            let mut p = None;
            let mut t = None;
            trace_expr_param_and_texture(
                parsed,
                fs_module,
                func,
                *val,
                &param_types,
                &local_stores,
                &call_args,
                &mut visited,
                &mut p,
                &mut t,
            );
            if let Some(pref) = p
                && pref.component.is_none()
            {
                caps.amount_param = Some(pref.param);
            }
        }
    }
    if !caps.enabled {
        return TransmissionCaps::default();
    }

    for (field, val) in &stores {
        let mut visited = HashSet::new();
        let mut p = None;
        let mut tex = None;
        trace_expr_param_and_texture(
            parsed,
            fs_module,
            func,
            *val,
            &param_types,
            &local_stores,
            &call_args,
            &mut visited,
            &mut p,
            &mut tex,
        );
        match field.as_str() {
            "metallic" => {
                if let Some(pref) = p
                    && pref.component.is_none()
                {
                    caps.metallic_param = Some(pref.param);
                }
                if tex.is_some() {
                    caps.metallic_texture = tex;
                }
            }
            "ior" => {
                if let Some(pref) = p
                    && pref.component.is_none()
                {
                    caps.ior_param = Some(pref.param);
                }
            }
            "thickness" => caps.thickness_param = p,
            "attenuation_distance" => caps.attenuation_distance_param = p,
            "lens_radius" => caps.lens_radius_param = p,
            "dispersion" => caps.dispersion_param = p,
            _ => {}
        }
    }
    if caps.metallic_texture.is_none() {
        caps.metallic_texture = fs.unpruned_metallic_texture.clone();
    }
    caps
}

/// Reflects complete `ShaderCapabilities` from the post-pruned vertex + fragment stages.
pub fn reflect_variant_capabilities(
    parsed: &ParsedSurfaceShader,
    vs: &SpecializedStageV2,
    fs: Option<&SpecializedStageV2>,
    keyword_values: &BTreeMap<String, VariantValue>,
    is_transparent: bool,
    is_skinned: bool,
) -> ShaderCapabilities {
    let has_wpo = detect_has_wpo(parsed, &vs.module);
    let has_alpha_clip = fs.is_some_and(|f| module_has_kill(&f.module));
    let has_pdo = fs.is_some_and(|f| module_writes_frag_depth(&f.module));
    let transmission = fs
        .map(|f| detect_transmission_caps(parsed, f))
        .unwrap_or_default();

    let mut streams = 0u32;
    for inp in &vs.inputs {
        if inp.location < 9 {
            streams |= 1u32 << inp.location;
        }
    }

    let mut active_params_set = BTreeSet::new();
    collect_active_material_params(&vs.module, &parsed.layout, &mut active_params_set);
    if let Some(f) = fs {
        collect_active_material_params(&f.module, &parsed.layout, &mut active_params_set);
    }

    let mut active_tex_set = BTreeSet::new();
    for b in vs.bindings.iter().chain(fs.iter().flat_map(|f| f.bindings.iter())) {
        if b.group == 1
            && let Some(idx) = parsed
                .layout
                .textures
                .iter()
                .position(|t| t.binding == b.binding)
        {
            active_tex_set.insert(idx as u16);
        }
    }

    let mut shading_model = parsed.shading_model;
    if shading_model != ShadingModelId::CustomForward
        && let Some(VariantValue::Int(raw_id)) = keyword_values.get("SHADING_MODEL")
        && let Ok(id_u8) = u8::try_from(*raw_id)
        && id_u8 <= 7
        && let Ok(resolved) = ShadingModelId::from_u8(id_u8)
    {
        shading_model = resolved;
    }

    let mut caps = ShaderCapabilities {
        shading_model,
        supports_deferred: false,
        has_wpo,
        has_alpha_clip,
        has_pdo,
        needs_prev_frame: has_wpo || is_skinned,
        is_transparent,
        can_fallback_default_shadow_depth: false,
        can_fallback_default_velocity: false,
        vertex_streams: VertexStreamMask(streams),
        active_params: active_params_set.into_iter().collect(),
        active_textures: active_tex_set.into_iter().collect(),
        transmission,
    };
    caps.recompute_fallback_gates(is_skinned);
    caps
}
