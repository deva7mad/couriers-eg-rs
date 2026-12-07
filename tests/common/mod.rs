//! Shared test helpers.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use couriers_eg::{
    CarrierCall, Config, Couriers, Governorate, Money, Parcel, ParcelSize, ShipmentKind,
};
use serde_json::Value;

/// The rate cards the pricing tests run against (same numbers as the PHP package's fixture).
pub fn rate_cards() -> Value {
    serde_json::from_str(include_str!("../fixtures/rate_cards.json")).expect("valid fixture")
}

/// A parcel with the PHP tests' defaults: 1 kg, medium, insured, nothing to collect.
pub struct ParcelSpec {
    pub governorate: Governorate,
    pub localities: Vec<&'static str>,
    pub grams: u32,
    pub weight_known: bool,
    pub size: ParcelSize,
    pub cod: i64,
    pub declared: i64,
    pub insure: bool,
    pub allow_open: bool,
    pub kind: ShipmentKind,
}

impl ParcelSpec {
    pub fn new(governorate: Governorate) -> Self {
        Self {
            governorate,
            localities: Vec::new(),
            grams: 1000,
            weight_known: true,
            size: ParcelSize::Medium,
            cod: 0,
            declared: 0,
            insure: true,
            allow_open: false,
            kind: ShipmentKind::Forward,
        }
    }

    pub fn build(self) -> Parcel {
        Parcel {
            governorate: Some(self.governorate),
            localities: self.localities.into_iter().map(String::from).collect(),
            weight_grams: self.grams,
            weight_known: self.weight_known,
            size: self.size,
            size_known: true,
            declared_value: Money::egp(self.declared),
            cash_on_delivery: Money::egp(self.cod),
            insure: self.insure,
            allow_open: self.allow_open,
            kind: self.kind,
        }
    }
}

/// Lines as the PHP tests write them.
pub fn lines(pairs: &[(&str, i64)]) -> Vec<(String, i64)> {
    pairs
        .iter()
        .map(|(name, minor)| (name.to_string(), *minor))
        .collect()
}

/// A manager that records every carrier call.
pub fn recording(config: Config) -> (Couriers, Arc<Mutex<Vec<CarrierCall>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&calls);
    let couriers = Couriers::builder(config)
        .logger(move |call: &CarrierCall| sink.lock().unwrap().push(call.clone()))
        .build();
    (couriers, calls)
}

/// The decoded form fields of a request body.
pub fn form(body: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(body);
    text.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(key), decode(value))
        })
        .collect()
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                out.push(
                    u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap(), 16)
                        .unwrap(),
                );
                i += 2;
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8(out).unwrap()
}

/// The `bizContent` J&T request body, decoded.
pub fn biz_content(body: &[u8]) -> Value {
    let fields = form(body);
    let content = fields
        .iter()
        .find(|(key, _)| key == "bizContent")
        .map(|(_, value)| value.clone())
        .expect("a bizContent field");
    serde_json::from_str(&content).expect("bizContent is JSON")
}
