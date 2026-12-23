//! Inspect // @property declarations without compiling or executing project code.
use crate::{
    fileloader::uid::AssetUid,
    foundation::{Error, Result, ensure},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    pub kind: String,
    pub default: Option<Value>,
}
pub type Values = BTreeMap<String, Value>;

fn supported(k: &str) -> bool {
    matches!(
        k,
        "float" | "int" | "bool" | "string" | "vec3" | "entity" | "asset"
    ) || (k.starts_with("component(") && k.ends_with(')') && k.len() > 11)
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
pub fn validate(p: &Property, v: &Value) -> Result<()> {
    let ok = match p.kind.as_str() {
        "float" => v.as_f64().is_some_and(f64::is_finite),
        "int" => v.as_i64().is_some(),
        "bool" => v.is_boolean(),
        "string" => v.is_string(),
        "vec3" => v
            .as_array()
            .is_some_and(|a| a.len() == 3 && a.iter().all(Value::is_number)),
        "asset" => v["asset"]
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
    ensure(ok, &format!("property {} expects {}", p.name, p.kind))
}
pub fn schema(source: &str) -> Result<Vec<Property>> {
    let mut out = Vec::<Property>::new();
    for (i, line) in source.lines().enumerate() {
        let Some(declaration) = line.trim_start().strip_prefix("// @property ") else {
            continue;
        };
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
            &format!("invalid property at line {}", i + 1),
        )?;
        ensure(
            !out.iter().any(|p| p.name == name),
            &format!("duplicate property {name}"),
        )?;
        let default = value
            .map(|v| serde_json::from_str(v).map_err(|e| Error(format!("property {name}: {e}"))))
            .transpose()?;
        let p = Property {
            name: name.to_owned(),
            kind: kind.to_owned(),
            default,
        };
        if let Some(v) = &p.default {
            validate(&p, v)?;
        }
        out.push(p);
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
        validate(&p, v)?;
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
}
