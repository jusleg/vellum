//! Opt-in Liquid. Only layout-authored strings are templates. Never evaluate
//! values from a source or reinterpret rendered text as a layout.
use crate::error::CoreError;
use crate::{
    bindings::{Sample, validate_source_name},
    error::CoreError::InvalidDsl,
};
use liquid_lib::stdlib;
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    io::{self, Write},
    sync::{Arc, LazyLock, Mutex},
};

type Result<T> = std::result::Result<T, CoreError>;

pub fn aliases(doc: &Value) -> Result<BTreeMap<String, String>> {
    let Some(raw) = doc.get("sources") else {
        return Ok(BTreeMap::new());
    };
    let map = raw
        .as_object()
        .filter(|m| !m.is_empty() && m.len() <= 16)
        .ok_or_else(|| InvalidDsl("sources must map 1 to 16 aliases to source names".into()))?;
    map.iter()
        .map(|(alias, v)| {
            if !alias
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
                || alias.len() > 64
                || !alias
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || matches!(
                    alias.as_str(),
                    "stale"
                        | "source"
                        | "true"
                        | "false"
                        | "nil"
                        | "null"
                        | "empty"
                        | "blank"
                        | "forloop"
                )
            {
                return Err(InvalidDsl(format!("invalid Liquid alias '{alias}'")));
            }
            let name = v
                .as_str()
                .ok_or_else(|| InvalidDsl("expected source name".into()))?;
            validate_source_name(name)?;
            Ok((alias.clone(), name.to_owned()))
        })
        .collect()
}

// Deliberately omit partials, assignment, capture and expanding string filters.
static PARSER: LazyLock<liquid::Parser> = LazyLock::new(|| {
    liquid::ParserBuilder::new()
        .block(stdlib::IfBlock)
        .block(stdlib::UnlessBlock)
        .block(stdlib::ForBlock)
        .filter(stdlib::Default)
        .filter(stdlib::Upcase)
        .filter(stdlib::Downcase)
        .filter(stdlib::Capitalize)
        .filter(stdlib::Strip)
        .filter(stdlib::Size)
        .filter(stdlib::First)
        .filter(stdlib::Last)
        .filter(stdlib::Date)
        .filter(stdlib::Plus)
        .filter(stdlib::Minus)
        .filter(stdlib::Times)
        .filter(stdlib::DividedBy)
        .filter(stdlib::Round)
        .filter(stdlib::Floor)
        .filter(stdlib::Ceil)
        .build()
        .expect("static Liquid parser")
});

type Cache = VecDeque<(String, Arc<liquid::Template>)>;
static CACHE: Mutex<Cache> = Mutex::new(VecDeque::new());

fn compile(src: &str) -> Result<Arc<liquid::Template>> {
    if let Some((_, t)) = CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(s, _)| s == src)
    {
        return Ok(Arc::clone(t));
    }
    let template = Arc::new(
        PARSER
            .parse(src)
            .map_err(|e| InvalidDsl(format!("Liquid syntax: {e}")))?,
    );
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 32 {
        cache.pop_front();
    }
    cache.push_back((src.to_owned(), Arc::clone(&template)));
    Ok(template)
}

