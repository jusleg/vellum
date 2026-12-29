//! Resolve data into text and chart fields before deserializing the typed layout.
//! A producer cannot supply a block, change its type, or introduce another binding.
use crate::error::CoreError;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub fn validate_source_name(name: &str) -> Result<(), CoreError> {
    if name.len() > 64
        || !name.split('.').all(|part| {
            matches!(part.as_bytes().first(), Some(b'a'..=b'z' | b'0'..=b'9'))
                && part.bytes().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-')
                })
        })
    {
        return Err(CoreError::InvalidDsl("use 1–64 lowercase letters, digits, hyphens or underscores in dot-separated source names, starting each segment with a letter or digit".into()));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    source: String,
    path: String,
    fallback: Option<String>,
}

pub struct Sample {
    pub data: Value,
    pub stale: bool,
}

fn binding(v: &Value) -> Result<Option<Binding>, CoreError> {
    if v.get("source").is_none() {
        return Ok(None);
    }
    let b: Binding = serde_json::from_value(v.clone())
        .map_err(|_| CoreError::InvalidDsl("expected {source, path, fallback?}".into()))?;
    validate_source_name(&b.source)?;
    if b.path.len() > 256
        || (!b.path.is_empty() && b.path.split('.').any(str::is_empty))
        || b.fallback.as_ref().is_some_and(|s| s.len() > 1024)
    {
        return Err(CoreError::InvalidDsl(
            "invalid binding path or fallback".into(),
        ));
    }
    Ok(Some(b))
}

pub fn dependencies(doc: &Value) -> Result<BTreeSet<String>, CoreError> {
    fn visit(v: &Value, names: &mut BTreeSet<String>, count: &mut usize) -> Result<(), CoreError> {
        if let Some(b) = binding(v)? {
            names.insert(b.source);
            *count += 1;
            if *count > 128 || names.len() > 16 {
                return Err(CoreError::InvalidDsl(
                    "limit of 128 bindings and 16 sources per screen".into(),
                ));
            }
        } else {
            match v {
                Value::Object(map) => {
                    for (key, child) in map {
                        if matches!(key.as_str(), "type" | "glyph" | "dither" | "bit_depth")
                            && child.get("source").is_some()
                        {
                            return Err(CoreError::InvalidDsl(
                                "only display text can be bound".into(),
                            ));
                        }
                        visit(child, names, count)?;
                    }
                }
                Value::Array(arr) => {
                    for child in arr {
                        visit(child, names, count)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    let mut names = crate::templates::aliases(doc)?.into_values().collect();
    visit(doc, &mut names, &mut 0)?;
    Ok(names)
}

pub fn resolve(doc: &mut Value, samples: &BTreeMap<String, Sample>) -> Result<(), CoreError> {
    crate::templates::render(doc, samples)?;
    resolve_field(doc, samples, false)
}

fn resolve_field(
    doc: &mut Value,
    samples: &BTreeMap<String, Sample>,
    chart_array: bool,
) -> Result<(), CoreError> {
    if let Some(b) = binding(doc)? {
        let sample = samples
            .get(&b.source)
            .ok_or_else(|| CoreError::InvalidDsl(format!("unknown source '{}'", b.source)))?;
        let mut field = Some(&sample.data);
        if !b.path.is_empty() {
            for key in b.path.split('.') {
                field = field.and_then(|v| {
                    if v.is_array() {
                        v.get(key.parse::<usize>().ok()?)
                    } else {
                        v.get(key)
                    }
                });
            }
        }
        if chart_array {
            *doc = match field {
                Some(Value::Array(items)) if items.len() <= 128 => Value::Array(items.clone()),
                Some(Value::Array(_)) => {
                    return Err(CoreError::InvalidDsl("chart exceeds 128 points".into()));
                }
                _ => Value::Array(Vec::new()),
            };
            return Ok(());
        }
        let value = match field {
            Some(Value::String(s)) if s.len() <= 1024 => Some(s.clone()),
            Some(v @ (Value::Number(_) | Value::Bool(_))) => Some(v.to_string()),
            _ => None,
        };
        let mut text = value.unwrap_or_else(|| b.fallback.unwrap_or_else(|| "—".into()));
        if sample.stale {
            text.push_str(" (stale)")
        }
        *doc = Value::String(text);
    } else {
        match doc {
            Value::Object(map) => {
                let sparkline = map.get("type").and_then(Value::as_str) == Some("sparkline");
                let bars = map.get("type").and_then(Value::as_str) == Some("bar_chart");
                for (key, child) in map {
                    let series = (sparkline
                        && matches!(key.as_str(), "values" | "secondary_bars" | "labels"))
                        || (bars && key == "items");
                    resolve_field(child, samples, series)?
                }
            }
            Value::Array(arr) => {
                for child in arr {
                    resolve_field(child, samples, false)?
                }
            }
            _ => {}
        }
    }
    Ok(())
}
