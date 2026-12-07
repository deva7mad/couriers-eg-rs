//! Picking the carrier: rule out who can't take it, rank the rest, fall back on failure, rest a
//! carrier that was down.

use std::sync::{Arc, Mutex};

use couriers_eg::{
    async_trait, cooldown_key, BookedShipment, CarrierError, Config, Couriers, ErrorCode,
    Governorate, Parcel, Quote, Result, ShipmentRequest, ShippingLabel, ShippingProvider, Strategy,
    TrackingStatus, TrackingUpdate, WebhookRequest,
};
use serde_json::json;

/// A carrier whose quote and booking outcome the test decides; it records what it was asked to book.
struct FakeCarrier {
    name: String,
    quotes: std::result::Result<Vec<Quote>, CarrierError>,
    booking_fails: Option<CarrierError>,
    booked: Mutex<Vec<ShipmentRequest>>,
}

fn priced(name: &str, total: i64, courier: Option<&str>) -> Quote {
    Quote::priced(
        name,
        vec![("shipping", total)],
        "EGP",
        Some("1".into()),
        false,
        courier.map(String::from),
    )
}

#[async_trait]
impl ShippingProvider for FakeCarrier {
    fn name(&self) -> &str {
        &self.name
    }

    async fn quote(&self, _parcel: &Parcel) -> Result<Vec<Quote>> {
        self.quotes.clone()
    }

    async fn create_shipment(&self, request: &ShipmentRequest) -> Result<BookedShipment> {
        self.booked.lock().unwrap().push(request.clone());
        match &self.booking_fails {
            Some(error) => Err(error.clone()),
            None => Ok(BookedShipment {
                tracking_number: format!("{}-1", self.name.to_uppercase()),
                ..Default::default()
            }),
        }
    }

    async fn get_label(
        &self,
        _tracking_number: &str,
        _external_id: Option<&str>,
    ) -> Result<ShippingLabel> {
        Ok(ShippingLabel::pdf(b"%PDF".to_vec()))
    }

    async fn track(
        &self,
        tracking_number: &str,
        _external_id: Option<&str>,
    ) -> Result<TrackingUpdate> {
        Ok(TrackingUpdate::new(
            tracking_number,
            "x",
            TrackingStatus::InTransit,
        ))
    }

    async fn cancel(&self, _tracking_number: &str, _external_id: Option<&str>) -> Result<()> {
        Ok(())
    }

    fn verify_webhook(&self, _request: &WebhookRequest) -> bool {
        false
    }

    fn parse_webhook(&self, _request: &WebhookRequest) -> Vec<TrackingUpdate> {
        Vec::new()
    }
}

fn fake(
    couriers: &Couriers,
    name: &str,
    quotes: std::result::Result<Vec<Quote>, CarrierError>,
    booking_fails: Option<CarrierError>,
) -> Arc<FakeCarrier> {
    let carrier = Arc::new(FakeCarrier {
        name: name.into(),
        quotes,
        booking_fails,
        booked: Mutex::new(Vec::new()),
    });
    let shared = Arc::clone(&carrier);
    couriers.extend(name, move |_| shared.clone() as Arc<dyn ShippingProvider>);
    carrier
}

fn parcel() -> Parcel {
    Parcel {
        governorate: Some(Governorate::Cairo),
        ..Default::default()
    }
}

