//! Small helpers for reading carriers' JSON the way the PHP package reads it (`data_get`, casts).

use serde_json::{Map, Value};

/// The value at a dot path ("data.items.0.id"), `None` when missing or `null`.
pub(crate) fn get<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    if !path.is_empty() {
        for segment in path.split('.') {
            current = match current {
                Value::Object(map) => map.get(segment)?,
                Value::Array(list) => list.get(segment.parse::<usize>().ok()?)?,
                _ => return None,
            };
        }
    }
    (!current.is_null()).then_some(current)
}

/// A value as PHP's `(string)` cast reads it: null and false are "", true is "1", whole floats
/// drop their ".0", arrays and objects are their JSON text.
pub(crate) fn to_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(true) => "1".into(),
        Value::Bool(false) => String::new(),
        Value::Number(n) => number_text(n),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The text at a dot path, `None` when missing, null or empty.
pub(crate) fn text(value: &Value, path: &str) -> Option<String> {
    get(value, path)
        .map(to_text)
        .filter(|text| !text.is_empty())
}

fn number_text(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    if let Some(u) = n.as_u64() {
        return u.to_string();
    }
    let f = n.as_f64().unwrap_or(0.0);
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        f.to_string()
    }
}

/// PHP truthiness: null, false, 0, "", "0" and empty arrays are false.
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty() && s != "0",
        Value::Array(list) => !list.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// A number as PHP's `(float)` cast reads it (numeric strings included, anything else 0).
pub(crate) fn to_f64(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => parse_leading_number(s),
        Some(Value::Bool(true)) => 1.0,
        _ => 0.0,
    }
}

fn parse_leading_number(text: &str) -> f64 {
    let text = text.trim();
    let mut end = 0;
    for (i, c) in text.char_indices() {
        if c.is_ascii_digit() || c == '.' || ((c == '-' || c == '+') && i == 0) {
            end = i + c.len_utf8();
        } else {
            break;
        }
    }
    text[..end].parse().unwrap_or(0.0)
}

/// Whether the value is a scalar PHP would interpolate (string, number, bool).
pub(crate) fn is_scalar(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
}

/// An object with the entries whose value passes `keep`, in order.
pub(crate) fn filter_object(map: Map<String, Value>, keep: impl Fn(&Value) -> bool) -> Value {
    Value::Object(map.into_iter().filter(|(_, v)| keep(v)).collect())
}

/// Drops `null`s (PHP `array_filter($a, fn ($v) => $v !== null)`).
pub(crate) fn not_null(value: &Value) -> bool {
    !value.is_null()
}

/// Drops `null`s and empty strings.
pub(crate) fn filled(value: &Value) -> bool {
    !value.is_null() && value.as_str() != Some("")
}

/// A float rounded to two decimals, as a JSON number.
pub(crate) fn round2(value: f64) -> Value {
    Value::from((value * 100.0).round() / 100.0)
}

/// Text cut to at most `max` characters (not bytes).
pub(crate) fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Compares two strings in time independent of where they first differ.
pub(crate) fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// PHP's `rawurlencode`: everything but `A-Z a-z 0-9 - _ . ~` percent-encoded.
pub(crate) fn raw_url_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Decodes `application/x-www-form-urlencoded` text into ordered pairs.
pub(crate) fn form_decode(text: &str) -> Vec<(String, String)> {
    text.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(key), percent_decode(value))
        })
        .collect()
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = |b: u8| (b as char).to_digit(16);
                match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    (Some(high), Some(low)) => {
                        out.push((high * 16 + low) as u8);
                        i += 2;
                    }
                    _ => out.push(b'%'),
                }
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Flattens a JSON object into form/query pairs the way PHP's `http_build_query` does
/// (`a[b]=c`, booleans as 1/0, nulls left out).
pub(crate) fn query_pairs(value: &Value) -> Vec<(String, String)> {
    fn walk(prefix: String, value: &Value, out: &mut Vec<(String, String)>) {
        match value {
            Value::Null => {}
            Value::Bool(b) => out.push((prefix, if *b { "1" } else { "0" }.into())),
            Value::Object(map) => {
                for (key, value) in map {
                    walk(format!("{prefix}[{key}]"), value, out);
                }
            }
            Value::Array(list) => {
                for (index, value) in list.iter().enumerate() {
                    walk(format!("{prefix}[{index}]"), value, out);
                }
            }
            other => out.push((prefix, to_text(other))),
        }
    }
    let mut out = Vec::new();
    if let Value::Object(map) = value {
        for (key, value) in map {
            walk(key.clone(), value, &mut out);
        }
    }
    out
}

/// Lower-case hex of bytes.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_dot_paths_into_objects_and_lists() {
        let value = json!({"data": {"items": [{"id": 7}], "none": null}});
        assert_eq!(get(&value, "data.items.0.id"), Some(&json!(7)));
        assert_eq!(get(&value, "data.none"), None);
        assert_eq!(get(&value, "data.missing"), None);
    }

    #[test]
    fn casts_like_php() {
        assert_eq!(to_text(&json!(475.0)), "475");
        assert_eq!(to_text(&json!(4.75)), "4.75");
        assert_eq!(to_text(&json!(true)), "1");
        assert_eq!(to_f64(Some(&json!("12.5"))), 12.5);
    }

    #[test]
    fn form_round_trip() {
        assert_eq!(
            form_decode("bizContent=%7B%22a%22%3A1%7D&x=a+b"),
            vec![
                ("bizContent".into(), "{\"a\":1}".into()),
                ("x".into(), "a b".into())
            ]
        );
        assert_eq!(raw_url_encode("a b/ü"), "a%20b%2F%C3%BC");
    }
}
