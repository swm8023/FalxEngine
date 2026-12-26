//! Inspect // @property declarations without compiling or executing project code.
use crate::{
    fileloader::uid::AssetUid,
    foundation::{Error, Result, ensure, property_meta::PropertyUiMeta},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    pub kind: String,
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<PropertyUiMeta>,
}
pub type Values = BTreeMap<String, Value>;

/// A typed asset reference defaults to Soft. Only an explicit hard_asset field
/// takes a CPU lease while its behavior is installed.
pub fn hard_kind(kind: &str) -> Option<crate::fileloader::uid::ResourceKind> {
    let name = kind.strip_prefix("hard_asset:")?;
    serde_json::from_value(Value::String(name.to_owned())).ok()
}

fn is_valid_asset_kind(kind: &str) -> bool {
    if kind.starts_with("hard_asset:") {
        return hard_kind(kind).is_some();
    }
    let Some(rest) = kind
        .strip_prefix("asset:")
        .or_else(|| kind.strip_prefix("soft_asset:"))
    else {
        return false;
    };
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn supported(k: &str) -> bool {
    matches!(
        k,
        "float"
            | "int"
            | "bool"
            | "string"
            | "vec2"
            | "vec3"
            | "vec4"
            | "color"
            | "entity"
            | "asset"
    ) || is_valid_asset_kind(k)
        || (k.starts_with("component(") && k.ends_with(')') && k.len() > 11)
}

pub fn component_key(kind: &str) -> Option<String> {
    let name = kind.strip_prefix("component(")?.strip_suffix(')')?;
    let mut key = "falx.".to_string();
    for (i, c) in name.chars().enumerate() {
        if i > 0 && c.is_uppercase() {
            key.push('_');
        }
        key.push(c.to_ascii_lowercase());
    }
    Some(key)
}

fn is_finite_num_array(v: &Value, len: usize) -> bool {
    v.as_array()
        .is_some_and(|a| a.len() == len && a.iter().all(|n| n.as_f64().is_some_and(f64::is_finite)))
}

pub fn validate(p: &Property, v: &Value) -> Result<()> {
    let ok = match p.kind.as_str() {
        "float" => v.as_f64().is_some_and(f64::is_finite),
        "int" => v.as_i64().is_some(),
        "bool" => v.is_boolean(),
        "string" => v.is_string(),
        "vec2" => is_finite_num_array(v, 2),
        "vec3" => is_finite_num_array(v, 3),
        "vec4" => is_finite_num_array(v, 4),
        "color" => is_finite_num_array(v, 3) || is_finite_num_array(v, 4),
        k if k == "asset" || is_valid_asset_kind(k) => v["asset"]
            .as_str()
            .and_then(|s| AssetUid::parse(s).ok())
            .is_some_and(|uid| !uid.is_nil()),
        k => {
            let valid_id = v["entity"]
                .as_u64()
                .is_some_and(|x| x > 0 && x < u32::MAX as u64);
            valid_id && (k == "entity" || component_key(k).is_some_and(|key| v["component"] == key))
        }
    };
    ensure(ok, &format!("property {} expects {}", p.name, p.kind))?;
    if let Some(ui) = &p.ui {
        ui.validate_value(&p.name, v)?;
    }
    Ok(())
}

/// String-escape-aware brace depth scanner for strict JSON object framing.
struct JsonBraceTracker {
    depth: i32,
    started: bool,
    in_string: bool,
    escaped: bool,
}

impl JsonBraceTracker {
    fn new() -> Self {
        Self {
            depth: 0,
            started: false,
            in_string: false,
            escaped: false,
        }
    }

    fn feed(&mut self, fragment: &str) -> std::result::Result<bool, &'static str> {
        for ch in fragment.chars() {
            if !self.started {
                if ch.is_whitespace() {
                    continue;
                }
                if ch != '{' {
                    return Err("@ui annotation must be a JSON object starting with '{'");
                }
                self.started = true;
                self.depth = 1;
                continue;
            }
            if self.depth == 0 {
                if !ch.is_whitespace() {
                    return Err("unexpected trailing content after @ui JSON object");
                }
                continue;
            }
            if self.in_string {
                if self.escaped {
                    self.escaped = false;
                } else if ch == '\\' {
                    self.escaped = true;
                } else if ch == '"' {
                    self.in_string = false;
                }
                continue;
            }
            match ch {
                '"' => self.in_string = true,
                '{' => self.depth += 1,
                '}' => {
                    self.depth -= 1;
                    if self.depth < 0 {
                        return Err("unbalanced '}' in @ui JSON");
                    }
                }
                _ => {}
            }
        }
        Ok(self.started && self.depth == 0)
    }
}

