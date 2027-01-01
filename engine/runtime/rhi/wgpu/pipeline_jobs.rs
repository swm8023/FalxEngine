//! A device-local request owns its shader modules and layout until the driver
//! finishes. A frame may stop using the key while work is outstanding.
use super::{GraphicsKey, compile_graphics};
use crate::foundation::{Error, Result};
use std::collections::HashMap;

#[cfg(not(target_arch = "wasm32"))]
use crate::foundation::tasks::{AsyncComputeTaskPool, Task, block_on};

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(super) struct PipelineJobs {
    pending: HashMap<GraphicsKey, Task<Result<wgpu::RenderPipeline>>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl PipelineJobs {
    pub(super) fn clear(&mut self) {
        self.pending.clear();
    }

    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        key: &GraphicsKey,
        layout: &wgpu::PipelineLayout,
        label: &str,
    ) -> Result<Option<wgpu::RenderPipeline>> {
        use std::collections::hash_map::Entry;

        match self.pending.entry(key.clone()) {
            Entry::Vacant(entry) => {
                let device = device.clone();
                let key = key.clone();
                let layout = layout.clone();
                let label = label.to_owned();
                entry.insert(AsyncComputeTaskPool::get().spawn(async move {
                    crate::profile_scope!(crate::profiler::MODULE_CPU, "RHI::CompileGraphics");
                    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
                    let pipeline = compile_graphics(&device, &key, &layout, &label);
                    // Keep both operations on the same native wgpu worker.
                    crate::filesystem::ready(async {
                        if let Some(err) = scope.pop().await {
                            Err(Error(format!("{label}: {err}")))
                        } else {
                            Ok(pipeline)
                        }
                    })
                }));
            }
            Entry::Occupied(entry) if entry.get().is_finished() => {
                return block_on(entry.remove()).map(Some);
            }
            _ => {}
        }
        Ok(None)
    }
}

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(raw_module = "./engine.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = prepareRenderPipeline)]
    fn prepare_web(
        device: &JsValue,
        ticket: &JsValue,
        create: &mut dyn FnMut(),
    ) -> std::result::Result<JsValue, JsValue>;
}

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
pub(super) struct PipelineJobs {
    pending: HashMap<GraphicsKey, JsValue>,
}

#[cfg(target_arch = "wasm32")]
impl PipelineJobs {
    pub(super) fn clear(&mut self) {
        self.pending.clear();
    }

    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        key: &GraphicsKey,
        layout: &wgpu::PipelineLayout,
        label: &str,
    ) -> Result<Option<wgpu::RenderPipeline>> {
        let Some(web) = device.as_webgpu() else {
            return Ok(Some(compile_graphics(device, key, layout, label)));
        };
        let ticket = self.pending.get(key).cloned().unwrap_or(JsValue::UNDEFINED);
        let mut raw = None;
        let next = prepare_web(web.as_ref(), &ticket, &mut || {
            raw = Some(compile_graphics(device, key, layout, label));
        });
        match next {
            Ok(job) if !job.is_undefined() => {
                if ticket.is_undefined() {
                    self.pending.insert(key.clone(), job);
                }
                Ok(None)
            }
            Ok(_) => {
                self.pending.remove(key);
                raw.map(Some)
                    .ok_or_else(|| Error(format!("{label}: WebGPU pipeline missing")))
            }
            Err(e) => {
                self.pending.remove(key);
                Err(Error(format!("{label}: WebGPU PSO {e:?}")))
            }
        }
    }
}
