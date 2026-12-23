//! Statically linked project code for players, or a loadable native gameplay module.
include!(env!("FALX_GAMEPLAY_GENERATED"));
const _: falx_runtime::gameplay::GameplayFactory = create;

#[cfg(feature = "module")]
#[unsafe(no_mangle)]
pub extern "C" fn falx_gameplay_abi() -> u32 {
    falx_runtime::gameplay::ABI
}

#[cfg(feature = "module")]
#[unsafe(no_mangle)]
pub extern "C" fn falx_gameplay_entry() -> *const () {
    create as falx_runtime::gameplay::GameplayFactory as *const ()
}

#[cfg(feature = "module")]
#[unsafe(no_mangle)]
pub extern "C" fn falx_gameplay_build() -> u64 {
    falx_runtime::gameplay::bridge::build_id()
}

#[cfg(all(windows, feature = "shared-runtime"))]
extern crate falx_engine;
