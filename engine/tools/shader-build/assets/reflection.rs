use super::super::translate;
use super::{
    ShaderTarget,
    native::{compile_dxil, dx12_options, spirv_options},
    source::validator,
};
use crate::Result;
use falx_runtime::fileloader::shader::{
    Binding, BindingKind, BufferField, EntryInput, ShaderArtifact, ShaderStage, Stage,
};
use naga::{
    AddressSpace, ImageClass, ImageDimension, ScalarKind, ShaderStage as NagaStage, TypeInner,
};
use std::{collections::BTreeMap, path::Path};

pub(super) fn override_key(shader: &naga::Override) -> String {
    shader.id.map_or_else(
        || shader.name.clone().unwrap_or_default(),
        |id| id.to_string(),
    )
}

pub(super) struct Specialized {
    kind: Stage,
    entry: String,
    module: naga::Module,
    info: naga::valid::ModuleInfo,
    constants: Vec<(String, f64)>,
}

fn naga_stage(stage: Stage) -> NagaStage {
    match stage {
        Stage::Vertex => NagaStage::Vertex,
        Stage::Fragment => NagaStage::Fragment,
        Stage::Compute => NagaStage::Compute,
    }
}

pub(super) fn specialize(
    path: &str,
    module: &naga::Module,
    stage: Stage,
    entry: &str,
    constants: &BTreeMap<String, f64>,
) -> Result<Specialized> {
    let mut selected = module.clone();
    selected
        .entry_points
        .retain(|point| point.stage == naga_stage(stage) && point.name == entry);
    if selected.entry_points.is_empty() {
        return Err(format!("{path}: missing {stage:?} WGSL entry {entry}").into());
    }
    // Match WebGPU's entry-point scope when supplying specialization constants.
    naga::compact::compact(&mut selected, naga::compact::KeepUnused::No);
    let constants: Vec<_> = selected
        .overrides
        .iter()
        .filter_map(|(_, shader)| {
            let key = override_key(shader);
            constants.get(&key).map(|&value| (key, value))
        })
        .collect();
    let info = validator()
        .validate(&selected)
        .map_err(|error| format!("{path}: {entry}: {error}"))?;
    let (specialized, _) = naga::back::pipeline_constants::process_overrides(
        &selected,
        &info,
        None,
        &constants.iter().cloned().collect(),
    )
    .map_err(|error| format!("{path}: {entry}: {error}"))?;
    let mut module = specialized.into_owned();
    prune_constant_branches(&mut module);
    let info = validator()
        .validate(&module)
        .map_err(|error| format!("{path}: {entry}: {error}"))?;
    Ok(Specialized {
        kind: stage,
        entry: entry.into(),
        module,
        info,
        constants,
    })
}

