//! Fills a config-only carrier's request templates from the booking.

use serde_json::{Map, Value};

use crate::data::ShipmentRequest;
use crate::json;
use crate::money::Money;

/// Fills a config-only carrier's request templates: `{receiverName}`, `{sender.phone}`,
/// `{cashOnDelivery}` (major units, a number), `{cashOnDelivery.minor}`, `{trackingNumber}`…
///
/// A string that is exactly one placeholder keeps the value's type (a number stays a number, null
/// drops the key); placeholders inside longer text are interpolated. Objects and lists are filled
/// recursively.
///
/// ```
/// use couriers_eg::{Money, ShipmentRequest, Template};
/// use serde_json::json;
///
/// let request = ShipmentRequest { reference: "ORD-1".into(), city: "Cairo".into(), cash_on_delivery: Money::egp(47_500), ..Default::default() };
/// let context = Template::booking_context(&request);
/// let body = Template::fill(&json!({"ref": "{reference}", "cod": "{cashOnDelivery}", "note": "COD {cashOnDelivery.minor} in {city}", "floor": "{floor}"}), &context);
///
/// assert_eq!(body, json!({"ref": "ORD-1", "cod": 475.0, "note": "COD 47500 in Cairo"}));
/// ```
pub struct Template;

impl Template {
    /// The template filled from `context`; keys whose exact placeholder is null are dropped.
    pub fn fill(template: &Value, context: &Map<String, Value>) -> Value {
        match template {
            Value::Object(map) => Value::Object(
                map.iter()
                    .filter_map(|(key, value)| {
                        let filled = Self::fill(value, context);
                        (!filled.is_null()).then(|| (key.clone(), filled))
                    })
                    .collect(),
            ),
            Value::Array(list) => Value::Array(
                list.iter()
                    .map(|value| Self::fill(value, context))
                    .filter(|value| !value.is_null())
                    .collect(),
            ),
            Value::String(text) => Self::value(text, context),
            other => other.clone(),
        }
    }

    /// One string filled: an exact placeholder keeps its value's type; otherwise interpolated text.
    pub fn value(template: &str, context: &Map<String, Value>) -> Value {
        if let Some(name) = exact_placeholder(template) {
            return lookup(context, name).cloned().unwrap_or(Value::Null);
        }
        Value::String(replace_placeholders(template, |name| {
            match lookup(context, name) {
                Some(Value::Bool(b)) => if *b { "true" } else { "false" }.to_string(),
                Some(value) if json::is_scalar(value) => json::to_text(value),
                _ => String::new(),
            }
        }))
    }

    /// A path template: every placeholder URL-encoded (`orders/{externalId}/label`).
    pub fn path(template: &str, context: &Map<String, Value>) -> String {
        replace_placeholders(template, |name| {
            json::raw_url_encode(&lookup(context, name).map(json::to_text).unwrap_or_default())
        })
    }

    /// The values a template can name: the booking's fields by their camelCase names (money as major
    /// units, plus `.minor` and `.currency`).
    pub fn booking_context(request: &ShipmentRequest) -> Map<String, Value> {
        let mut context = Map::new();
        let text = |value: &str| Value::String(value.to_string());
        let optional = |value: &Option<String>| value.as_deref().map_or(Value::Null, text);
        context.insert("reference".into(), text(&request.reference));
        context.insert("receiverName".into(), text(&request.receiver_name));
        context.insert("receiverPhone".into(), text(&request.receiver_phone));
        context.insert(
            "receiverSecondPhone".into(),
            optional(&request.receiver_second_phone),
        );
        context.insert("receiverEmail".into(), optional(&request.receiver_email));
        context.insert("addressLine".into(), text(&request.address_line));
        context.insert("building".into(), optional(&request.building));
        context.insert("floor".into(), optional(&request.floor));
        context.insert("apartment".into(), optional(&request.apartment));
        context.insert("area".into(), optional(&request.area));
        context.insert("city".into(), text(&request.city));
        context.insert("governorate".into(), optional(&request.governorate));
        context.insert(
            "latitude".into(),
            request.latitude.map_or(Value::Null, Value::from),
        );
        context.insert(
            "longitude".into(),
            request.longitude.map_or(Value::Null, Value::from),
        );
        context.insert("description".into(), text(&request.description));
        context.insert("pieces".into(), request.pieces.into());
        Self::insert_money(&mut context, "cashOnDelivery", &request.cash_on_delivery);
        Self::insert_money(&mut context, "declaredValue", &request.declared_value);
        context.insert("fragile".into(), request.fragile.into());
        context.insert("insure".into(), request.insure.into());
        context.insert("waybillNote".into(), text(&request.waybill_note));
        context.insert("locality".into(), optional(&request.locality));
        context.insert(
            "weightGrams".into(),
            request.weight_grams.map_or(Value::Null, Value::from),
        );
        context.insert("allowOpen".into(), request.allow_open.into());
        context.insert("courier".into(), optional(&request.courier));
        context.insert(
            "photoUrls".into(),
            Value::Array(request.photo_urls.iter().map(|u| text(u)).collect()),
        );
        context
    }

    /// Adds `name` (major units), `name.minor` and `name.currency`.
    pub fn insert_money(context: &mut Map<String, Value>, name: &str, money: &Money) {
        context.insert(name.into(), json::round2(money.minor as f64 / 100.0));
        context.insert(format!("{name}.minor"), money.minor.into());
        context.insert(format!("{name}.currency"), money.currency.clone().into());
    }
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.'
}

fn exact_placeholder(template: &str) -> Option<&str> {
    let name = template.strip_prefix('{')?.strip_suffix('}')?;
    (!name.is_empty() && name.chars().all(is_name_char)).then_some(name)
}

fn replace_placeholders(template: &str, mut replace: impl FnMut(&str) -> String) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) if close > 0 && after[..close].chars().all(is_name_char) => {
                out.push_str(&replace(&after[..close]));
                rest = &after[close + 1..];
            }
            _ => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn lookup<'a>(context: &'a Map<String, Value>, path: &str) -> Option<&'a Value> {
    match context.get(path) {
        Some(value) => (!value.is_null()).then_some(value),
        None => {
            let (first, rest) = path.split_once('.')?;
            json::get(context.get(first)?, rest)
        }
    }
}
