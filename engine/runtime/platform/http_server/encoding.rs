//! Shared negotiation for static files and in-memory HTTP responses.
use std::{fs::File, path::Path, time::SystemTime};

#[derive(Default)]
struct Preferences {
    br: Option<f32>,
    gzip: Option<f32>,
    identity: Option<f32>,
    wildcard: Option<f32>,
}

impl Preferences {
    fn parse(header: &str) -> Self {
        let mut result = Self::default();
        for item in header.split(',') {
            let mut fields = item.split(';');
            let name = fields.next().unwrap_or_default().trim();
            let q = fields.next().map_or(1., |weight| {
                weight
                    .trim()
                    .split_once('=')
                    .filter(|(key, _)| key.trim().eq_ignore_ascii_case("q"))
                    .and_then(|(_, value)| value.trim().parse::<f32>().ok())
                    .filter(|n| (0.0..=1.0).contains(n))
                    .unwrap_or(0.)
            });
            if name.eq_ignore_ascii_case("br") {
                result.br = Some(q);
            } else if name.eq_ignore_ascii_case("gzip") {
                result.gzip = Some(q);
            } else if name.eq_ignore_ascii_case("identity") {
                result.identity = Some(q);
            } else if name == "*" {
                result.wildcard = Some(q);
            }
        }
        result
    }

    fn identity_allowed(&self) -> bool {
        self.identity.map_or(self.wildcard != Some(0.), |q| q > 0.)
    }

    fn candidates(&self) -> [(&'static str, f32); 2] {
        let fallback = self.wildcard.unwrap_or(0.);
        let br = ("br", self.br.unwrap_or(fallback));
        let gzip = ("gzip", self.gzip.unwrap_or(fallback));
        if gzip.1 > br.1 {
            [gzip, br]
        } else {
            [br, gzip]
        }
    }
}

pub(super) fn supported(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("wasm" | "js" | "css" | "fshader")
    )
}

/// None means no acceptable representation (406). An empty coding is identity.
/// Range offsets refer to the uncompressed representation when allowed.
pub(super) fn negotiate<T>(
    original: T,
    header: &str,
    range: bool,
    mut variant: impl FnMut(&'static str, &T) -> Option<T>,
) -> Option<(T, &'static str)> {
    let prefs = Preferences::parse(header);
    if !range || !prefs.identity_allowed() {
        for (coding, quality) in prefs.candidates() {
            if quality == 0. || quality < prefs.identity.unwrap_or(0.) {
                continue;
            }
            if let Some(encoded) = variant(coding, &original) {
                return Some((encoded, coding));
            }
        }
    }
    prefs.identity_allowed().then_some((original, ""))
}

pub(super) fn select(
    path: &Path,
    original: File,
    modified: SystemTime,
    header: &str,
    range: bool,
) -> Option<(File, &'static str)> {
    negotiate(original, header, range, |coding, _| {
        let variant = path.with_added_extension(if coding == "gzip" { "gz" } else { "br" });
        // Never follow an unvalidated symlink out of the served directory.
        if !variant.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let file = File::open(&variant).ok()?;
        let meta = file.metadata().ok()?;
        (meta.len() > 0 && meta.modified().ok()? >= modified).then_some(file)
    })
}
