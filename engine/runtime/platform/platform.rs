#[path = "bevy_platform/mod.rs"]
pub mod base;
pub use base::{sync, thread, time};
#[cfg(not(target_arch = "wasm32"))]
pub mod http_server;
#[cfg(all(feature = "profiler", not(target_arch = "wasm32")))]
pub mod websocket;

/// Maximum single browser host response supported by chunked `fs_copy_chunk` (128 MiB,
/// matching `MAX_READ` in `engine/launchers/web/host/file-system.js`).
pub const HOST_RESPONSE_MAX_BYTES: usize = 128 * 1024 * 1024;
/// Per-call transfer chunk size for browser host -> Wasm memory copying (4 MiB).
pub const HOST_COPY_CHUNK_BYTES: usize = 4 * 1024 * 1024;

/// Copies a host buffer of `total_len` bytes into a contiguous `Vec<u8>` in bounded chunks,
/// removing the legacy 16 MiB single-response hard cap while validating bounds and truncation.
pub fn copy_in_chunks<F>(
    total_len: usize,
    chunk_size: usize,
    mut copy_chunk: F,
) -> crate::foundation::Result<Vec<u8>>
where
    F: FnMut(usize, &mut [u8]) -> usize,
{
    if total_len > HOST_RESPONSE_MAX_BYTES {
        return Err(crate::foundation::Error(format!(
            "host response ({total_len} bytes) exceeds {HOST_RESPONSE_MAX_BYTES}-byte limit"
        )));
    }
    let mut bytes = vec![0_u8; total_len];
    let step = chunk_size.max(1);
    let mut offset = 0usize;
    while offset < total_len {
        let want = (total_len - offset).min(step);
        let copied = copy_chunk(offset, &mut bytes[offset..offset + want]);
        if copied != want {
            return Err(crate::foundation::Error(
                "host response changed during chunked copy".into(),
            ));
        }
        offset += copied;
    }
    Ok(bytes)
}

#[cfg(target_arch = "wasm32")]
pub mod browser {
    use super::{HOST_COPY_CHUNK_BYTES, copy_in_chunks};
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
        fn fs_copy_chunk(id: u32, offset: u32, out: *mut u8, capacity: u32) -> u32;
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
            let total = size as usize;
            let id = self.id;
            let result = copy_in_chunks(total, HOST_COPY_CHUNK_BYTES, |offset, dst| {
                fs_copy_chunk(id, offset as u32, dst.as_mut_ptr(), dst.len() as u32) as usize
            });
            Poll::Ready(result)
        }
    }
    impl Drop for Request {
        fn drop(&mut self) {
            fs_close(self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_host_copy_handles_payloads_above_16_mib_and_rejects_truncation() {
        let total = 20 * 1024 * 1024 + 137;
        let mut chunks_seen = 0usize;
        let copied = copy_in_chunks(total, HOST_COPY_CHUNK_BYTES, |offset, dst| {
            chunks_seen += 1;
            for (i, b) in dst.iter_mut().enumerate() {
                *b = ((offset + i) & 0xFF) as u8;
            }
            dst.len()
        })
        .expect("20 MiB chunked copy must succeed");
        assert_eq!(copied.len(), total);
        assert_eq!(chunks_seen, 6);
        assert_eq!(copied[0], 0);
        assert_eq!(copied[total - 1], ((total - 1) & 0xFF) as u8);

        assert!(copy_in_chunks(HOST_RESPONSE_MAX_BYTES + 1, HOST_COPY_CHUNK_BYTES, |_, _| 0).is_err());
        assert!(copy_in_chunks(1024, 256, |_, dst| dst.len() - 1).is_err());
    }
}
