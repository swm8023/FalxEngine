use std::io::Read;
use wasm_bindgen::prelude::*;

const FCOOK_ZSTD_MAGIC: &[u8; 8] = b"FLXZ0001";
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
const MAX_PREALLOC_BYTES: usize = 256 * 1024 * 1024;

/// Parses RFC 8878 `Frame_Content_Size` if present so we can allocate the exact output buffer
/// once without repeated `Vec` growth copies for multi-megabyte textures.
fn zstd_frame_content_size(input: &[u8]) -> Option<usize> {
    if input.len() < 5 || input[..4] != ZSTD_MAGIC {
        return None;
    }
    let fhd = input[4];
    let fcs_flag = (fhd >> 6) & 0x3;
    let single_segment = ((fhd >> 5) & 0x1) != 0;
    let dict_id_bytes = match fhd & 0x3 {
        0 => 0,
        1 => 1,
        2 => 2,
        _ => 4,
    };
    let mut offset = 5_usize;
    if !single_segment {
        offset += 1; // Window_Descriptor
    }
    offset += dict_id_bytes;
    let size_u64 = match fcs_flag {
        0 => {
            if !single_segment {
                return None;
            }
            u64::from(*input.get(offset)?)
        }
        1 => {
            let b: [u8; 2] = input.get(offset..offset + 2)?.try_into().ok()?;
            u64::from(u16::from_le_bytes(b)) + 256
        }
        2 => {
            let b: [u8; 4] = input.get(offset..offset + 4)?.try_into().ok()?;
            u64::from(u32::from_le_bytes(b))
        }
        _ => {
            let b: [u8; 8] = input.get(offset..offset + 8)?.try_into().ok()?;
            u64::from_le_bytes(b)
        }
    };
    usize::try_from(size_u64)
        .ok()
        .map(|s| s.min(MAX_PREALLOC_BYTES))
}

fn decode_zstd_bytes(input: &[u8]) -> Result<Vec<u8>, String> {
    let (zstd_slice, initial_cap) = if input.len() >= 16 && &input[..8] == FCOOK_ZSTD_MAGIC {
        let len_bytes: [u8; 8] = input[8..16].try_into().unwrap();
        let expected = usize::try_from(u64::from_le_bytes(len_bytes))
            .unwrap_or(MAX_PREALLOC_BYTES)
            .min(MAX_PREALLOC_BYTES);
        (&input[16..], expected)
    } else if input.len() >= 4 && input[..4] == ZSTD_MAGIC {
        let cap = zstd_frame_content_size(input)
            .unwrap_or_else(|| input.len().saturating_mul(2).min(MAX_PREALLOC_BYTES));
        (input, cap)
    } else {
        return Ok(input.to_vec());
    };
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(zstd_slice)
        .map_err(|err| format!("zstd header decode failed: {err}"))?;
    let mut out = Vec::with_capacity(initial_cap);
    decoder
        .read_to_end(&mut out)
        .map_err(|err| format!("zstd stream decode failed: {err}"))?;
    Ok(out)
}

/// Decompresses a single RFC 8878 zstd frame in pure Rust/Wasm.
/// Non-zstd inputs are passed through unchanged so legacy uncompressed `.fcook` files work seamlessly.
#[wasm_bindgen]
pub fn decode_zstd(input: &[u8]) -> Result<Vec<u8>, JsValue> {
    decode_zstd_bytes(input).map_err(|msg| JsValue::from_str(&msg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_zstd_passes_through_unchanged() {
        let raw = b"FLXT0001raw-payload";
        assert_eq!(zstd_frame_content_size(raw), None);
        assert_eq!(decode_zstd_bytes(raw).unwrap(), raw);
    }

    #[test]
    fn decodes_rfc8878_frame_and_reads_exact_content_size() {
        // Minimal valid zstd frame for b"hello world" (single segment, fcs_flag=0 -> 1-byte FCS=11, raw block).
        let mut frame = vec![
            0x28, 0xB5, 0x2F, 0xFD, // ZSTD_MAGIC
            0x20,                   // FHD: single_segment=1, fcs_flag=0
            11,                     // FCS = 11 bytes
            (11 << 3) | 1, 0x00, 0x00, // Last_Block=1, Block_Type=0 (Raw), Block_Size=11
        ];
        frame.extend_from_slice(b"hello world");
        assert_eq!(zstd_frame_content_size(&frame), Some(11));
        assert_eq!(decode_zstd_bytes(&frame).unwrap(), b"hello world");
    }
}
