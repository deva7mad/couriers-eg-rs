//! The carrier adapters: Bosta, J&T Express, SideUp, Fincart, the manual (by-hand) adapter and the
//! config-only adapter.

mod bosta;
mod configurable;
mod fincart;
mod jnt;
mod manual;
mod sideup;

pub use bosta::BostaProvider;
pub use configurable::ConfigurableProvider;
pub use fincart::FincartProvider;
pub use jnt::JntProvider;
pub use manual::ManualProvider;
pub use sideup::SideUpProvider;

use crate::pricing::letters_and_numbers;

/// For the courier, when the shopper may open the parcel before accepting it.
pub const ALLOW_OPEN_NOTE: &str = "ALLOWED TO OPEN BEFORE ACCEPTING - يسمح بفتح الشحنة قبل الاستلام";

/// A place name with Arabic spelling evened out (أ/إ/آ → ا, ة → ه, ى → ي, no diacritics) and
/// brackets dropped, for matching a typed town to a carrier's list.
///
/// ```
/// use couriers_eg::carriers::plain_place_name;
///
/// assert_eq!(plain_place_name("النزهه الجديده (جوزيف تيتو)"), plain_place_name("النزهة الجديدة"));
/// assert_eq!(plain_place_name("الزرقاء"), "الزرقا");
/// ```
pub fn plain_place_name(name: &str) -> String {
    let lower = name.to_lowercase();
    let mut unbracketed = String::with_capacity(lower.len());
    let mut rest = lower.as_str();
    while let Some(open) = rest.find('(') {
        match rest[open..].find(')') {
            Some(close) => {
                unbracketed.push_str(&rest[..open]);
                unbracketed.push(' ');
                rest = &rest[open + close + 1..];
            }
            None => break,
        }
    }
    unbracketed.push_str(rest);
    let evened: String = unbracketed
        .chars()
        .filter(|c| !matches!(*c as u32, 0x064B..=0x0652 | 0x0640 | 0x0621))
        .map(|c| match c {
            'أ' | 'إ' | 'آ' | 'ٱ' => 'ا',
            'ة' => 'ه',
            'ى' | 'ئ' => 'ي',
            'ؤ' => 'و',
            other => other,
        })
        .collect();
    letters_and_numbers(&evened)
}

/// Non-empty parts joined: the waybill note (when there is one) ahead of the text.
pub(crate) fn noted(note: &str, text: &str, separator: &str) -> String {
    [note.trim(), text.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(separator)
}

/// The local 11-digit form (01xxxxxxxxx) of a number that may carry the +20 prefix.
pub(crate) fn local_phone(phone: &str) -> String {
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    if digits.starts_with("20") && digits.len() == 12 {
        format!("0{}", &digits[2..])
    } else {
        digits
    }
}

/// An amount in major units for carriers' JSON: `round(minor / 100, 2)` as a float.
pub(crate) fn major(money: &crate::Money) -> serde_json::Value {
    crate::json::round2(money.minor as f64 / 100.0)
}

/// MD5 of a string, base64 (J&T's digests).
pub(crate) fn md5_base64(value: &str) -> String {
    use base64::Engine;
    use md5::{Digest, Md5};
    base64::engine::general_purpose::STANDARD.encode(Md5::digest(value.as_bytes()))
}

/// MD5 of a string, lower-case hex (cache keys, J&T's password cipher).
pub(crate) fn md5_hex(value: &str) -> String {
    use md5::{Digest, Md5};
    crate::json::hex(&Md5::digest(value.as_bytes()))
}

/// Strict base64 (whitespace tolerated), `None` when it isn't.
pub(crate) fn base64_decode(value: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let compact: String = value.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(compact.as_bytes())
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(compact.as_bytes()))
        .ok()
}

/// A day's time from epoch milliseconds.
pub(crate) fn from_millis(ms: i64) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::from_timestamp_millis(ms)
}

/// A date-time as carriers write it: RFC 3339, `Y-m-d H:i:s` (read as UTC) or a bare date.
pub(crate) fn parse_time(text: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
    let text = text.trim();
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some(time.with_timezone(&Utc));
    }
    for format in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
    ] {
        if let Ok(time) = NaiveDateTime::parse_from_str(text, format) {
            return Some(time.and_utc());
        }
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|time| time.and_utc())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_phones() {
        assert_eq!(local_phone("+201000000000"), "01000000000");
        assert_eq!(local_phone("01000000000"), "01000000000");
    }

    #[test]
    fn notes_join_only_what_is_there() {
        assert_eq!(noted("FRAGILE", "Vase", " — "), "FRAGILE — Vase");
        assert_eq!(noted("", "Vase", " — "), "Vase");
    }
}
