//! Unified TOML 1.0 compact formatter and serde-default-pruning serializer
//! shared by all Falx authoring TOML assets and `.meta` sidecars.

use falx_runtime::{
    fileloader::ecs_asset::prune_serde_defaults,
    foundation::{Error, Result},
};
use serde::{Serialize, de::DeserializeOwned};

const ROOT_HEADER_ORDER: &[&str] = &[
    "format",
    "schema_version",
    "version",
    "uid",
    "importer_version",
    "kind",
    "name",
    "engine_version",
    "entry_scene",
    "editor_startup_scene",
    "default_environment",
    "default_font",
    "shader",
    "parent",
    "next_id",
    "duration",
    "looping",
];

const INLINE_PRIORITY_KEYS: &[&str] = &["version", "type", "kind", "id", "key", "sub_name", "name"];

const MAX_INLINE_LEAF_TABLE_KEYS: usize = 6;

/// Serializes `value` to compact TOML 1.0 bytes after recursively pruning all fields
/// that `T`'s `serde` deserialization defaults restore identically.
pub fn to_compact_toml_bytes<T: Serialize + DeserializeOwned + PartialEq>(
    value: &T,
    protected_root_keys: &[&str],
) -> Result<Vec<u8>> {
    let pruned = prune_serde_defaults(value, protected_root_keys)?;
    let table = json_to_toml_table(&pruned)?;
    Ok(to_compact_toml_bytes_table(&table))
}

/// Serializes `value` directly to compact TOML 1.0 bytes without default pruning.
pub fn to_compact_toml_bytes_raw<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let toml_val = toml::Value::try_from(value).map_err(|e| Error(e.to_string()))?;
    let table = toml_val
        .as_table()
        .ok_or_else(|| Error("TOML root value must be a table".into()))?;
    Ok(to_compact_toml_bytes_table(table))
}

/// Formats an existing `toml::Table` into compact, canonical TOML 1.0 UTF-8 bytes.
pub fn to_compact_toml_bytes_table(table: &toml::Table) -> Vec<u8> {
    format_compact_toml(table).into_bytes()
}

/// Converts a JSON object value (without nulls) into a `toml::Table`.
pub fn json_to_toml_table(value: &serde_json::Value) -> Result<toml::Table> {
    match json_to_toml_value(value)? {
        Some(toml::Value::Table(t)) => Ok(t),
        _ => Err(Error("TOML root value must be a table".into())),
    }
}

fn json_to_toml_value(value: &serde_json::Value) -> Result<Option<toml::Value>> {
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Bool(b) => Ok(Some(toml::Value::Boolean(*b))),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Some(toml::Value::Integer(i)))
            } else if let Some(u) = n.as_u64() {
                let i = i64::try_from(u)
                    .map_err(|_| Error(format!("integer {u} exceeds TOML i64 range")))?;
                Ok(Some(toml::Value::Integer(i)))
            } else if let Some(f) = n.as_f64() {
                Ok(Some(toml::Value::Float(f)))
            } else {
                Err(Error(format!("unsupported JSON number {n}")))
            }
        }
        serde_json::Value::String(s) => Ok(Some(toml::Value::String(s.clone()))),
        serde_json::Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                if let Some(v) = json_to_toml_value(item)? {
                    out.push(v);
                }
            }
            Ok(Some(toml::Value::Array(out)))
        }
        serde_json::Value::Object(map) => {
            let mut out = toml::Table::new();
            for (k, v) in map {
                if let Some(tv) = json_to_toml_value(v)? {
                    out.insert(k.clone(), tv);
                }
            }
            Ok(Some(toml::Value::Table(out)))
        }
    }
}

/// Formats a `toml::Table` as compact, deterministic, strictly valid TOML 1.0 text.
pub fn format_compact_toml(table: &toml::Table) -> String {
    let mut out = String::new();
    emit_section(&mut out, &[], table, 0, false);
    out
}

fn is_bare_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn format_key(key: &str) -> String {
    if is_bare_key(key) {
        key.to_owned()
    } else {
        format_string(key)
    }
}

fn format_dotted_path(path: &[String]) -> String {
    path.iter()
        .map(|seg| format_key(seg))
        .collect::<Vec<_>>()
        .join(".")
}

fn format_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\u{08}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{0C}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c == '\u{7F}' => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn format_float(v: f64) -> String {
    if v.is_nan() {
        return "nan".to_owned();
    }
    if v.is_infinite() {
        return if v.is_sign_negative() { "-inf" } else { "inf" }.to_owned();
    }
    let f32_v = v as f32;
    let mut s = if v.to_bits() == (f32_v as f64).to_bits() {
        f32_v.to_string()
    } else {
        v.to_string()
    };
    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
        s.push_str(".0");
    }
    s
}

