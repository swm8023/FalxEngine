//! The cloud player deliberately has no in-process interpreter fallback.
use super::rhai_host;
use crate::foundation::{Error, Result};

pub(super) fn invoke(id: u32, request: &serde_json::Value) -> Result<u32> {
    let bytes = serde_json::to_vec(request).map_err(|e| Error(e.to_string()))?;
    #[cfg(not(feature = "remote-gameplay"))]
    return falx_gameplay::invoke(id, &bytes, rhai_host::request).map_err(Error);

    #[cfg(feature = "remote-gameplay")]
    remote::invoke(id, &bytes)
}

#[cfg(all(feature = "remote-gameplay", not(target_arch = "wasm32")))]
pub use remote::install;

#[cfg(all(feature = "remote-gameplay", not(target_arch = "wasm32")))]
mod remote {
    use super::*;
    use crate::fileloader::release::{Session, digest};
    use crate::foundation::ensure;
    use crate::gameplay::abi;
    use libloading::Library;
    use std::{ffi::c_void, sync::OnceLock};

    struct Module {
        _library: Library,
        entry: abi::Entry,
        hash: String,
    }
    static MODULE: OnceLock<Module> = OnceLock::new();

    pub fn install(session: &Session) -> Result<()> {
        let o = &session.manifest.gameplay;
        if let Some(module) = MODULE.get() {
            return ensure(
                module.hash == o.hash,
                "Gameplay version changed during session",
            );
        }
        let bytes = session.object(o)?;
        let path = session
            .path(o)
            .with_extension(std::env::consts::DLL_EXTENSION);
        let reusable = std::fs::symlink_metadata(&path).is_ok_and(|meta| {
            meta.is_file()
                && meta.len() == o.size
                && (!cfg!(target_os = "android") || meta.permissions().readonly())
        });
        if !reusable || !std::fs::read(&path).is_ok_and(|b| b == bytes) {
            crate::fileloader::release::atomic_write(&path, &bytes)?;
        }
        let path = path.canonicalize()?;
        ensure(
            digest(&std::fs::read(&path)?) == o.hash,
            "Gameplay module verification failed",
        )?;
        let err = |e: libloading::Error| Error(format!("cannot load Gameplay module: {e}"));
        // The private cache entry has been verified against the signed, target-specific
        // release. Keep the library alive while any cached function pointer is callable.
        let module = unsafe {
            let library = Library::new(path).map_err(err)?;
            let version = library
                .get::<unsafe extern "C" fn() -> u32>(b"falx_gameplay_abi\0")
                .map_err(err)?;
            ensure(version() == abi::ABI, "Gameplay ABI mismatch")?;
            let entry = *library
                .get::<abi::Entry>(b"falx_gameplay_invoke\0")
                .map_err(err)?;
            Module {
                _library: library,
                entry,
                hash: o.hash.clone(),
            }
        };
        MODULE
            .set(module)
            .map_err(|_| Error("concurrent Gameplay module install".into()))
    }

    unsafe extern "C" fn request(ptr: *const u8, len: usize, dest: *mut c_void, sink: abi::Sink) {
        let result = rhai_host::request(unsafe { std::slice::from_raw_parts(ptr, len) });
        unsafe { sink(dest, result.as_ptr(), result.len()) };
    }

    pub(super) fn invoke(id: u32, data: &[u8]) -> Result<u32> {
        let module = MODULE
            .get()
            .ok_or_else(|| Error("Gameplay module missing".into()))?;
        let mut error = Vec::<u8>::new();
        let handle = unsafe {
            (module.entry)(
                id,
                data.as_ptr(),
                data.len(),
                request,
                (&mut error as *mut Vec<u8>).cast(),
                abi::receive,
            )
        };
        if handle == 0 {
            return Err(Error(String::from_utf8_lossy(&error).into_owned()));
        }
        Ok(handle)
    }
}

#[cfg(all(feature = "remote-gameplay", target_arch = "wasm32"))]
mod remote {
    use super::*;
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(catch, js_namespace=globalThis, js_name=falx_gameplay_invoke)]
        fn call(id: u32, data: &[u8]) -> std::result::Result<u32, JsValue>;
    }
    #[wasm_bindgen]
    pub fn falx_gameplay_request(data: &[u8]) -> Vec<u8> {
        rhai_host::request(data)
    }
    pub(super) fn invoke(id: u32, data: &[u8]) -> Result<u32> {
        call(id, data).map_err(|e| {
            Error(
                e.as_string()
                    .unwrap_or_else(|| "Gameplay module failed".into()),
            )
        })
    }
}
