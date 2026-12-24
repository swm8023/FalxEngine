#[path = "bevy_platform/mod.rs"]
pub mod base;
pub use base::{sync, thread, time};
#[cfg(not(target_arch = "wasm32"))]
pub mod http_server;
#[cfg(all(feature = "profiler", not(target_arch = "wasm32")))]
pub mod websocket;

#[cfg(target_arch = "wasm32")]
pub mod browser {
    use crate::foundation::{Error, Result};
    use std::{
        future::Future,
        pin::Pin,
        task::{Context, Poll},
    };
    #[wasm_bindgen::prelude::wasm_bindgen(raw_module = "./file-system.js")]
    unsafe extern "C" {
        fn fs_start(
            mount: u32,
            op: u32,
            path: *const u8,
            path_len: u32,
            offset: u32,
            length: u32,
            data: *const u8,
            data_len: u32,
            version: *const u8,
            version_len: u32,
        ) -> u32;
        fn fs_status(id: u32) -> i32;
        fn fs_copy(id: u32, out: *mut u8, capacity: u32) -> u32;
        fn fs_close(id: u32);
    }
    pub struct Request {
        id: u32,
    }
    impl Request {
        pub fn start(
            mount: u32,
            op: u32,
            path: &str,
            offset: u32,
            length: u32,
            data: &[u8],
            version: &str,
        ) -> Self {
            // The host copies request inputs before returning. Response bytes live until close.
            Self {
                id: fs_start(
                    mount,
                    op,
                    path.as_ptr(),
                    path.len() as u32,
                    offset,
                    length,
                    data.as_ptr(),
                    data.len() as u32,
                    version.as_ptr(),
                    version.len() as u32,
                ),
            }
        }
    }
    impl Future for Request {
        type Output = Result<Vec<u8>>;
        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let size = fs_status(self.id);
            if size == -1 {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            if size < -1 {
                let mut bytes = vec![0; 2048];
                let len = fs_copy(self.id, bytes.as_mut_ptr(), bytes.len() as u32);
                bytes.truncate(len.min(bytes.len() as u32) as usize);
                return Poll::Ready(Err(Error(String::from_utf8_lossy(&bytes).into_owned())));
            }
            if size > 16 * 1024 * 1024 {
                return Poll::Ready(Err(Error("host response exceeds limit".into())));
            }
            let mut bytes = vec![0; size as usize];
            let copied = fs_copy(self.id, bytes.as_mut_ptr(), bytes.len() as u32);
            if copied != size as u32 {
                return Poll::Ready(Err(Error("host response changed".into())));
            }
            Poll::Ready(Ok(bytes))
        }
    }
    impl Drop for Request {
        fn drop(&mut self) {
            fs_close(self.id);
        }
    }
}
