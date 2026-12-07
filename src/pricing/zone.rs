use serde_json::Value;

use super::{kilos, minor, percent_of, Card};
use crate::data::{Parcel, Quote};
use crate::json;

/// The common shape of an Egyptian courier contract, for any carrier (a config-only one too): a price
/// per zone covering the first `free_kg`, `extra_kg_fee` per extra kg, COD (`cod_fixed` and/or
/// `cod_percent` above `cod_free_up_to`), insurance (`insurance_percent` of the declared value,
/// optional `insurance_min`), an optional `max_weight_kg`, and VAT on all of it.
///
/// ```
/// use couriers_eg::pricing::ZoneRateCard;
/// use couriers_eg::{Governorate, Money, Parcel};
/// use serde_json::json;
///
/// let card = ZoneRateCard::new(json!({
///     "type": "zone",
///     "rates": {"1": 60, "2": 80},                 // or per kind: {"forward": {...}, "rto": {...}}
///     "fees": {"free_kg": 1, "extra_kg_fee": 5, "cod_fixed": 5, "cod_free_up_to": 1000, "cod_percent": 1, "vat_percent": 14},
///     "zones": {"cairo": "1", "damietta": "2", "north_sinai": ""},
///     "city_zones": [{"zone": "2", "names": ["Obour", "العبور"]}]
/// }), "acme");
///
/// let quote = card.quote(&Parcel {
///     governorate: Some(Governorate::Cairo),
///     weight_grams: 2500,
///     cash_on_delivery: Money::egp(150_000),
///     ..Default::default()
/// });
/// assert_eq!(quote.total().unwrap().minor, 9_120); // 60 + 10 extra kg + 10 COD + 14% VAT
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct ZoneRateCard {
    pub(crate) card: Card,
    carrier: String,
}

impl ZoneRateCard {
    /// The card from its JSON, pricing for `carrier`.
    pub fn new(card: Value, carrier: impl Into<String>) -> Self {
        Self {
            card: Card::new(card),
            carrier: carrier.into(),
        }
    }

    /// The zone the parcel falls in, `None` when not served.
    pub fn zone_for(&self, parcel: &Parcel) -> Option<String> {
        self.card.zone_for(parcel)
    }

    /// The parcel's price, line by line.
    pub fn quote(&self, parcel: &Parcel) -> Quote {
        let carrier = self.carrier.as_str();
        let Some(zone) = self.zone_for(parcel) else {
            return Quote::unavailable(carrier, "not_served", None, None);
        };
        let max_kg = self.card.fee("max_weight_kg");
        if max_kg > 0.0 && f64::from(parcel.weight_grams) > max_kg * 1000.0 {
            return Quote::unavailable(carrier, "over_weight", None, Some(zone));
        }
        let Some(price) = self.price_for(parcel, &zone) else {
            return Quote::unavailable(carrier, "no_price", None, Some(zone));
        };

        let free_kg = (self.card.fee("free_kg") as i64).max(1);
        let extra_kg = (kilos(parcel.weight_grams) - free_kg).max(0);
        let cod = parcel.cash_on_delivery.minor;
        let cod_above = (cod - minor(self.card.fee("cod_free_up_to"))).max(0);
        let insurance = if parcel.insure {
            percent_of(
                parcel.declared_value.minor,
                self.card.fee("insurance_percent"),
            )
        } else {
            0
        };
        let mut lines = vec![
            ("shipping", minor(price)),
            (
                "weight",
                minor(extra_kg as f64 * self.card.fee("extra_kg_fee")),
            ),
            (
                "cod",
                if cod > 0 {
                    minor(self.card.fee("cod_fixed"))
                        + percent_of(cod_above, self.card.fee("cod_percent"))
                } else {
                    0
                },
            ),
            (
                "insurance",
                if parcel.insure && insurance > 0 {
                    insurance.max(minor(self.card.fee("insurance_min")))
                } else {
                    0
                },
            ),
        ];
        let subtotal: i64 = lines.iter().map(|(_, m)| m).sum();
        lines.push(("vat", percent_of(subtotal, self.card.fee("vat_percent"))));

        Quote::priced(
            carrier,
            lines,
            parcel.declared_value.currency.clone(),
            Some(zone),
            !parcel.weight_known,
            None,
        )
    }

    fn price_for(&self, parcel: &Parcel, zone: &str) -> Option<f64> {
        let rates = self.card.value.get("rates")?.as_object()?;
        let by_kind = rates
            .values()
            .next()
            .is_some_and(|first| first.is_object() || first.is_array());
        let row = if by_kind {
            rates.get(parcel.kind.as_str())?
        } else if parcel.kind.as_str() == "forward" {
            self.card.value.get("rates")?
        } else {
            return None;
        };
        let price = row.get(zone)?;
        (!price.is_null() && price.as_str() != Some("")).then(|| json::to_f64(Some(price)))
    }
}