fn is_array_of_tables(value: &toml::Value) -> bool {
    matches!(value, toml::Value::Array(items) if !items.is_empty() && items.iter().all(toml::Value::is_table))
}

fn is_inline_leaf_table(table: &toml::Table) -> bool {
    table.len() <= MAX_INLINE_LEAF_TABLE_KEYS
        && table
            .values()
            .all(|v| !v.is_table() && !is_array_of_tables(v))
}

fn sorted_inline_keys<'a>(table: &'a toml::Table) -> Vec<&'a String> {
    let mut keys: Vec<&String> = table.keys().collect();
    keys.sort_by(|a, b| {
        let pa = INLINE_PRIORITY_KEYS
            .iter()
            .position(|k| *k == a.as_str())
            .unwrap_or(usize::MAX);
        let pb = INLINE_PRIORITY_KEYS
            .iter()
            .position(|k| *k == b.as_str())
            .unwrap_or(usize::MAX);
        pa.cmp(&pb).then_with(|| a.cmp(b))
    });
    keys
}

fn sorted_root_scalar_keys<'a>(keys: &[&'a String]) -> Vec<&'a String> {
    let mut out = keys.to_vec();
    out.sort_by(|a, b| {
        let pa = ROOT_HEADER_ORDER
            .iter()
            .position(|k| *k == a.as_str())
            .unwrap_or(usize::MAX);
        let pb = ROOT_HEADER_ORDER
            .iter()
            .position(|k| *k == b.as_str())
            .unwrap_or(usize::MAX);
        pa.cmp(&pb).then_with(|| a.cmp(b))
    });
    out
}

fn format_inline_value(value: &toml::Value) -> String {
    match value {
        toml::Value::String(s) => format_string(s),
        toml::Value::Integer(i) => i.to_string(),
        toml::Value::Float(f) => format_float(*f),
        toml::Value::Boolean(b) => if *b { "true" } else { "false" }.to_owned(),
        toml::Value::Datetime(dt) => dt.to_string(),
        toml::Value::Array(items) => {
            let mut out = String::from("[");
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push_str(", ");
                }
                out.push_str(&format_inline_value(item));
            }
            out.push(']');
            out
        }
        toml::Value::Table(tbl) => {
            if tbl.is_empty() {
                return "{}".to_owned();
            }
            let mut out = String::from("{ ");
            for (idx, k) in sorted_inline_keys(tbl).into_iter().enumerate() {
                if idx > 0 {
                    out.push_str(", ");
                }
                out.push_str(&format_key(k));
                out.push_str(" = ");
                out.push_str(&format_inline_value(&tbl[k]));
            }
            out.push_str(" }");
            out
        }
    }
}

fn emit_kv(out: &mut String, key: &str, value: &toml::Value) {
    out.push_str(&format_key(key));
    out.push_str(" = ");
    if is_array_of_tables(value) {
        let items = value.as_array().unwrap();
        out.push_str("[\n");
        for item in items {
            out.push_str("  ");
            out.push_str(&format_inline_value(item));
            out.push_str(",\n");
        }
        out.push_str("]\n");
    } else {
        out.push_str(&format_inline_value(value));
        out.push('\n');
    }
}

