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
    let module = specialized.into_owned();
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
                    &dx12_options(bindings),
                    naga_stage(self.kind),
                    &self.entry,
                )?;
                let bytes = compile_dxil(root, path, &source, &entry, self.kind)?;
                (entry, ShaderArtifact::Dxil(bytes), Vec::new())
            }
            ShaderTarget::Vulkan => {
                let options = spirv_options(bindings);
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

fn buffer_fields(
    module: &naga::Module,
    ty: naga::Handle<naga::Type>,
    prefix: &str,
    offset: u32,
    fields: &mut Vec<BufferField>,
) {
    if let TypeInner::Struct { members, .. } = &module.types[ty].inner {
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
    } else if !prefix.is_empty() {
        fields.push(BufferField {
            name: prefix.into(),
            offset,
            ty: type_name(module, ty),
        });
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
