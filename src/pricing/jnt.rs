use serde_json::Value;

use super::{kilos, minor, percent_of, Card};
use crate::data::{Parcel, Quote};
use crate::json;
use crate::types::ShipmentKind;

/// J&T's contract: per zone (`same_city`, 1–4) a `first_kg` price plus `extra_kg` per extra kilogram,
/// partial kilograms rounded up; RTO, return pickup and exchange as a percent of that
/// (`rto_percent`, `return_percent`, `exchange_percent`); a postal fee (`postal_percent` of the
/// shipping); COD a fixed fee up to a threshold and a percent of the whole amount above it, refused
/// above `cod_max`; insurance a percent of the declared value up to `insurance_cover`; VAT on all of it.
#[derive(Clone, Debug, PartialEq)]
pub struct JntRateCard {
    pub(crate) card: Card,
}

impl JntRateCard {
    /// The card from its JSON (see [`crate::pricing`]).
    pub fn new(card: Value) -> Self {
        Self {
            card: Card::new(card),
        }
    }

    /// The zone ids this contract has, in order.
    pub fn zone_options() -> &'static [&'static str] {
        &["same_city", "1", "2", "3", "4"]
    }

    /// The zone the parcel falls in, `None` when not served.
    pub fn zone_for(&self, parcel: &Parcel) -> Option<String> {
        self.card.zone_for(parcel)
    }

    /// The parcel's price, line by line.
    pub fn quote(&self, parcel: &Parcel) -> Quote {
        let Some(zone) = self.zone_for(parcel) else {
            return Quote::unavailable("jnt", "not_served", None, None);
        };
        let cod = parcel.cash_on_delivery.minor;
        if cod > minor(self.card.fee("cod_max")) {
            return Quote::unavailable("jnt", "cod_over_limit", None, Some(zone));
        }
        let rate = self
            .card
            .value
            .get("rates")
            .and_then(|rates| rates.get(&zone));
        let first_kg = rate
            .filter(|rate| rate.is_object())
            .and_then(|rate| rate.get("first_kg"))
            .filter(|price| !price.is_null() && price.as_str() != Some(""));
        let (Some(rate), Some(first_kg)) = (rate, first_kg) else {
            return Quote::unavailable("jnt", "no_price", None, Some(zone));
        };

        let kilos = kilos(parcel.weight_grams).max(1);
        let base = minor(json::to_f64(Some(first_kg)))
            + (kilos - 1) * minor(json::to_f64(rate.get("extra_kg")));
        let shipping = percent_of(base, self.kind_percent(parcel.kind));

        let cod_fee = if cod <= 0 {
            0
        } else if cod <= minor(self.card.fee("cod_fixed_up_to")) {
            minor(self.card.fee("cod_fixed"))
        } else {
            percent_of(cod, self.card.fee("cod_percent"))
        };
        let insurance = if parcel.insure {
            percent_of(
                parcel
                    .declared_value
                    .minor
                    .min(minor(self.card.fee("insurance_cover"))),
                self.card.fee("insurance_percent"),
            )
        } else {
            0
        };
        let mut lines = vec![
            ("shipping", shipping),
            (
                "postal",
                percent_of(shipping, self.card.fee("postal_percent")),
            ),
            ("cod", cod_fee),
            ("insurance", insurance),
        ];
        let subtotal: i64 = lines.iter().map(|(_, m)| m).sum();
        lines.push(("vat", percent_of(subtotal, self.card.fee("vat_percent"))));

        Quote::priced(
            "jnt",
            lines,
            parcel.declared_value.currency.clone(),
            Some(zone),
            !parcel.weight_known,
            None,
        )
    }

    fn kind_percent(&self, kind: ShipmentKind) -> f64 {
        match kind {
            ShipmentKind::Forward => 100.0,
            ShipmentKind::Rto => self.card.fee("rto_percent"),
            ShipmentKind::ReturnPickup => self.card.fee("return_percent"),
            ShipmentKind::Exchange => self.card.fee("exchange_percent"),
        }
    }
}