struct Output {
    bytes: Vec<u8>,
    limit: usize,
}
impl Write for Output {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.bytes.len() + buf.len() > self.limit {
            return Err(io::Error::other("Liquid output too long"));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// Liquid evaluates ranges before applying a limit. Only allow a single loop
// over a dotted array path per field and cap it before the engine sees it.
fn bounded(src: &str) -> Result<String> {
    if src.len() > 4096 || src.matches("{%").count() + src.matches("{{").count() > 32 {
        return Err(InvalidDsl(
            "Liquid field exceeds 4096 bytes or 32 tags".into(),
        ));
    }
    let mut out = String::new();
    let mut rest = src;
    let mut has_for = false;
    while let Some((before, tail)) = rest.split_once("{%") {
        let (tag, after) = tail
            .split_once("%}")
            .ok_or_else(|| InvalidDsl("unclosed Liquid tag".into()))?;
        if tag.contains("{%") || tag.contains('(') {
            return Err(InvalidDsl(
                "nested delimiters and ranges are unsupported".into(),
            ));
        }
        let parts: Vec<_> = tag.trim_matches('-').split_whitespace().collect();
        out.push_str(before);
        out.push_str("{%");
        if parts.first() == Some(&"for") {
            let ["for", var, "in", path] = parts.as_slice() else {
                return Err(InvalidDsl("use for item in alias.path".into()));
            };
            let valid_var = var
                .as_bytes()
                .first()
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
                && var.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_');
            if has_for
                || !valid_var
                || !path
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.".contains(&c))
            {
                return Err(InvalidDsl(
                    "use one Liquid loop per field over a source array".into(),
                ));
            }
            has_for = true;
            out.push_str(tag.trim_end_matches('-'));
            out.push_str(" limit:128 ");
            if tag.ends_with('-') {
                out.push('-');
            }
        } else {
            out.push_str(tag);
        }
        out.push_str("%}");
        rest = after;
    }
    out.push_str(rest);
    Ok(out)
}

struct Context {
    globals: liquid::Object,
    fields: usize,
    remaining: usize,
}
impl Context {
    fn render(&mut self, src: &str) -> Result<String> {
        self.fields += 1;
        if self.fields > 128 {
            return Err(InvalidDsl("over 128 Liquid fields".into()));
        }
        let template = compile(&bounded(src)?)?;
        let mut out = Output {
            bytes: Vec::new(),
            limit: self.remaining.min(4096),
        };
        template.render_to(&mut out, &self.globals).map_err(|_| {
            InvalidDsl("Liquid render failed; check data paths, filters and output limits".into())
        })?;
        self.remaining -= out.bytes.len();
        String::from_utf8(out.bytes).map_err(|_| InvalidDsl("Liquid emitted invalid UTF-8".into()))
    }
    fn visit(&mut self, v: &mut Value, key: &str, depth: usize) -> Result<()> {
        if depth > 16 {
            return Err(InvalidDsl(
                "layout nesting exceeds maximum Liquid evaluation depth".into(),
            ));
        }
        match v {
            Value::String(s) if s.contains("{{") || s.contains("{%") => {
                if matches!(key, "type" | "glyph" | "bit_depth" | "dither") {
                    return Err(InvalidDsl("Liquid cannot change layout structure".into()));
                }
                let text = self.render(s)?;
                *v = if matches!(key, "values" | "secondary_bars") {
                    let numbers: Vec<f32> = serde_json::from_str(&text).map_err(|_| {
                        InvalidDsl("Liquid graph must produce a numeric JSON array".into())
                    })?;
                    if numbers.iter().any(|n| !n.is_finite()) {
                        return Err(InvalidDsl("Liquid graph numbers must be finite".into()));
                    }
                    serde_json::json!(numbers)
                } else if key == "labels" {
                    let labels: Vec<String> = serde_json::from_str(&text).map_err(|_| {
                        InvalidDsl("Liquid labels must produce a JSON string array".into())
                    })?;
                    serde_json::json!(labels)
                } else {
                    Value::String(text)
                };
            }
            Value::Object(map) if !map.contains_key("source") => {
                for (k, child) in map {
                    self.visit(child, k, depth + 1)?;
                }
            }
            Value::Array(items) => {
                for child in items {
                    self.visit(child, key, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub fn render(doc: &mut Value, samples: &BTreeMap<String, Sample>) -> Result<()> {
    let names = aliases(doc)?;
    if names.is_empty() {
        return Ok(());
    }
    if let Some(obj) = doc.as_object_mut() {
        obj.remove("sources");
    }
    let mut globals = liquid::Object::new();
    let mut stale = liquid::Object::new();
    for (alias, name) in names {
        let sample = samples
            .get(&name)
            .ok_or_else(|| InvalidDsl(format!("unknown source '{name}'")))?;
        let value = liquid::model::to_value(&sample.data)
            .map_err(|_| InvalidDsl("invalid Liquid source data".into()))?;
        stale.insert(
            alias.clone().into(),
            liquid::model::Value::scalar(sample.stale),
        );
        globals.insert(alias.into(), value);
    }
    globals.insert("stale".into(), liquid::model::Value::Object(stale));
    Context {
        globals,
        fields: 0,
        remaining: 64 * 1024,
    }
    .visit(doc, "", 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::{dependencies, resolve};
    use serde_json::json;

    fn resolve_example(mut doc: Value) -> Result<Value> {
        let data = json!({"text":"hi","temp":11,"literal":"{{ w.temp }}","samples":[2,3,5],
        "bars":[{"label":"Home","display_value":"3 kW","value":3}],
        "long": vec![1;200],"huge":"X".repeat(4097)});
        let samples = BTreeMap::from([("weather.local".to_owned(), Sample { data, stale: true })]);
        dependencies(&doc)?;
        resolve(&mut doc, &samples)?;
        Ok(doc)
    }

    #[test]
    fn liquid_text_graphs_and_no_second_pass() {
        let doc = json!({"sources":{"w":"weather.local"},
           "title":"{% if w.text == 'hi' %}Hello{% else %}Bye{% endif %}{% if stale.w %} (stale){% endif %}",
           "subtitle":"{{ w.temp | times: 2 }} {{ w.text | upcase }}",
           "footer":"{{ w.literal }}",
           "body":{"type":"sparkline","values":"[{% for v in w.samples %}{{ v | plus: 1 }}{% unless forloop.last %},{% endunless %}{% endfor %}]",
           "labels":"[{% for v in w.samples %}\"{{ v }}h\"{% unless forloop.last %},{% endunless %}{% endfor %}]",
           "secondary_bars":{"source":"weather.local","path":"samples"}}});
        let resolved = resolve_example(doc).unwrap();
        assert_eq!(resolved["title"], "Hello (stale)");
        assert_eq!(resolved["subtitle"], "22 HI");
        assert_eq!(resolved["footer"], "{{ w.temp }}");
        assert_eq!(resolved["body"]["values"], json!([3.0, 4.0, 6.0]));
        assert_eq!(resolved["body"]["labels"], json!(["2h", "3h", "5h"]));
        assert_eq!(resolved["body"]["secondary_bars"], json!([2, 3, 5]));
        let typed: crate::dsl::ScreenDoc = serde_json::from_value(resolved).unwrap();
        typed.validate().unwrap();
        let bars=resolve_example(json!({"title":"Power","body":{"type":"bar_chart","items":{"source":"weather.local","path":"bars"}}})).unwrap();
        let typed: crate::dsl::ScreenDoc = serde_json::from_value(bars).unwrap();
        typed.validate().unwrap();
        let literal = json!({"title":"{{ w.text }}"});
        assert_eq!(resolve_example(literal.clone()).unwrap(), literal);
    }
    #[test]
    fn liquid_limits_and_invalid_templates() {
        let with_title =
            |title: &str| resolve_example(json!({"sources":{"w":"weather.local"},"title":title}));
        let rendered = with_title("{% for n in w.long %}x{% endfor %}").unwrap();
        assert_eq!(rendered["title"].as_str().unwrap().len(), 128);
        for bad in [
            "{% for n in (1..999999) %}x{% endfor %}",
            "{% for a in w.long %}{% for b in w.long %}x{% endfor %}{% endfor %}",
            "{% include 'outside' %}",
            "{% capture x %}x{% endcapture %}",
            "{% if w.text %}",
            "{{ w.huge }}",
            "{{ w.temp | unknown }}",
        ] {
            assert!(with_title(bad).is_err(), "{bad}");
        }
        assert!(with_title(&"{{ w.text }}".repeat(33)).is_err());
        assert!(
            resolve_example(
                json!({"sources":{"w":"weather.local"},"body":{"type":"{{ w.text }}"}})
            )
            .is_err()
        );
        assert!(resolve_example(json!({"sources":{"w":"weather.local"},"body":{"type":"sparkline","values":"{{ w.text }}"}})).is_err());
        assert!(dependencies(&json!({"sources":{"stale":"name"}})).is_err());
        assert!(dependencies(&json!({"sources":{"w":"bad name"}})).is_err());
    }
}