pub fn schema(source: &str) -> Result<Vec<Property>> {
    let mut out = Vec::<Property>::new();
    let mut pending_ui: Option<(usize, PropertyUiMeta)> = None;
    let mut collecting: Option<(usize, String, JsonBraceTracker)> = None;

    for (idx, line) in source.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = line.trim_start();

        if let Some((start_line, mut buf, mut tracker)) = collecting.take() {
            if trimmed.starts_with("// @property") || trimmed.starts_with("// @ui") {
                return Err(Error(format!(
                    "unclosed @ui JSON block starting at line {start_line} before line {line_no}"
                )));
            }
            let Some(comment_body) = trimmed.strip_prefix("//") else {
                return Err(Error(format!(
                    "unclosed @ui JSON block starting at line {start_line} (non-comment at line {line_no})"
                )));
            };
            buf.push('\n');
            buf.push_str(comment_body);
            let done = tracker
                .feed(comment_body)
                .map_err(|msg| Error(format!("line {start_line}: {msg}")))?;
            if done {
                let ui: PropertyUiMeta = serde_json::from_str(&buf)
                    .map_err(|e| Error(format!("invalid @ui JSON at line {start_line}: {e}")))?;
                pending_ui = Some((start_line, ui));
            } else {
                collecting = Some((start_line, buf, tracker));
            }
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("// @ui") {
            ensure(
                rest.is_empty() || rest.starts_with(char::is_whitespace),
                &format!("invalid @ui syntax at line {line_no}"),
            )?;
            if let Some((prev_line, _)) = pending_ui {
                return Err(Error(format!(
                    "duplicate @ui at line {line_no} (previous @ui at line {prev_line} not followed by @property)"
                )));
            }
            let mut tracker = JsonBraceTracker::new();
            let done = tracker
                .feed(rest)
                .map_err(|msg| Error(format!("line {line_no}: {msg}")))?;
            if done {
                let ui: PropertyUiMeta = serde_json::from_str(rest.trim())
                    .map_err(|e| Error(format!("invalid @ui JSON at line {line_no}: {e}")))?;
                pending_ui = Some((line_no, ui));
            } else {
                collecting = Some((line_no, rest.to_owned(), tracker));
            }
            continue;
        }

        if let Some(declaration) = trimmed.strip_prefix("// @property ") {
            let ui_entry = pending_ui.take();
            let (head, value) = declaration
                .split_once('=')
                .map_or((declaration, None), |(a, b)| (a, Some(b.trim())));
            let mut parts = head.split_whitespace();
            let name = parts.next().unwrap_or_default();
            let kind = parts.next().unwrap_or_default();
            ensure(
                !name.is_empty()
                    && name.chars().enumerate().all(|(i, c)| {
                        c == '_' || c.is_ascii_alphabetic() || i > 0 && c.is_ascii_digit()
                    })
                    && parts.next().is_none()
                    && supported(kind),
                &format!("invalid property at line {line_no}"),
            )?;
            ensure(
                !out.iter().any(|p| p.name == name),
                &format!("duplicate property {name}"),
            )?;
            let ui = if let Some((ui_line, meta)) = ui_entry {
                meta.validate_definition(name)
                    .map_err(|e| Error(format!("line {ui_line}: {}", e.0)))?;
                Some(meta)
            } else {
                None
            };
            let default = value
                .map(|v| {
                    serde_json::from_str(v).map_err(|e| Error(format!("property {name}: {e}")))
                })
                .transpose()?;
            let p = Property {
                name: name.to_owned(),
                kind: kind.to_owned(),
                default,
                ui,
            };
            if let Some(v) = &p.default {
                validate(&p, v)?;
            }
            out.push(p);
            continue;
        }

        if let Some((ui_line, _)) = pending_ui {
            return Err(Error(format!(
                "orphaned @ui at line {ui_line}: must immediately precede // @property (found unexpected line {line_no})"
            )));
        }
    }

    if let Some((start_line, _, _)) = collecting {
        return Err(Error(format!(
            "unclosed @ui JSON block starting at line {start_line} at end of file"
        )));
    }
    if let Some((ui_line, _)) = pending_ui {
        return Err(Error(format!(
            "orphaned @ui at line {ui_line}: reached end of file without // @property"
        )));
    }
    Ok(out)
}

pub fn resolve(source: &str, overrides: &Values) -> Result<Values> {
    resolve_fields(&schema(source)?, overrides)
}

