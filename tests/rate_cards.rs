//! The contracts' arithmetic, against the contract prices in fixtures/rate_cards.json (the PHP
//! package's RateCardTest, same numbers): every line in piastres, VAT on top, zones by governorate and by town.

mod common;

use common::{lines, rate_cards, ParcelSpec};
use couriers_eg::pricing::{BostaRateCard, JntRateCard, SideUpRateCard};
use couriers_eg::{Governorate, ParcelSize, ShipmentKind};

fn bosta() -> BostaRateCard {
    BostaRateCard::new(rate_cards()["bosta"].clone())
}

fn jnt() -> JntRateCard {
    JntRateCard::new(rate_cards()["jnt"].clone())
}

fn sideup() -> SideUpRateCard {
    SideUpRateCard::new(rate_cards()["sideup"].clone())
}

#[test]
fn bosta_prices_a_cairo_parcel_with_the_insurance_minimum_and_free_cod() {
    // zone 1: 60; COD 1,500 is at the free threshold; 0.5% of 600 is 3, raised to the 4 minimum; VAT 14% of 64
    let quote = bosta().quote(
        &ParcelSpec {
            cod: 150_000,
            declared: 60_000,
            ..ParcelSpec::new(Governorate::Cairo)
        }
        .build(),
    );

    assert_eq!(
        quote.lines,
        lines(&[("shipping", 6000), ("insurance", 400), ("vat", 896)])
    );
    assert_eq!(
        (quote.total().unwrap().minor, quote.zone.as_deref()),
        (7296, Some("1"))
    );
}

#[test]
fn bosta_adds_size_cod_above_threshold_capped_insurance_and_open_on_delivery() {
    // zone 5: 90; large +4; COD 1% of the 1,500 above 1,500 = 15; insurance 0.5% of 5,000 = 25, capped at 12; open 6; VAT 14% of 127
    let quote = bosta().quote(
        &ParcelSpec {
            size: ParcelSize::Large,
            cod: 300_000,
            declared: 500_000,
            allow_open: true,
            ..ParcelSpec::new(Governorate::Qena)
        }
        .build(),
    );

    assert_eq!(
        quote.lines,
        lines(&[
            ("shipping", 9000),
            ("size", 400),
            ("cod", 1500),
            ("insurance", 1200),
            ("open", 600),
            ("vat", 1778)
        ])
    );
    assert_eq!(quote.total().unwrap().minor, 14478);
}

#[test]
fn bosta_prices_a_return_kind_from_its_own_row() {
    let rto = bosta().quote(
        &ParcelSpec {
            insure: false,
            kind: ShipmentKind::Rto,
            ..ParcelSpec::new(Governorate::Damietta)
        }
        .build(),
    );
    let pickup = bosta().quote(
        &ParcelSpec {
            insure: false,
            kind: ShipmentKind::ReturnPickup,
            ..ParcelSpec::new(Governorate::Damietta)
        }
        .build(),
    );

    assert_eq!(
        (rto.line("shipping"), pickup.line("shipping")),
        (Some(6000), Some(8000))
    );
}

#[test]
fn bosta_finds_the_zone_by_town_before_governorate() {
    let cases: [(&str, Governorate, &str, Option<&str>); 6] = [
        (
            "a town priced apart from its governorate",
            Governorate::Qalyubia,
            "El Obour City",
            Some("2"),
        ),
        (
            "the same town typed in Arabic",
            Governorate::Qalyubia,
            "مدينة العبور",
            Some("2"),
        ),
        (
            "a name that only starts like a listed town",
            Governorate::Giza,
            "Badrashin",
            Some("1"),
        ),
        (
            "the North Coast inside Matrouh",
            Governorate::Matrouh,
            "الساحل الشمالي",
            Some("6"),
        ),
        (
            "Sharm El Sheikh in South Sinai",
            Governorate::SouthSinai,
            "Sharm El-Sheikh",
            Some("7"),
        ),
        (
            "the rest of South Sinai",
            Governorate::SouthSinai,
            "Dahab",
            None,
        ),
    ];
    for (case, governorate, town, zone) in cases {
        let parcel = ParcelSpec {
            localities: vec![town],
            ..ParcelSpec::new(governorate)
        }
        .build();
        assert_eq!(bosta().zone_for(&parcel).as_deref(), zone, "{case}");
    }
}

#[test]
fn bosta_does_not_price_what_it_does_not_serve_or_is_over_its_weight() {
    assert_eq!(
        bosta()
            .quote(&ParcelSpec::new(Governorate::NorthSinai).build())
            .reason
            .as_deref(),
        Some("not_served")
    );
    assert_eq!(
        bosta()
            .quote(
                &ParcelSpec {
                    grams: 20_001,
                    ..ParcelSpec::new(Governorate::Cairo)
                }
                .build()
            )
            .reason
            .as_deref(),
        Some("over_weight")
    );
}

#[test]
fn jnt_rounds_partial_kilos_up_and_adds_postal_cod_insurance_and_vat() {
    // zone 2, 2.3 kg → 3 kg: 65 + 2 × 6 = 77; postal 10% = 7.70; COD 400 ≤ 400 → 4; insurance 1% of 1,000 = 10; VAT 14% of 98.70
    let quote = jnt().quote(
        &ParcelSpec {
            grams: 2300,
            cod: 40_000,
            declared: 100_000,
            ..ParcelSpec::new(Governorate::Dakahlia)
        }
        .build(),
    );

    assert_eq!(
        quote.lines,
        lines(&[
            ("shipping", 7700),
            ("postal", 770),
            ("cod", 400),
            ("insurance", 1000),
            ("vat", 1382)
        ])
    );
    assert_eq!(quote.total().unwrap().minor, 11252);
}

