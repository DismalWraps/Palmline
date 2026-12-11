// SPDX-License-Identifier: GPL-3.0-or-later
//! A small JSON writer for `mods list --json`: keys in the order given, two
//! spaces of indentation, strings escaped as RFC 8259 asks.

use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    /// A non-finite number is written as `null`.
    Float(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn str(s: &str) -> Json {
        Json::Str(s.to_owned())
    }

    /// A path as text (lossy where it is not Unicode).
    pub fn path(p: &Path) -> Json {
        Json::Str(p.to_string_lossy().into_owned())
    }

    pub fn obj<const N: usize>(fields: [(&str, Json); N]) -> Json {
        Json::Obj(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }

    /// A TOML value as JSON (dates become strings).
    pub fn from_toml(v: &toml::Value) -> Json {
        match v {
            toml::Value::String(s) => Json::Str(s.clone()),
            toml::Value::Integer(i) => Json::Int(*i),
            toml::Value::Float(f) => Json::Float(*f),
            toml::Value::Boolean(b) => Json::Bool(*b),
            toml::Value::Datetime(d) => Json::Str(d.to_string()),
            toml::Value::Array(items) => Json::Arr(items.iter().map(Json::from_toml).collect()),
            toml::Value::Table(t) => Json::Obj(t.iter().map(|(k, v)| (k.clone(), Json::from_toml(v))).collect()),
        }
    }

    /// The document, indented.
    pub fn render(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, 0);
        out
    }

    fn write(&self, out: &mut String, depth: usize) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Int(i) => out.push_str(&i.to_string()),
            Json::Float(f) if f.is_finite() => {
                let text = f.to_string();
                out.push_str(&text);
            }
            Json::Float(_) => out.push_str("null"),
            Json::Str(s) => escape(s, out),
            Json::Arr(items) if items.is_empty() => out.push_str("[]"),
            Json::Obj(fields) if fields.is_empty() => out.push_str("{}"),
            Json::Arr(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    out.push_str(if i == 0 { "\n" } else { ",\n" });
                    indent(out, depth + 1);
                    item.write(out, depth + 1);
                }
                out.push('\n');
                indent(out, depth);
                out.push(']');
            }
            Json::Obj(fields) => {
                out.push('{');
                for (i, (key, value)) in fields.iter().enumerate() {
                    out.push_str(if i == 0 { "\n" } else { ",\n" });
                    indent(out, depth + 1);
                    escape(key, out);
                    out.push_str(": ");
                    value.write(out, depth + 1);
                }
                out.push('\n');
                indent(out, depth);
                out.push('}');
            }
        }
    }
}

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn escape(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_escaped() {
        assert_eq!(Json::str("a\"b\\c\nd\u{1}").render(), r#""a\"b\\c\nd\u0001""#);
        assert_eq!(Json::path(Path::new(r"C:\Palmline\mods")).render(), r#""C:\\Palmline\\mods""#);
    }

    #[test]
    fn documents_are_indented_with_keys_in_order() {
        let doc = Json::obj([("b", Json::Int(1)), ("a", Json::Arr(vec![Json::Null, Json::Bool(true)])), ("e", Json::Arr(vec![]))]);
        assert_eq!(doc.render(), "{\n  \"b\": 1,\n  \"a\": [\n    null,\n    true\n  ],\n  \"e\": []\n}");
    }

    #[test]
    fn numbers() {
        assert_eq!(Json::Float(1.5).render(), "1.5");
        assert_eq!(Json::Float(f64::NAN).render(), "null");
        assert_eq!(Json::Int(-3).render(), "-3");
    }
}