pub fn resolve_fields(fields: &[Property], overrides: &Values) -> Result<Values> {
    let mut values = Values::new();
    for key in overrides.keys() {
        ensure(
            fields.iter().any(|p| &p.name == key),
            &format!("unknown override {key}"),
        )?;
    }
    for p in fields {
        let v = overrides
            .get(&p.name)
            .or(p.default.as_ref())
            .ok_or_else(|| Error(format!("missing property {}", p.name)))?;
        validate(p, v)?;
        values.insert(
            p.name.clone(),
            if p.kind == "float" {
                Value::from(v.as_f64().unwrap())
            } else {
                v.clone()
            },
        );
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metadata_defaults_and_overrides() {
        let src = "// @property speed float = 2.0\n// @property panel component(UiDocument)\n#[derive(Default)] pub struct Behavior;";
        let mut props = Values::from([(
            "panel".into(),
            serde_json::json!({"entity":4,"component":"falx.ui_document"}),
        )]);
        assert_eq!(resolve(src, &props).unwrap()["speed"], 2.0);
        props.insert("speed".into(), Value::from(3.0));
        assert_eq!(
            resolve(&src.replace("2.0", "5.0"), &props).unwrap()["speed"],
            3.0
        );
        assert!(resolve(&src.replace("speed", "rate"), &props).is_err());
        assert!(schema(&format!("{src}\n// @property speed int")).is_err());
        props.insert("speed".into(), Value::from(false));
        assert!(resolve(src, &props).is_err());
    }

    #[test]
    fn strict_ui_json_and_extended_kinds() {
        let src = r#"
/// 文件顶部的普通文档注释不应绑定到任何属性
// 普通说明注释
// @ui {"label":"移动速度","group":"移动","order":10,"widget":"slider","min":0.5,"max":10.0,"step":0.1,"unit":"m/s","tip":"漫游速度"}
// @property move_speed float = 1.65
// @ui {
//   "label": "主题色",
//   "group": "外观",
//   "color": true,
//   "hdr": true,
//   "tooltip": "支持含大括号的提示 {R, G, B}"
// }
// @property tint color = [1.0, 0.5, 0.25]
// @ui {"label":"目标材质","group":"资源"}
// @property mat asset:Material
// @ui {"label":"缩放二维","group":"变换"}
// @property uv vec2 = [1.0, 2.0]
// @ui {"label":"四元参数","group":"变换"}
// @property quat vec4 = [0.0, 0.0, 0.0, 1.0]
// @ui {"label":"模式","choices":["idle","run"]}
// @property mode string = "idle"
#[derive(Default)]
pub struct Behavior;
"#;
        let fields = schema(src).unwrap();
        assert_eq!(fields.len(), 6);
        let speed = &fields[0];
        assert_eq!(speed.name, "move_speed");
        let ui = speed.ui.as_ref().unwrap();
        assert_eq!(ui.label.as_deref(), Some("移动速度"));
        assert_eq!(ui.group.as_deref(), Some("移动"));
        assert_eq!(ui.order, Some(10));
        assert_eq!(ui.widget.as_deref(), Some("slider"));
        assert_eq!(ui.min, Some(0.5));
        assert_eq!(ui.max, Some(10.0));
        assert_eq!(ui.tooltip.as_deref(), Some("漫游速度"));

        let tint = &fields[1];
        assert_eq!(tint.kind, "color");
        assert_eq!(
            tint.ui.as_ref().unwrap().tooltip.as_deref(),
            Some("支持含大括号的提示 {R, G, B}")
        );
        assert!(tint.ui.as_ref().unwrap().hdr);

        assert_eq!(fields[2].kind, "asset:Material");
        assert_eq!(fields[3].kind, "vec2");
        assert_eq!(fields[4].kind, "vec4");

        // Enforce range & choice validation on overrides
        let uid = AssetUid::deterministic("test", "mat").to_canonical();
        let mut overrides = Values::from([("mat".into(), serde_json::json!({"asset": uid}))]);
        assert!(resolve_fields(&fields, &overrides).is_ok());

        overrides.insert("move_speed".into(), Value::from(99.0));
        assert!(resolve_fields(&fields, &overrides).is_err());

        overrides.insert("move_speed".into(), Value::from(2.0));
        overrides.insert("mode".into(), Value::from("fly"));
        assert!(resolve_fields(&fields, &overrides).is_err());
    }

    #[test]
    fn rejects_invalid_or_orphaned_ui_annotations_with_line_numbers() {
        // Orphaned @ui separated by blank line
        let err = schema("// @ui {\"label\":\"X\"}\n\n// @property x float = 1.0").unwrap_err();
        assert!(
            err.0.contains("line 1") || err.0.contains("line 2"),
            "got: {}",
            err.0
        );

        // Orphaned @ui at EOF
        let err = schema("// @ui {\"label\":\"X\"}").unwrap_err();
        assert!(err.0.contains("line 1"), "got: {}", err.0);

        // Duplicate @ui before one @property
        let err = schema(
            "// @ui {\"label\":\"A\"}\n// @ui {\"label\":\"B\"}\n// @property x float = 1.0",
        )
        .unwrap_err();
        assert!(err.0.contains("line 2"), "got: {}", err.0);

        // Unknown field (deny_unknown_fields)
        let err = schema("// @ui {\"bogus\": 1}\n// @property x float = 1.0").unwrap_err();
        assert!(err.0.contains("line 1"), "got: {}", err.0);

        // Unclosed multi-line @ui
        let err = schema("// @ui {\n// \"label\": \"A\"\n// @property x float = 1.0").unwrap_err();
        assert!(err.0.contains("line 1"), "got: {}", err.0);

        // Default outside @ui min..max
        assert!(schema("// @ui {\"min\":0,\"max\":5}\n// @property x int = 9").is_err());
    }
}
