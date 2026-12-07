//! Contract rate cards: quotes from the prices in your contracts, line by line in piastres.
//!
//! A card is the contract stated the way the contract states it (EGP and percent), as JSON:
//!
//! - `rates`: a price table (Bosta: kind × zone; J&T: zone × first/extra kg; SideUp: courier × zone;
//!   zone cards: zone, or kind × zone);
//! - `fees`: flat numbers (size fees, COD, insurance, postal, VAT…);
//! - `zones`: governorate key → zone id (`""` = not served);
//! - `city_zones`: `[{zone, names}]`, towns priced apart from their governorate (Obour, North Coast…).
//!
//! Each line is rounded to the piastre. Pure: no I/O, so every price is unit-tested.

mod bosta;
mod jnt;
mod sideup;
mod zone;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use bosta::BostaRateCard;
pub use jnt::JntRateCard;
pub use sideup::SideUpRateCard;
pub use zone::ZoneRateCard;

use crate::data::{Parcel, Quote};
use crate::json;

/// A contract's prices: one of the built-in carriers' own arithmetic, or the common zone shape.
#[derive(Clone, Debug, PartialEq)]
pub enum RateCard {
    /// Bosta's contract.
    Bosta(BostaRateCard),
    /// J&T's contract.
    Jnt(JntRateCard),
    /// SideUp's price list (one quote per courier).
    SideUp(SideUpRateCard),
    /// The common Egyptian contract shape, for any carrier (`"type": "zone"`).
    Zone(ZoneRateCard),
}

impl RateCard {
    /// The rate card for a carrier priced from its contract, if it is one: a card with
    /// `"type": "zone"` for any carrier, else Bosta's, J&T's or SideUp's own arithmetic.
    pub fn for_carrier(carrier: &str, card: Option<&Value>) -> Option<RateCard> {
        let card = card.filter(|card| json::truthy(card))?;
        if card.get("type").and_then(Value::as_str) == Some("zone") {
            return Some(RateCard::Zone(ZoneRateCard::new(card.clone(), carrier)));
        }
        match carrier {
            "bosta" => Some(RateCard::Bosta(BostaRateCard::new(card.clone()))),
            "jnt" => Some(RateCard::Jnt(JntRateCard::new(card.clone()))),
            "sideup" => Some(RateCard::SideUp(SideUpRateCard::new(card.clone()))),
            _ => None,
        }
    }

    /// The price of a parcel (SideUp: its cheapest courier).
    pub fn quote(&self, parcel: &Parcel) -> Quote {
        match self {
            RateCard::Bosta(card) => card.quote(parcel),
            RateCard::Jnt(card) => card.quote(parcel),
            RateCard::SideUp(card) => card.quote(parcel),
            RateCard::Zone(card) => card.quote(parcel),
        }
    }

    /// Every quote the card gives: one per courier for SideUp, else the one.
    pub fn quotes(&self, parcel: &Parcel) -> Vec<Quote> {
        match self {
            RateCard::SideUp(card) => card.quotes(parcel),
            other => vec![other.quote(parcel)],
        }
    }

    /// The zone the parcel falls in, `None` when not served.
    pub fn zone_for(&self, parcel: &Parcel) -> Option<String> {
        self.card().zone_for(parcel)
    }

    fn card(&self) -> &Card {
        match self {
            RateCard::Bosta(card) => &card.card,
            RateCard::Jnt(card) => &card.card,
            RateCard::SideUp(card) => &card.card,
            RateCard::Zone(card) => &card.card,
        }
    }