impl Specialized {
    pub(super) fn bindings(&self, path: &str) -> Result<Vec<Binding>> {
        let active = self.info.get_entry_point(0);
        let mut layouter = naga::proc::Layouter::default();
        layouter
            .update(self.module.to_ctx())
            .map_err(|error| format!("{path}: {}: {error}", self.entry))?;
        let mut bindings = Vec::new();
        for (handle, variable) in self.module.global_variables.iter() {
            let Some(binding) = variable.binding.filter(|_| !active[handle].is_empty()) else {
                continue;
            };
            let inner = &self.module.types[variable.ty].inner;
            let kind = match (variable.space, inner) {
                (AddressSpace::Uniform, _) => BindingKind::Uniform,
                (AddressSpace::Storage { access }, _) => BindingKind::Storage {
                    read_only: !access
                        .intersects(naga::StorageAccess::STORE | naga::StorageAccess::ATOMIC),
                },
                (AddressSpace::Handle, TypeInner::Sampler { comparison: false }) => {
                    BindingKind::Sampler
                }
                (AddressSpace::Handle, TypeInner::Sampler { comparison: true }) => {
                    BindingKind::ComparisonSampler
                }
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
                        class:
                            ImageClass::Sampled {
                                kind: ScalarKind::Float,
                                multi: false,
                            },
                    },
                ) => BindingKind::TextureCube,
                (
                    AddressSpace::Handle,
                    TypeInner::Image {
                        dim: ImageDimension::D2,
                        arrayed: false,
                        class:
                            ImageClass::Sampled {
                                kind: ScalarKind::Float,
                                multi: false,
                            },
                    },
                ) => BindingKind::Texture2D,
                (
                    AddressSpace::Handle,
                    TypeInner::Image {
                        dim: ImageDimension::D2,
                        arrayed: true,
                        class:
                            ImageClass::Sampled {
                                kind: ScalarKind::Float,
                                multi: false,
                            },
                    },
                ) => BindingKind::Texture2DArray,
                (
                    AddressSpace::Handle,
                    TypeInner::Image {
                        dim: ImageDimension::D3,
                        arrayed: false,
                        class:
                            ImageClass::Sampled {
                                kind: ScalarKind::Float,
                                multi: false,
                            },
                    },
                ) => BindingKind::Texture3D,
                _ => {
                    return Err(format!(
                        "{path}: {}: unsupported WGSL binding {}:{}",
                        self.entry, binding.group, binding.binding
                    )
                    .into());
                }
            };
            let minimum_size = matches!(kind, BindingKind::Uniform | BindingKind::Storage { .. })
                .then(|| layouter[variable.ty].size);
            let mut fields = Vec::new();
            buffer_fields(&self.module, variable.ty, "", 0, &mut fields);
            bindings.push(Binding {
                group: binding.group,
                binding: binding.binding,
                name: variable.name.clone().unwrap_or_default(),
                kind,
                stages: vec![self.kind],
                minimum_size,
                fields,
            });
        }
        Ok(bindings)
    }

    pub(super) fn emit(
        self,
        root: &Path,
        path: &str,
        role: &str,
        source: &str,
        bindings: &[Binding],
        target: ShaderTarget,
    ) -> Result<ShaderStage> {
        let point = &self.module.entry_points[0];
        let workgroup_size = point.workgroup_size;
        let mut inputs = Vec::new();
        for arg in &point.function.arguments {
            collect_inputs(&self.module, arg.ty, arg.binding.as_ref(), &mut inputs);
        }
        inputs.sort_by_key(|input| input.location);
        let (entry, artifact, constants) = match target {
            ShaderTarget::Web => (
                self.entry,
                ShaderArtifact::Wgsl(source.into()),
                self.constants,
            ),
            ShaderTarget::Dx12 => {
                let (source, entry) = translate(
                    &self.module,
                    &self.info,
                    &dx12_options(role, bindings),
                    naga_stage(self.kind),
                    &self.entry,
                )?;
                let bytes = compile_dxil(root, path, &source, &entry, self.kind)?;
                (entry, ShaderArtifact::Dxil(bytes), Vec::new())
            }
            ShaderTarget::Vulkan => {
                let options = spirv_options(role, bindings);
                let pipeline = naga::back::spv::PipelineOptions {
                    shader_stage: naga_stage(self.kind),
                    entry_point: self.entry.clone(),
                };
                let words =
                    naga::back::spv::write_vec(&self.module, &self.info, &options, Some(&pipeline))
                        .map_err(|error| {
                            format!("{path}: {} Vulkan SPIR-V: {error}", self.entry)
                        })?;
                (self.entry, ShaderArtifact::Spirv(words), Vec::new())
            }
        };
        Ok(ShaderStage {
            kind: self.kind,
            entry,
            artifact,
            constants,
            inputs,
            workgroup_size,
        })
    }
}

fn scalar_name(scalar: naga::Scalar) -> &'static str {
    match (scalar.kind, scalar.width) {
        (ScalarKind::Bool, _) => "bool",
        (ScalarKind::Sint, 4) => "i32",
        (ScalarKind::Uint, 4) => "u32",
        (ScalarKind::Float, 4) => "f32",
        (ScalarKind::Float, 2) => "f16",
        _ => "unknown scalar",
    }
}

fn type_name(module: &naga::Module, ty: naga::Handle<naga::Type>) -> String {
    match module.types[ty].inner {
        TypeInner::Scalar(scalar) => scalar_name(scalar).into(),
        TypeInner::Vector { size, scalar } => format!("vec{}<{}>", size as u8, scalar_name(scalar)),
        TypeInner::Matrix {
            columns,
            rows,
            scalar,
        } => format!(
            "mat{}x{}<{}>",
            columns as u8,
            rows as u8,
            scalar_name(scalar)
        ),
        TypeInner::Array { base, size, .. } => match size {
            naga::ArraySize::Constant(n) => format!("array<{}, {}>", type_name(module, base), n),
            _ => format!("array<{}>", type_name(module, base)),
        },
        _ => module.types[ty]
            .name
            .clone()
            .unwrap_or_else(|| format!("{:?}", module.types[ty].inner)),
    }
}

fn const_bool_expr(
    expr: naga::Handle<naga::Expression>,
    expressions: &naga::Arena<naga::Expression>,
    global_expressions: &naga::Arena<naga::Expression>,
    constants: &naga::Arena<naga::Constant>,
) -> Option<bool> {
    match &expressions[expr] {
        naga::Expression::Literal(naga::Literal::Bool(b)) => Some(*b),
        naga::Expression::Constant(c) => match &global_expressions[constants[*c].init] {
            naga::Expression::Literal(naga::Literal::Bool(b)) => Some(*b),
            _ => None,
        },
        naga::Expression::Unary {
            op: naga::UnaryOperator::LogicalNot,
            expr: inner,
        } => const_bool_expr(*inner, expressions, global_expressions, constants).map(|b| !b),
        naga::Expression::Binary {
            op: naga::BinaryOperator::LogicalAnd,
            left,
            right,
        } => {
            let l = const_bool_expr(*left, expressions, global_expressions, constants);
            let r = const_bool_expr(*right, expressions, global_expressions, constants);
            match (l, r) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            }
        }
        naga::Expression::Binary {
            op: naga::BinaryOperator::LogicalOr,
            left,
            right,
        } => {
            let l = const_bool_expr(*left, expressions, global_expressions, constants);
            let r = const_bool_expr(*right, expressions, global_expressions, constants);
            match (l, r) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            }
        }
        _ => None,
    }
}

