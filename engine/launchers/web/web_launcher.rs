#[cfg(target_arch = "wasm32")]
falx_runtime::export_browser_runtime!();

#[cfg(all(feature = "project-gameplay", target_arch = "wasm32"))]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn install_project() -> Result<(), wasm_bindgen::JsValue> {
    falx_gameplay::install().map_err(|e| wasm_bindgen::JsValue::from_str(&e.0))
}
