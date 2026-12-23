#[cfg(target_arch = "wasm32")]
falx_runtime::export_browser_runtime!();

#[cfg(all(feature = "project-gameplay", target_arch = "wasm32"))]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn install_project() {
    falx_runtime::gameplay::bridge::set_factory(Some(falx_gameplay::create));
}
