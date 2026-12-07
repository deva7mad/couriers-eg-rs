use serde_json::Value;

use super::{kilos, minor, percent_of, Card};
use crate::data::{Parcel, Quote};
use crate::json;
use crate::types::{Carrier, ShipmentKind};

/// SideUp's price list (portal → Pricing & Rates, the merchant's tier): one row per courier, one price
/// per SideUp zone, VAT on top. COD is free up to `cod_free_up_to` and `cod_percent` of the whole
/// amount above it (FedEx: `fedex_cod_free_up_to` and a `fedex_cod_min`); the first `free_kg` are free,
/// then `extra_kg_fee` per kg (Aramex: `aramex_extra_kg_fee`). A courier the list doesn't price is
/// unavailable, and so is any kind other than a forward delivery: the list states no return prices.
#[derive(Clone, Debug, PartialEq)]
pub struct SideUpRateCard {
    pub(crate) card: Card,
}

impl SideUpRateCard {
    /// The card from its JSON (see [`crate::pricing`]).
    pub fn new(card: Value) -> Self {
        Self {
            card: Card::new(card),
        }
    }

    /// The price list's columns, in its order.
    pub fn zone_options() -> &'static [&'static str] {
        &[
            "cairo_giza",
            "alexandria",
            "canal",
            "delta",
            "central",
            "upper",
            "borders",
            "red_sea",
        ]
    }

    /// The zone the parcel falls in, `None` when not served.
    pub fn zone_for(&self, parcel: &Parcel) -> Option<String> {
        self.card.zone_for(parcel)
    }

    /// The cheapest courier: what a single price for SideUp means.
    pub fn quote(&self, parcel: &Parcel) -> Quote {
        let quotes = self.quotes(parcel);
        quotes
            .iter()
            .filter(|quote| quote.available)
            .min_by_key(|quote| quote.total().map_or(i64::MAX, |total| total.minor))
            .cloned()
            .unwrap_or_else(|| quotes[0].clone())
    }

    /// One quote per courier SideUp books ([`Carrier::couriers`]), in that order.
    pub fn quotes(&self, parcel: &Parcel) -> Vec<Quote> {
        Carrier::SideUp
            .couriers()
            .iter()
            .map(|courier| self.quote_for(courier, parcel))
            .collect()
    }

    fn quote_for(&self, courier: &str, parcel: &Parcel) -> Quote {
        let courier_key = Some(courier.to_string());
        let Some(zone) = self.zone_for(parcel) else {
            return Quote::unavailable("sideup", "not_served", courier_key, None);
        };
        let price = self.card.rate(&[courier, &zone]);
        let Some(price) = price.filter(|_| parcel.kind == ShipmentKind::Forward) else {
            return Quote::unavailable("sideup", "no_price", courier_key, Some(zone));
        };

        let kilos = kilos(parcel.weight_grams).max(1);
        let extra_kg = if courier == "aramex" {
            self.card.fee("aramex_extra_kg_fee")
        } else {
            self.card.fee("extra_kg_fee")
        };
        let free_kg = self.card.fee("free_kg") as i64;
        let mut lines = vec![
            (
                "shipping",
                minor(json::to_f64(Some(price))) + (kilos - free_kg).max(0) * minor(extra_kg),
            ),
            ("cod", self.cod_fee(courier, parcel.cash_on_delivery.minor)),
        ];
        let subtotal: i64 = lines.iter().map(|(_, m)| m).sum();
        lines.push(("vat", percent_of(subtotal, self.card.fee("vat_percent"))));

        Quote::priced(
            "sideup",
            lines,
            parcel.declared_value.currency.clone(),
            Some(zone),
            !parcel.weight_known,
            courier_key,
        )
    }

    fn cod_fee(&self, courier: &str, cod: i64) -> i64 {
        let fedex = courier == "fedex";
        let free_up_to = self.card.fee(if fedex {
            "fedex_cod_free_up_to"
        } else {
            "cod_free_up_to"
        });
        if cod <= minor(free_up_to) {
            return 0;
        }
        let fee = percent_of(cod, self.card.fee("cod_percent"));
        if fedex {
            fee.max(minor(self.card.fee("fedex_cod_min")))
        } else {
            fee
        }
    }
}