fn prune_block(
    block: &mut naga::Block,
    expressions: &naga::Arena<naga::Expression>,
    global_expressions: &naga::Arena<naga::Expression>,
    constants: &naga::Arena<naga::Constant>,
) {
    let mut out = naga::Block::new();
    for (stmt, span) in block.span_iter().map(|(s, sp)| (s.clone(), *sp)) {
        match stmt {
            naga::Statement::If {
                condition,
                mut accept,
                mut reject,
            } => {
                if let Some(cond) =
                    const_bool_expr(condition, expressions, global_expressions, constants)
                {
                    let mut chosen = if cond { accept } else { reject };
                    prune_block(&mut chosen, expressions, global_expressions, constants);
                    for (inner, inner_span) in chosen.span_iter() {
                        out.push(inner.clone(), *inner_span);
                    }
                } else {
                    prune_block(&mut accept, expressions, global_expressions, constants);
                    prune_block(&mut reject, expressions, global_expressions, constants);
                    out.push(
                        naga::Statement::If {
                            condition,
                            accept,
                            reject,
                        },
                        span,
                    );
                }
            }
            naga::Statement::Block(mut inner) => {
                prune_block(&mut inner, expressions, global_expressions, constants);
                out.push(naga::Statement::Block(inner), span);
            }
            naga::Statement::Loop {
                mut body,
                mut continuing,
                break_if,
            } => {
                prune_block(&mut body, expressions, global_expressions, constants);
                prune_block(&mut continuing, expressions, global_expressions, constants);
                out.push(
                    naga::Statement::Loop {
                        body,
                        continuing,
                        break_if,
                    },
                    span,
                );
            }
            naga::Statement::Switch {
                selector,
                mut cases,
            } => {
                for case in &mut cases {
                    prune_block(&mut case.body, expressions, global_expressions, constants);
                }
                out.push(naga::Statement::Switch { selector, cases }, span);
            }
            other => out.push(other, span),
        }
    }
    *block = out;
}

fn prune_constant_branches(module: &mut naga::Module) {
    let global_expressions = module.global_expressions.clone();
    let constants = module.constants.clone();
    for (_, func) in module.functions.iter_mut() {
        let expressions = func.expressions.clone();
        prune_block(&mut func.body, &expressions, &global_expressions, &constants);
    }
    for ep in &mut module.entry_points {
        let expressions = ep.function.expressions.clone();
        prune_block(
            &mut ep.function.body,
            &expressions,
            &global_expressions,
            &constants,
        );
    }
    naga::compact::compact(module, naga::compact::KeepUnused::No);
}

fn buffer_fields(
    module: &naga::Module,
    ty: naga::Handle<naga::Type>,
    prefix: &str,
    offset: u32,
    fields: &mut Vec<BufferField>,
) {
    match &module.types[ty].inner {
        TypeInner::Struct { members, .. } => {
            for member in members {
                let Some(name) = &member.name else {
                    continue;
                };
                let name = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}.{name}")
                };
                buffer_fields(module, member.ty, &name, offset + member.offset, fields);
            }
        }
        TypeInner::Array { base, .. } if prefix.is_empty() => {
            // Unwrap top-level storage buffer arrays (e.g. `array<Material>`, `array<Object>`)
            // so element struct fields are reflected for manifest property & ABI validation.
            buffer_fields(module, *base, "", offset, fields);
        }
        _ if !prefix.is_empty() => {
            fields.push(BufferField {
                name: prefix.into(),
                offset,
                ty: type_name(module, ty),
            });
        }
        _ => {}
    }
}

fn collect_inputs(
    module: &naga::Module,
    ty: naga::Handle<naga::Type>,
    binding: Option<&naga::Binding>,
    inputs: &mut Vec<EntryInput>,
) {
    if let Some(naga::Binding::Location { location, .. }) = binding {
        inputs.push(EntryInput {
            location: *location,
            ty: type_name(module, ty),
        });
    } else if binding.is_none()
        && let TypeInner::Struct { members, .. } = &module.types[ty].inner
    {
        for member in members {
            collect_inputs(module, member.ty, member.binding.as_ref(), inputs);
        }
    }
}
