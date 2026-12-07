//! English and Arabic labels for everything a person may read: carriers, couriers, statuses, sizes,
//! kinds, governorates, errors and quote reasons.

use serde::{Deserialize, Serialize};

/// The language a label is read in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    /// English.
    #[default]
    En,
    /// Arabic.
    Ar,
}

impl Locale {
    /// "en" or "ar".
    pub fn as_str(self) -> &'static str {
        match self {
            Locale::En => "en",
            Locale::Ar => "ar",
        }
    }

    /// `ar`, `ar-EG`, `ar_EG` read as Arabic; anything else is English.
    pub fn parse(tag: &str) -> Self {
        if tag.trim().to_lowercase().starts_with("ar") {
            Locale::Ar
        } else {
            Locale::En
        }
    }

    pub(crate) fn pick(self, en: &'static str, ar: &'static str) -> &'static str {
        match self {
            Locale::En => en,
            Locale::Ar => ar,
        }
    }
}

/// A carrier's name by its key, for every carrier the PHP package knows (the four this crate
/// ships plus the ones coming soon). `None` for a carrier you registered yourself.
///
/// ```
/// use couriers_eg::{carrier_label, Locale};
///
/// assert_eq!(carrier_label("bosta", Locale::Ar), Some("بوسطة"));
/// assert_eq!(carrier_label("acme", Locale::En), None);
/// ```
pub fn carrier_label(carrier: &str, locale: Locale) -> Option<&'static str> {
    let (en, ar) = match carrier {
        "bosta" => ("Bosta", "بوسطة"),
        "jnt" => ("J&T Express", "جي آند تي إكسبريس"),
        "mylerz" => ("Mylerz", "مايلرز"),
        "shipblu" => ("ShipBlu", "شيب بلو"),
        "turbo" => ("Turbo", "توربو"),
        "aramex" => ("Aramex", "أرامكس"),
        "sideup" => ("SideUp", "سايد أب"),
        "fincart" => ("Fincart", "فين كارت"),
        "khazenly" => ("Khazenly", "خزنلي"),
        "egypt_post" => ("Egypt Post", "البريد المصري"),
        "r2s" => ("R2S", "آر تو إس"),
        "speedaf" => ("Speedaf", "سبيداف"),
        "imile" => ("iMile", "آي مايل"),
        "naqel" => ("Naqel Express", "ناقل إكسبريس"),
        "smsa" => ("SMSA Express", "سمسا إكسبريس"),
        "ups" => ("UPS", "يو بي إس"),
        "fedex" => ("FedEx", "فيديكس"),
        "dhl" => ("DHL Express", "دي إتش إل إكسبريس"),
        _ => return None,
    };
    Some(locale.pick(en, ar))
}

/// A courier behind an aggregator (SideUp's `pdc`, `jnt`…), by its key.
pub fn courier_label(courier: &str, locale: Locale) -> Option<&'static str> {
    let (en, ar) = match courier {
        "pdc" => ("PDC", "PDC"),
        "jnt" => ("J&T", "جي آند تي"),
        "fedex" => ("FedEx", "فيديكس"),
        "aramex" => ("Aramex", "أرامكس"),
        "mylerz" => ("Mylerz", "مايلرز"),
        "smsa" => ("SMSA", "سمسا"),
        _ => return None,
    };
    Some(locale.pick(en, ar))
}

/// Why a quote is unavailable (`not_served`, `over_weight`, `no_price`, `price_failed`,
/// `cod_over_limit`), for a person to read.
pub fn quote_reason_label(reason: &str, locale: Locale) -> Option<&'static str> {
    let (en, ar) = match reason {
        "not_served" => ("Doesn’t deliver there", "لا توصّل إلى هناك"),
        "over_weight" => ("Too heavy for the contract", "أثقل مما يغطيه العقد"),
        "no_price" => ("No price list", "لا توجد قائمة أسعار"),
        "price_failed" => ("Couldn’t get a price", "تعذّر الحصول على السعر"),
        "cod_over_limit" => (
            "Cash to collect is above its limit",
            "المبلغ المطلوب تحصيله يتجاوز حدّها",
        ),
        _ => return None,
    };
    Some(locale.pick(en, ar))
}