fn request() -> ShipmentRequest {
    ShipmentRequest {
        reference: "ORD-1".into(),
        receiver_name: "Layla".into(),
        receiver_phone: "01000000000".into(),
        address_line: "12 Nile St".into(),
        city: "Cairo".into(),
        governorate: Some("cairo".into()),
        description: "Vase".into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn the_cheapest_priced_carrier_wins_and_unpriced_ones_come_after() {
    let couriers = Couriers::new(Config::default());
    fake(
        &couriers,
        "alpha",
        Ok(vec![priced("alpha", 9000, None)]),
        None,
    );
    fake(
        &couriers,
        "beta",
        Ok(vec![priced("beta", 7000, None)]),
        None,
    );
    fake(
        &couriers,
        "gamma",
        Err(CarrierError::not_implemented("gamma", "quote")),
        None,
    );

    let candidates = couriers
        .router()
        .using(["gamma", "alpha", "beta"])
        .candidates(&parcel())
        .await
        .unwrap();

    let keys: Vec<_> = candidates.iter().map(|c| c.key()).collect();
    assert_eq!(keys, ["beta", "alpha", "gamma"]);
}

#[tokio::test]
async fn a_carrier_that_does_not_serve_the_parcel_is_ruled_out_with_its_reason() {
    let couriers = Couriers::new(Config::default());
    fake(
        &couriers,
        "alpha",
        Ok(vec![Quote::unavailable("alpha", "not_served", None, None)]),
        None,
    );
    fake(
        &couriers,
        "beta",
        Ok(vec![priced("beta", 7000, None)]),
        None,
    );

    let candidates = couriers
        .router()
        .using(["alpha", "beta"])
        .candidates(&parcel())
        .await
        .unwrap();

    assert_eq!(
        (
            candidates[0].carrier.as_str(),
            candidates[1].skipped.as_deref()
        ),
        ("beta", Some("not_served"))
    );
}

#[tokio::test]
async fn priority_keeps_your_order() {
    let couriers = Couriers::new(Config::default());
    fake(
        &couriers,
        "alpha",
        Ok(vec![priced("alpha", 9000, None)]),
        None,
    );
    fake(
        &couriers,
        "beta",
        Ok(vec![priced("beta", 7000, None)]),
        None,
    );

    let chosen = couriers
        .router()
        .using(["alpha", "beta"])
        .strategy(Strategy::Priority)
        .choose(&parcel())
        .await
        .unwrap();

    assert_eq!(chosen.unwrap().carrier, "alpha");
}

#[tokio::test]
async fn your_own_score_and_filter_decide() {
    let couriers = Couriers::new(Config::default());
    fake(
        &couriers,
        "alpha",
        Ok(vec![priced("alpha", 9000, None)]),
        None,
    );
    fake(
        &couriers,
        "beta",
        Ok(vec![priced("beta", 7000, None)]),
        None,
    );
    fake(
        &couriers,
        "gamma",
        Ok(vec![priced("gamma", 5000, None)]),
        None,
    );

    let router = couriers
        .router()
        .using(["alpha", "beta", "gamma"])
        .only(|c, _| c.carrier != "gamma")
        .score(|c, _| Some(if c.carrier == "alpha" { 1.0 } else { 2.0 }));

    assert_eq!(
        router.choose(&parcel()).await.unwrap().unwrap().carrier,
        "alpha"
    );
    let candidates = router.candidates(&parcel()).await.unwrap();
    let gamma = candidates.iter().find(|c| c.carrier == "gamma").unwrap();
    assert_eq!(gamma.skipped.as_deref(), Some("rejected"));
}

#[tokio::test]
async fn an_aggregator_competes_per_courier_and_books_with_the_chosen_one() {
    let couriers = Couriers::new(Config::default());
    fake(
        &couriers,
        "alpha",
        Ok(vec![priced("alpha", 9000, None)]),
        None,
    );
    let agg = fake(
        &couriers,
        "agg",
        Ok(vec![
            priced("agg", 9500, Some("pdc")),
            priced("agg", 8000, Some("jnt")),
        ]),
        None,
    );

    let booking = couriers
        .router()
        .using(["alpha", "agg"])
        .book(&parcel(), &request())
        .await
        .unwrap();

    assert_eq!((booking.carrier(), booking.courier()), ("agg", Some("jnt")));
    assert_eq!(
        agg.booked.lock().unwrap()[0].courier.as_deref(),
        Some("jnt")
    );
}

#[tokio::test]
async fn a_failed_booking_falls_back_to_the_next_and_a_carrier_that_was_down_sits_out() {
    let couriers = Couriers::new(Config::default());
    fake(
        &couriers,
        "alpha",
        Ok(vec![priced("alpha", 7000, None)]),
        Some(CarrierError::down("alpha create: HTTP 503")),
    );
    fake(
        &couriers,
        "beta",
        Ok(vec![priced("beta", 9000, None)]),
        None,
    );

    let booking = couriers
        .router()
        .using(["alpha", "beta"])
        .book(&parcel(), &request())
        .await
        .unwrap();
    let next = couriers
        .router()
        .using(["alpha", "beta"])
        .candidates(&parcel())
        .await
        .unwrap();

    assert_eq!(booking.carrier(), "beta");
    let failed: Vec<_> = booking
        .failures
        .iter()
        .map(|(key, _)| key.as_str())
        .collect();
    assert_eq!(failed, ["alpha"]);
    assert_eq!(
        (next[0].carrier.as_str(), next[1].skipped.as_deref()),
        ("beta", Some("cooling_down"))
    );
}

#[tokio::test]
async fn when_every_usable_carrier_is_cooling_down_they_are_tried_anyway() {
    let couriers = Couriers::new(Config::default());
    fake(
        &couriers,
        "alpha",
        Ok(vec![priced("alpha", 7000, None)]),
        None,
    );
    couriers
        .cache()
        .put(
            &cooldown_key("alpha"),
            json!(true),
            Some(std::time::Duration::from_secs(60)),
        )
        .await;

    let booking = couriers
        .router()
        .using(["alpha"])
        .book(&parcel(), &request())
        .await
        .unwrap();

    assert_eq!(booking.booked.tracking_number, "ALPHA-1");
}

#[tokio::test]
async fn nobody_able_to_take_it_says_why_and_is_transient_when_an_outage_was_involved() {
    let couriers = Couriers::new(Config::default());
    fake(
        &couriers,
        "alpha",
        Ok(vec![Quote::unavailable("alpha", "over_weight", None, None)]),
        None,
    );
    fake(
        &couriers,
        "beta",
        Ok(vec![priced("beta", 9000, None)]),
        Some(CarrierError::down("beta create: timeout")),
    );

    let error = couriers
        .router()
        .using(["alpha", "beta"])
        .book(&parcel(), &request())
        .await
        .unwrap_err();

    assert_eq!(error.code, ErrorCode::NoCarrierAvailable);
    assert!(error.transient);
    assert!(error.message.contains("alpha: over_weight"), "{error}");
    assert!(
        error.message.contains("beta: beta create: timeout"),
        "{error}"
    );
    assert_eq!(error.no_carrier().unwrap().candidates.len(), 2);
}

#[tokio::test]
async fn without_named_carriers_it_routes_between_those_with_a_rate_card() {
    let couriers = Couriers::new(Config::default().rate_card("beta", json!({"type": "zone"})));
    fake(
        &couriers,
        "beta",
        Ok(vec![priced("beta", 9000, None)]),
        None,
    );

    let chosen = couriers.router().choose(&parcel()).await.unwrap();

    assert_eq!(chosen.unwrap().carrier, "beta");
}