    /// A town's name for matching, in either language and however it was typed: "El-Obour City",
    /// "مدينة العبور" and "obour" all read "obour"/"عبور". Drops the article, "city" and hamza forms.
    ///
    /// ```
    /// use couriers_eg::pricing::RateCard;
    ///
    /// assert_eq!(RateCard::normalize("El-Obour City"), "obour");
    /// assert_eq!(RateCard::normalize("مدينة العبور"), "عبور");
    /// ```
    pub fn normalize(name: &str) -> String {
        let lower = name
            .trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B'))
            .to_lowercase();
        let mut evened = String::with_capacity(lower.len());
        for c in lower.chars() {
            match c {
                'أ' | 'إ' | 'آ' => evened.push('ا'),
                'ة' => evened.push('ه'),
                'ى' => evened.push('ي'),
                'ـ' => {}
                other => evened.push(other),
            }
        }
        let spaced = letters_and_numbers(&evened);
        spaced
            .split(' ')
            .filter(|word| {
                !word.is_empty() && !matches!(*word, "el" | "al" | "city" | "madinat" | "مدينه")
            })
            .map(|word| {
                if word.chars().count() > 3 && word.starts_with("ال") {
                    word.chars().skip(2).collect()
                } else {
                    word.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// A towns text box (for an admin form), one zone per line: "2: Obour, العبور, Badr".
    ///
    /// ```
    /// use couriers_eg::pricing::{CityZone, RateCard};
    ///
    /// let rows = RateCard::parse_city_zones("2: Obour, العبور\n7: Sharm El Sheikh");
    /// assert_eq!(rows[0], CityZone { zone: "2".into(), names: vec!["Obour".into(), "العبور".into()] });
    /// assert_eq!(RateCard::format_city_zones(&rows), "2: Obour, العبور\n7: Sharm El Sheikh");
    /// ```
    pub fn parse_city_zones(text: &str) -> Vec<CityZone> {
        text.lines()
            .filter_map(|line| {
                let (zone, names) = line.split_once(':')?;
                let names: Vec<String> = names
                    .split([',', '،'])
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(String::from)
                    .collect();
                let zone = zone.trim();
                (!zone.is_empty() && !names.is_empty()).then(|| CityZone {
                    zone: zone.to_string(),
                    names,
                })
            })
            .collect()
    }

    /// The towns text box for rows (the inverse of [`RateCard::parse_city_zones`]).
    pub fn format_city_zones(rows: &[CityZone]) -> String {
        rows.iter()
            .map(|row| format!("{}: {}", row.zone, row.names.join(", ")))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Towns priced apart from their governorate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CityZone {
    /// The zone they are priced in.
    pub zone: String,
    /// Their names, in any language.
    pub names: Vec<String>,
}

/// Arabic combining marks are not letters (`\p{L}`), though Rust counts some as alphabetic.
fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x0610..=0x061A | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06DC | 0x06DF..=0x06E4 | 0x06E7..=0x06E8 | 0x06EA..=0x06ED)
        || matches!(c as u32, 0x0300..=0x036F)
}

/// Runs of anything but letters and numbers become one space; trimmed.
pub(crate) fn letters_and_numbers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut gap = false;
    for c in text.chars() {
        if c.is_alphanumeric() && !is_mark(c) {
            if gap && !out.is_empty() {
                out.push(' ');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    out
}

/// The JSON of one card with the lookups every contract shares.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Card {
    pub(crate) value: Value,
}

impl Card {
    pub(crate) fn new(value: Value) -> Self {
        Self { value }
    }

    /// A flat number from `fees` (0 when missing).
    pub(crate) fn fee(&self, key: &str) -> f64 {
        json::to_f64(self.value.get("fees").and_then(|fees| fees.get(key)))
    }

    /// A price at a path into `rates`, `None` when missing or empty.
    pub(crate) fn rate(&self, path: &[&str]) -> Option<&Value> {
        let mut node = self.value.get("rates")?;
        for key in path {
            node = node.get(*key)?;
        }
        (!node.is_null() && node.as_str() != Some("")).then_some(node)
    }

    /// A town named in `city_zones` wins over its governorate; `""` or a missing governorate is not served.
    pub(crate) fn zone_for(&self, parcel: &Parcel) -> Option<String> {
        let typed: Vec<String> = parcel
            .localities
            .iter()
            .map(|l| RateCard::normalize(l))
            .filter(|l| !l.is_empty())
            .collect();
        if let Some(rows) = self.value.get("city_zones").and_then(Value::as_array) {
            for row in rows {
                let names = row
                    .get("names")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for name in names {
                    let name = RateCard::normalize(&json::to_text(&name));
                    if name.is_empty() {
                        continue;
                    }
                    let prefix = format!("{name} ");
                    if typed
                        .iter()
                        .any(|locality| *locality == name || locality.starts_with(&prefix))
                    {
                        return Some(row.get("zone").map(json::to_text).unwrap_or_default());
                    }
                }
            }
        }
        let governorate = parcel.governorate?;
        let zone = self.value.get("zones")?.get(governorate.as_str())?;
        let zone = json::to_text(zone);
        (!zone.is_empty()).then_some(zone)
    }
}

/// EGP (a contract number) to piastres, rounded.
pub(crate) fn minor(egp: f64) -> i64 {
    (egp * 100.0).round() as i64
}

/// `percent` of an amount in piastres, rounded.
pub(crate) fn percent_of(minor: i64, percent: f64) -> i64 {
    (minor as f64 * percent / 100.0).round() as i64
}

/// Whole kilograms, partial ones rounded up (0 g is 0 kg).
pub(crate) fn kilos(grams: u32) -> i64 {
    (grams as i64 + 999) / 1000
}