#[test]
fn jnt_takes_one_percent_of_the_whole_cod_above_its_fixed_fee_threshold() {
    assert_eq!(
        jnt()
            .quote(
                &ParcelSpec {
                    cod: 100_000,
                    ..ParcelSpec::new(Governorate::Cairo)
                }
                .build()
            )
            .line("cod"),
        Some(1000)
    );
}

#[test]
fn jnt_insures_only_up_to_its_cover() {
    // 1% of the 25,000 it covers, not of 50,000
    assert_eq!(
        jnt()
            .quote(
                &ParcelSpec {
                    declared: 5_000_000,
                    ..ParcelSpec::new(Governorate::Cairo)
                }
                .build()
            )
            .line("insurance"),
        Some(25_000)
    );
}

#[test]
fn jnt_refuses_cash_above_its_limit() {
    assert_eq!(
        jnt()
            .quote(
                &ParcelSpec {
                    cod: 2_500_001,
                    ..ParcelSpec::new(Governorate::Cairo)
                }
                .build()
            )
            .reason
            .as_deref(),
        Some("cod_over_limit")
    );
}

#[test]
fn jnt_prices_the_pickup_town_as_same_city_and_an_exchange_at_190_percent() {
    let same_city = jnt().quote(
        &ParcelSpec {
            localities: vec!["طلخا"],
            insure: false,
            ..ParcelSpec::new(Governorate::Dakahlia)
        }
        .build(),
    );
    let exchange = jnt().quote(
        &ParcelSpec {
            insure: false,
            kind: ShipmentKind::Exchange,
            ..ParcelSpec::new(Governorate::Cairo)
        }
        .build(),
    );

    assert_eq!(
        (same_city.zone.as_deref(), same_city.line("shipping")),
        (Some("same_city"), Some(5000))
    );
    assert_eq!(exchange.line("shipping"), Some(10_450));
}

#[test]
fn a_price_from_a_default_weight_or_size_is_marked_as_an_estimate() {
    assert!(
        jnt()
            .quote(
                &ParcelSpec {
                    weight_known: false,
                    ..ParcelSpec::new(Governorate::Cairo)
                }
                .build()
            )
            .estimated
    );
    assert!(
        !jnt()
            .quote(&ParcelSpec::new(Governorate::Cairo).build())
            .estimated
    );
}

#[test]
fn sideup_prices_each_courier_with_vat_and_free_cod_under_its_threshold() {
    // Delta (Damietta), 1 kg, COD 1,000 (free for all): PDC 85, J&T 75, FedEx 78.50, Aramex 90, each +14% VAT; Mylerz and SMSA unlisted
    let quotes = sideup().quotes(
        &ParcelSpec {
            cod: 100_000,
            ..ParcelSpec::new(Governorate::Damietta)
        }
        .build(),
    );

    let couriers: Vec<_> = quotes
        .iter()
        .map(|q| q.courier.as_deref().unwrap())
        .collect();
    assert_eq!(
        couriers,
        ["pdc", "jnt", "fedex", "aramex", "mylerz", "smsa"]
    );
    let totals: Vec<_> = quotes.iter().map(|q| q.total().map(|t| t.minor)).collect();
    assert_eq!(
        totals,
        [Some(9690), Some(8550), Some(8949), Some(10_260), None, None]
    );
    assert_eq!(quotes[0].lines, lines(&[("shipping", 8500), ("vat", 1190)]));
    assert_eq!(
        (quotes[0].zone.as_deref(), quotes[4].reason.as_deref()),
        (Some("delta"), Some("no_price"))
    );
}

#[test]
fn sideup_charges_one_percent_cod_and_extra_kilos_past_two() {
    // Cairo, 3.2 kg = 4 kg: 2 extra kg (J&T 8 each, Aramex 12 each); COD 3,000: 1% = 30
    let quotes = sideup().quotes(
        &ParcelSpec {
            grams: 3200,
            cod: 300_000,
            ..ParcelSpec::new(Governorate::Cairo)
        }
        .build(),
    );

    assert_eq!(
        quotes[1].lines,
        lines(&[("shipping", 9100), ("cod", 3000), ("vat", 1694)])
    );
    assert_eq!(
        quotes[3].lines,
        lines(&[("shipping", 11_400), ("cod", 3000), ("vat", 2016)])
    );
}

#[test]
fn sideup_fedex_charges_cod_earlier_and_takes_its_minimum() {
    // COD 1,100: above FedEx's 1,000, 1% is 11, raised to its 12 minimum; the others still free up to 1,500
    let quotes = sideup().quotes(
        &ParcelSpec {
            cod: 110_000,
            ..ParcelSpec::new(Governorate::Cairo)
        }
        .build(),
    );

    assert_eq!(
        (quotes[2].line("cod"), quotes[1].line("cod").unwrap_or(0)),
        (Some(1200), 0)
    );
}

#[test]
fn sideup_prices_an_outer_cairo_town_as_delta_and_does_not_serve_north_sinai() {
    let outer = sideup().quote(
        &ParcelSpec {
            localities: vec!["كرداسة"],
            ..ParcelSpec::new(Governorate::Giza)
        }
        .build(),
    );
    let sinai = sideup().quote(&ParcelSpec::new(Governorate::NorthSinai).build());

    assert_eq!(
        (outer.zone.as_deref(), sinai.reason.as_deref()),
        (Some("delta"), Some("not_served"))
    );
}

#[test]
fn sideup_states_no_price_for_a_return() {
    let quote = sideup().quote(
        &ParcelSpec {
            kind: ShipmentKind::ReturnPickup,
            ..ParcelSpec::new(Governorate::Cairo)
        }
        .build(),
    );

    assert_eq!(
        (quote.available, quote.reason.as_deref()),
        (false, Some("no_price"))
    );
}