fn emit_section(
    out: &mut String,
    path: &[String],
    table: &toml::Table,
    depth: usize,
    tight_subtable: bool,
) {
    let mut inline_keys: Vec<&String> = Vec::new();
    let mut subtable_keys: Vec<&String> = Vec::new();
    let mut aot_keys: Vec<&String> = Vec::new();

    for (k, v) in table {
        match v {
            toml::Value::Table(sub) => {
                if depth == 0 {
                    subtable_keys.push(k);
                } else if depth == 1 && !is_inline_leaf_table(sub) {
                    subtable_keys.push(k);
                } else {
                    inline_keys.push(k);
                }
            }
            _ if depth == 0 && is_array_of_tables(v) => {
                aot_keys.push(k);
            }
            _ => {
                inline_keys.push(k);
            }
        }
    }

    if depth == 0 {
        inline_keys = sorted_root_scalar_keys(&inline_keys);
    } else {
        inline_keys.sort();
    }
    subtable_keys.sort();
    aot_keys.sort();

    for k in &inline_keys {
        emit_kv(out, k, &table[*k]);
    }

    for k in subtable_keys {
        let sub = table[k].as_table().unwrap();
        let mut child_path = path.to_vec();
        child_path.push(k.clone());

        // Avoid emitting an empty intermediate header like `[streaming]` when it only wraps
        // a child section like `[streaming.budget]`. Keep empty leaf tables like `[hdri]`.
        let skip_intermediate = depth == 0
            && !sub.is_empty()
            && sub.values().all(|v| match v {
                toml::Value::Table(inner) => !is_inline_leaf_table(inner),
                _ => false,
            });
        if skip_intermediate {
            emit_section(out, &child_path, sub, depth + 1, false);
            continue;
        }

        if !out.is_empty() && !(tight_subtable && !inline_keys.is_empty()) {
            out.push('\n');
        }
        out.push('[');
        out.push_str(&format_dotted_path(&child_path));
        out.push_str("]\n");
        emit_section(out, &child_path, sub, depth + 1, false);
    }

    for k in aot_keys {
        let items = table[k].as_array().unwrap();
        let mut child_path = path.to_vec();
        child_path.push(k.clone());
        let header = format_dotted_path(&child_path);
        for item in items {
            let item_tbl = item.as_table().unwrap();
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str("[[");
            out.push_str(&header);
            out.push_str("]]\n");
            emit_section(out, &child_path, item_tbl, depth + 1, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_formatter_keeps_arrays_and_leaf_tables_single_line_and_toml_1_0_valid() {
        let raw: toml::Table = toml::from_str(
            r#"
format = "falx.ecs"
version = 1
kind = "scene"
uid = "66f6a102-569a-5a83-a8ec-7a50aeb9fc45"
name = "Test \"Quoted\"\nLine"
next_id = 3

[params]
[params.base_color]
type = "vec4"
value = [0.8500000238418579, 0.94, 1.0, 1.0]

[[entities]]
id = 1
[entities.components."falx.transform"]
translation = [1.0, 2.0, 3.0]
[entities.components."falx.name"]
value = "Box"
"#,
        )
        .unwrap();

        let text = format_compact_toml(&raw);
        assert!(text.contains("base_color = { type = \"vec4\", value = [0.85, 0.94, 1.0, 1.0] }"));
        assert!(text.contains("[entities.components]\n"));
        assert!(text.contains("\"falx.name\" = { value = \"Box\" }\n"));
        assert!(text.contains("\"falx.transform\" = { translation = [1.0, 2.0, 3.0] }\n"));
        assert!(!text.contains("[entities.components.\"falx.transform\"]"));
        assert!(!text.contains("[params.base_color]"));

        // Must parse back identically as strict TOML and remain byte-idempotent.
        let reparsed: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(format_compact_toml(&reparsed), text);
        // Verify f32 value roundtrips bit-identically.
        let val = reparsed["params"]["base_color"]["value"].as_array().unwrap();
        assert_eq!(val[0].as_float().unwrap() as f32, 0.85_f32);
    }

    #[test]
    fn empty_leaf_table_preserved_and_intermediate_wrapper_collapsed() {
        let raw: toml::Table = toml::from_str(
            r#"
uid = "6d0f764c-22ae-5222-86f2-161dbd961e0a"
kind = "hdri"

[hdri]

[streaming.budget.web]
soft_vram_bytes = 268435456
"#,
        )
        .unwrap();

        let text = format_compact_toml(&raw);
        assert!(text.contains("[hdri]\n"), "{text}");
        assert!(text.contains("[streaming.budget]\nweb = { soft_vram_bytes = 268435456 }\n"), "{text}");
        assert!(!text.contains("[streaming]\n"), "{text}");
        let reparsed: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(reparsed, raw);
        assert_eq!(format_compact_toml(&reparsed), text);
    }

    #[test]
    fn array_of_tables_inside_section_renders_one_inline_table_per_line() {
        let raw: toml::Table = toml::from_str(
            r#"
[world_partition]
[[world_partition.buckets]]
max_range = 64.0
cell_size = 64.0
[[world_partition.buckets]]
max_range = 128.0
cell_size = 128.0
"#,
        )
        .unwrap();

        let text = format_compact_toml(&raw);
        assert!(
            text.contains(
                "[world_partition]\nbuckets = [\n  { cell_size = 64.0, max_range = 64.0 },\n  { cell_size = 128.0, max_range = 128.0 },\n]\n"
            ),
            "{text}"
        );
        let reparsed: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(reparsed, raw);
        assert_eq!(format_compact_toml(&reparsed), text);
    }
}
