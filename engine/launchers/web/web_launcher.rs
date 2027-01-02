#[cfg(target_arch = "wasm32")]
falx_runtime::export_browser_runtime!();

/// Pull UTF-8 JSON via engine_output_ptr/len. Byte and frame values are
/// decimal strings. Only a ready snapshot includes an asset budget and stats.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn engine_asset_residency() -> i32 {
    browser::write_asset_residency();
    0
}

#[cfg(all(feature = "project-gameplay", target_arch = "wasm32"))]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn install_project() -> Result<(), wasm_bindgen::JsValue> {
    falx_gameplay::install().map_err(|e| wasm_bindgen::JsValue::from_str(&e.0))
}
