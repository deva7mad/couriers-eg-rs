//! Scrubs what goes into the call log.

use serde_json::{Map, Value};

/// Scrubs what goes into the call log ([`crate::CallLogger`]): credentials (keys, passwords, tokens,
/// signatures) and the receiver's personal details (name, phones, email, address, location) become
/// `"[redacted]"`; long strings (a base64 label) are cut to a note of their size. What's left
/// (references, tracking numbers, statuses, amounts, error messages) is what debugging needs.
///
/// ```
/// use couriers_eg::Redactor;
/// use serde_json::json;
///
/// let scrubbed = Redactor::scrub(&json!({"api_key": "k", "receiver": {"phone": "010"}, "trackingNumber": "T1"}));
/// assert_eq!(scrubbed, json!({"api_key": "[redacted]", "receiver": "[redacted]", "trackingNumber": "T1"}));
/// ```
pub struct Redactor;

const SECRET: &[&str] = &[
    "authorization",
    "apikey",
    "apiaccount",
    "password",
    "accountpin",
    "token",
    "secret",
    "digest",
    "privatekey",
    "clientinfo",
    "clientid",
    "username",
    "customercode",
];

const PERSONAL: &[&str] = &[
    "name",
    "phone",
    "mobile",
    "email",
    "address",
    "street",
    "line1",
    "line2",
    "line3",
    "firstline",
    "secondline",
    "building",
    "floor",
    "apartment",
    "flats",
    "latitude",
    "longitude",
    "geolocation",
    "contact",
    "receiver",
    "consignee",
    "customer",
];

/// Kept even though they contain a word above (a carrier's own reference is not personal).
const KEEP: &[&str] = &[
    "businessreference",
    "merchantorderreference",
    "customerreferencenumber",
    "trackingnumber",
    "statusname",
    "statusenname",
    "phasename",
    "networkname",
    "lastcentername",
    "scannetworkname",
    "itemname",
];

const MAX_STRING: usize = 1000;

impl Redactor {
    /// What a scrubbed value reads.
    pub const MASK: &'static str = "[redacted]";

    /// A copy with sensitive keys masked and long strings cut, at any depth.
    pub fn scrub(value: &Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(key, value)| {
                        let scrubbed = if Self::is_sensitive(key) {
                            Value::String(Self::MASK.into())
                        } else {
                            Self::scrub(value)
                        };
                        (key.clone(), scrubbed)
                    })
                    .collect::<Map<String, Value>>(),
            ),
            Value::Array(list) => Value::Array(list.iter().map(Self::scrub).collect()),
            Value::String(text) => Value::String(Self::scrub_text(text)),
            other => other.clone(),
        }
    }

    /// A string cut to a note of its size when it is longer than 1,000 bytes.
    pub fn scrub_text(text: &str) -> String {
        if text.len() > MAX_STRING {
            format!("[{} bytes omitted]", text.len())
        } else {
            text.to_string()
        }
    }

    /// Whether a key holds a credential or a personal detail: matched against the lower-cased key
    /// with `_`, `-` and spaces removed, as a substring.
    pub fn is_sensitive(key: &str) -> bool {
        let flat: String = key
            .to_lowercase()
            .chars()
            .filter(|c| !matches!(c, '_' | '-' | ' '))
            .collect();
        if KEEP.contains(&flat.as_str()) {
            return false;
        }
        SECRET
            .iter()
            .chain(PERSONAL)
            .any(|word| flat.contains(word))
    }
}
