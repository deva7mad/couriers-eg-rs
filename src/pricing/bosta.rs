use serde_json::Value;

use super::{minor, percent_of, Card};
use crate::data::{Parcel, Quote};
use crate::json;

/// Bosta's contract: a flat price per zone (1–7) and kind up to `max_weight_kg`, plus the parcel's
/// size fee (`size_<size>`), COD (free up to `cod_free_up_to`, `cod_percent` of the amount above it),
/// insurance (`insurance_percent` of the declared value covered up to `insurance_cover`, clamped to
/// `insurance_min`…`insurance_max`), the allow-open-on-delivery `open_fee`, and VAT on all of it.
///
/// TODO(bosta): the contract gives no price above `max_weight_kg` (20 kg); such a parcel is not
/// priced (`over_weight`) until Bosta states one.
#[derive(Clone, Debug, PartialEq)]
pub struct BostaRateCard {
    pub(crate) card: Card,
}

impl BostaRateCard {
    /// The card from its JSON (see [`crate::pricing`]).
    pub fn new(card: Value) -> Self {
        Self {
            card: Card::new(card),
        }
    }

    /// The zone ids this contract has, in order.
    pub fn zone_options() -> &'static [&'static str] {
        &["1", "2", "3", "4", "5", "6", "7"]
    }

    /// The zone the parcel falls in, `None` when not served.
    pub fn zone_for(&self, parcel: &Parcel) -> Option<String> {
        self.card.zone_for(parcel)
    }

    /// The parcel's price, line by line.
    pub fn quote(&self, parcel: &Parcel) -> Quote {
        let Some(zone) = self.zone_for(parcel) else {
            return Quote::unavailable("bosta", "not_served", None, None);
        };
        if f64::from(parcel.weight_grams) > self.card.fee("max_weight_kg") * 1000.0 {
            return Quote::unavailable("bosta", "over_weight", None, Some(zone));
        }
        let Some(price) = self.card.rate(&[parcel.kind.as_str(), &zone]) else {
            return Quote::unavailable("bosta", "no_price", None, Some(zone));
        };

        let cod = (parcel.cash_on_delivery.minor - minor(self.card.fee("cod_free_up_to"))).max(0);
        let mut lines = vec![
            ("shipping", minor(json::to_f64(Some(price)))),
            (
                "size",
                minor(self.card.fee(&format!("size_{}", parcel.size.as_str()))),
            ),
            ("cod", percent_of(cod, self.card.fee("cod_percent"))),
            (
                "insurance",
                if parcel.insure {
                    self.insurance(parcel.declared_value.minor)
                } else {
                    0
                },
            ),
            (
                "open",
                if parcel.allow_open {
                    minor(self.card.fee("open_fee"))
                } else {
                    0
                },
            ),
        ];
        let subtotal: i64 = lines.iter().map(|(_, m)| m).sum();
        lines.push(("vat", percent_of(subtotal, self.card.fee("vat_percent"))));

        Quote::priced(
            "bosta",
            lines,
            parcel.declared_value.currency.clone(),
            Some(zone),
            !parcel.size_known || !parcel.weight_known,
            None,
        )
    }

    fn insurance(&self, declared: i64) -> i64 {
        let covered = declared.min(minor(self.card.fee("insurance_cover")));
        let fee = percent_of(covered, self.card.fee("insurance_percent"));
        fee.max(minor(self.card.fee("insurance_min")))
            .min(minor(self.card.fee("insurance_max")))
    }
}
