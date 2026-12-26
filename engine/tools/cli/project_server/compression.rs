//! The encoders live in the CLI so Web and game runtimes carry no compressor.
use falx_runtime::platform::http_server::{HttpRequest, HttpResponse};
use ring::digest::{Digest, SHA256, digest};
use std::{io::Write, sync::Mutex};

fn encode(coding: &str, mut body: &[u8]) -> Option<Vec<u8>> {
    match coding {
        "br" => {
            let params = brotli::enc::BrotliEncoderParams {
                quality: 4,
                size_hint: body.len(),
                ..Default::default()
            };
            let mut output = Vec::new();
            brotli::BrotliCompress(&mut body, &mut output, &params).ok()?;
            Some(output)
        }
        "gzip" => {
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(5));
            encoder.write_all(body).ok()?;
            encoder.finish().ok()
        }
        _ => None,
    }
}

/// Keep only the current project's two compressed snapshots in server memory.
/// Match the entire serialized response, including edits made outside the editor.
#[derive(Default)]
pub(super) struct Bootstrap {
    hash: Option<Digest>,
    br: Option<Vec<u8>>,
    gzip: Option<Vec<u8>>,
}

impl Bootstrap {
    pub(super) fn prepare(&mut self, response: &HttpResponse) {
        if response.status != 200 {
            return;
        }
        let hash = digest(&SHA256, &response.body);
        if self.hash.is_some_and(|old| old.as_ref() == hash.as_ref()) {
            return;
        }
        self.br = encode("br", &response.body);
        self.gzip = encode("gzip", &response.body);
        self.hash = Some(hash);
    }
}

pub(super) fn api_response(
    req: &HttpRequest,
    response: HttpResponse,
    bootstrap: &Mutex<Bootstrap>,
) -> HttpResponse {
    if response.status != 200
        || !(response.content_type == "application/json"
            || response.content_type.starts_with("text/"))
        || response
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("content-encoding"))
    {
        return response;
    }
    let accept = req
        .headers
        .get("accept-encoding")
        .map_or("", String::as_str);
    let startup_document = req.path == "/api/project/document"
        && req
            .query
            .as_deref()
            .is_some_and(|q| q.split('&').any(|p| p == "root=1"));
    if startup_document
        || req.path == "/api/project/bootstrap"
        || (req.path == "/api/project/rescan" && req.body.is_empty())
    {
        let mut cached = bootstrap.lock().unwrap();
        cached.prepare(&response);
        response.with_negotiated_encoding(accept, |coding, _| match coding {
            "br" => cached.br.clone(),
            "gzip" => cached.gzip.clone(),
            _ => None,
        })
    } else if response.body.len() >= 1024 {
        response.with_negotiated_encoding(accept, encode)
    } else {
        response
    }
}
