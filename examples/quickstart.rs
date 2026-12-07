//! The README's samples, compiled and run: `cargo run --example quickstart`.
//!
//! Everything here runs offline (rate cards, routing ranks, status learning, a webhook) except the
//! Bosta booking, which runs only when `BOSTA_SANDBOX_API_KEY` is set (Bosta's staging API).
//!
//! The README copies the regions between `--8<--` markers; they keep their hand layout
//! (`#[rustfmt::skip]`) so the README reads the same as the code.

use std::sync::Arc;

use couriers_eg::quote_reason_label;
use couriers_eg::{
    async_trait, BookedShipment, CarrierCall, CarrierContext, CarrierError, CarrierSettings,
    Config, Couriers, Environment, Governorate, Locale, Money, Parcel, ParcelSize, Quote, Result,
    Settings, ShipmentRequest, ShippingLabel, ShippingProvider, Strategy, TrackingStatus,
    TrackingUpdate, WebhookRequest,
};
use serde_json::json;

#[tokio::main]
async fn main() -> Result<()> {
    let couriers = Couriers::new(config());

    rate_cards(&couriers).await?;
    routing(&couriers).await?;
    status_learning(&couriers);
    webhooks(&couriers);
    extending();
    translations();
    if std::env::var("BOSTA_SANDBOX_API_KEY").is_ok() {
        book_with_bosta().await?;
    } else {
        println!("Set BOSTA_SANDBOX_API_KEY to book a parcel in Bosta's staging API.");
    }
    Ok(())
}

/// Your settings: `Config::from_env()` reads BOSTA_MODE, BOSTA_SANDBOX_API_KEY… like the PHP config.
#[rustfmt::skip]
fn config() -> Config {
    // --8<-- [start:config-only]
    let acme = json!({
        "driver": "config",
        "mode": "sandbox",
        "sandbox": {"base_url": "https://sandbox.acme.eg/api"},
        "production": {"base_url": "https://api.acme.eg/api"},
        "auth": {"type": "bearer", "token": "acme-token"},   // none | bearer | header | basic | query
        "endpoints": {
            "create": {
                "method": "POST", "path": "orders",
                "body": {
                    "ref": "{reference}", "name": "{receiverName}", "phone": "{receiverPhone}",
                    "address": "{addressLine}, {area}, {city}", "cod": "{cashOnDelivery}",
                    "pickup_phone": "{sender.phone}"
                },
                "tracking_number": "data.awb", "external_id": "data.id"   // dot paths into the answer
            },
            "label":  {"method": "GET", "path": "orders/{externalId}/label", "type": "pdf"},   // pdf | url | base64
            "track":  {"method": "GET", "path": "track/{trackingNumber}", "status": "data.status", "occurred_at": "data.at"},
            "cancel": {"method": "POST", "path": "orders/{externalId}/cancel"}
        },
        "statuses": {"NEW": "created", "With Courier": "picked_up", "DELIVERED": "delivered"},
        "webhook": {
            "secret": "acme-webhook-secret", "header": "X-Signature",
            "scheme": "hmac_sha256",   // secret | hmac_sha256 | hmac_sha256_base64
            "items": "events", "tracking_number": "awb", "status": "state", "event_id": "id"
        }
    });
    let config = Config::default().carrier("acme", acme);
    // --8<-- [end:config-only]

    // --8<-- [start:rate-card]
    let card = json!({
        "type": "zone",
        "rates": {"1": 60, "2": 80},      // or per kind: {"forward": {...}, "rto": {...}}
        "fees": {"free_kg": 1, "extra_kg_fee": 5, "cod_fixed": 5, "cod_free_up_to": 1000,
                 "cod_percent": 1, "insurance_percent": 1, "vat_percent": 14},
        "zones": {"cairo": "1", "giza": "1", "damietta": "2", "north_sinai": ""},   // "" = not served
        "city_zones": [{"zone": "2", "names": ["Obour", "العبور"]}]                  // towns priced apart
    });
    let config = config.rate_card("acme", card);
    // --8<-- [end:rate-card]

    config.set("carriers.bosta.webhook_secret", "bosta-webhook-secret")
}

#[rustfmt::skip]
async fn rate_cards(couriers: &Couriers) -> Result<()> {
    // --8<-- [start:quote]
    let quote = couriers.carrier("acme")?.quote(&Parcel {
        governorate: Some(Governorate::Qalyubia),
        localities: vec!["مدينة العبور".into()],
        weight_grams: 1500, weight_known: true,
        size: ParcelSize::Medium, size_known: true,
        declared_value: Money::egp(40_000),
        cash_on_delivery: Money::egp(47_500),
        insure: true,
        ..Default::default()
    }).await?.remove(0);

    let total = quote.total().unwrap().format(Locale::En);   // "EGP 107.16"
    let lines = &quote.lines;   // [("shipping", 8000), ("weight", 500), ("cod", 500), ("insurance", 400), ("vat", 1316)] (piastres)
    // --8<-- [end:quote]

    assert_eq!(total, "EGP 107.16");
    assert_eq!(lines.len(), 5);
    println!("acme quote: {} {:?}", quote.total().unwrap(), quote.lines);
    Ok(())
}

#[rustfmt::skip]
async fn routing(couriers: &Couriers) -> Result<()> {
    let parcel = Parcel {
        governorate: Some(Governorate::Cairo),
        cash_on_delivery: Money::egp(47_500),
        ..Default::default()
    };

    // --8<-- [start:router-options]
    use couriers_eg::Candidate;

    // no carrier without COD for cash on delivery; show the ranking on an admin screen without booking
    let ranking = couriers.router().using(["acme", "bosta"])
        .only(|c: &Candidate, p: &Parcel| !(c.carrier == "bosta" && p.cash_on_delivery.minor > 0))
        .candidates(&parcel).await?;

    // prefer Bosta unless another carrier is at least EGP 15 cheaper
    let router = couriers.router().using(["acme", "bosta"])
        .score(|c, _| c.total_minor().map(|total| (total + if c.carrier == "bosta" { 0 } else { 1500 }) as f64));
    // --8<-- [end:router-options]

    let _ = router.strategy(Strategy::Priority);
    for candidate in ranking {
        println!("candidate {}: {:?} {:?}", candidate.key(), candidate.total_minor(), candidate.skipped);
    }
    Ok(())
}

#[rustfmt::skip]
async fn book_with_bosta() -> Result<()> {
    // --8<-- [start:book]
    use couriers_eg::{Config, Couriers, Money, ShipmentRequest};

    let couriers = Couriers::new(Config::from_env());
    let bosta = couriers.carrier("bosta")?;

    let booked = bosta.create_shipment(&ShipmentRequest {
        reference: "ORD-1001".into(),
        receiver_name: "Layla Hassan".into(),
        receiver_phone: "01012345678".into(),
        address_line: "12 Nile St".into(),
        building: Some("4".into()), floor: Some("2".into()), apartment: Some("8".into()),
        area: Some("Zamalek".into()),
        city: "Cairo".into(),
        governorate: Some("cairo".into()),
        description: "2 × Vase".into(),
        pieces: 1,
        cash_on_delivery: Money::egp(47_500),   // EGP 475.00: money is always in piastres
        declared_value: Money::egp(40_000),
        fragile: true,
        waybill_note: "FRAGILE - HANDLE WITH CARE".into(),
        ..Default::default()
    }).await?;

    let label  = bosta.get_label(&booked.tracking_number, booked.external_id.as_deref()).await?;   // PDF bytes or a link
    let update = bosta.track(&booked.tracking_number, booked.external_id.as_deref()).await?;      // .status is a TrackingStatus
    bosta.cancel(&booked.tracking_number, booked.external_id.as_deref()).await?;
    // --8<-- [end:book]

    println!("booked {} ({} label bytes), now {}", booked.tracking_number, label.contents.map_or(0, |c| c.len()), update.status);
    Ok(())
}

#[allow(dead_code)]
#[rustfmt::skip]
async fn retry_or_report(couriers: &Couriers, request: &ShipmentRequest) {
    let bosta = couriers.carrier("bosta").unwrap();
    // --8<-- [start:errors]
    match bosta.create_shipment(request).await {
        Ok(booked) => println!("booked {}", booked.tracking_number),
        Err(e) if e.transient => println!("retry later: {e}"),         // down, timed out, rate-limited
        Err(e) => println!("{} ({e})", e.label(Locale::Ar)),           // an admin-ready message
    }
    // --8<-- [end:errors]
}

#[allow(dead_code)]
#[rustfmt::skip]
async fn route_and_book(couriers: &Couriers, parcel: &Parcel, request: &ShipmentRequest) -> Result<()> {
    // --8<-- [start:router]
    let booking = couriers.router().using(["bosta", "sideup", "jnt"]).book(parcel, request).await?;

    let carrier = booking.carrier();     // "sideup"
    let courier = booking.courier();     // Some("pdc"): aggregators compete courier by courier
    let booked = &booking.booked;        // the BookedShipment
    let failures = &booking.failures;    // who failed before it, and why
    // --8<-- [end:router]

    println!("{carrier} {courier:?} {} after {} failures", booked.tracking_number, failures.len());
    Ok(())
}

#[rustfmt::skip]
fn status_learning(couriers: &Couriers) {
    let learner = couriers.learner();
    learner.map("acme", "rto_in_progress", None, Some("Returning to shipper after 3 failed attempts"));
    learner.map("acme", "lost in hub", None, None);

    // --8<-- [start:learning]
    couriers.learner().on_unknown(|seen| eprintln!("new {} status {:?}: {:?}", seen.carrier, seen.code, seen.suggestion));

    print!("{}", couriers.learner().report(None));   // the table and the overrides to paste
    // --8<-- [end:learning]
}

#[rustfmt::skip]
fn webhooks(couriers: &Couriers) {
    let push = json!({"_id": "d1", "trackingNumber": "7234", "state": 45, "timeStamp": 1_765_000_000_000_u64});
    let push = WebhookRequest::json(&push, [("Authorization", "bosta-webhook-secret")]);
    let (headers, body) = (push.headers, push.body);

    // --8<-- [start:webhook]
    // in your POST /webhooks/couriers/{carrier} route, whatever the framework:
    let request = WebhookRequest::new("POST", headers, body);   // method, headers, raw body

    let response = couriers.handle_webhook("bosta", &request, |event| {
        // event.carrier, event.update.tracking_number, .status, .occurred_at
        // carriers retry pushes: apply each event.update.event_key once
        println!("{} {} is {}", event.carrier, event.update.tracking_number, event.update.status);
    });
    // answer with response.status (200, 401, 404) and response.body (JSON)
    // --8<-- [end:webhook]

    assert_eq!(response.status, 200);
}

#[rustfmt::skip]
fn extending() {
    // --8<-- [start:extend]
    let couriers = Couriers::builder(Config::from_env())
        .settings(MySettings)                                  // credentials from your database
        .logger(|call: &CarrierCall| println!("{}", serde_json::to_string(call).unwrap()))   // already scrubbed
        .build();

    couriers.extend("acme", |ctx| Arc::new(AcmeProvider { ctx }) as Arc<dyn ShippingProvider>);

    // tie every log entry of one booking to your record
    let tagged = couriers.with_reference("shipment-42");
    // --8<-- [end:extend]

    assert!(tagged.supports("acme"));
}

#[rustfmt::skip]
fn translations() {
    let error = CarrierError::refused("bosta create: Invalid phone");
    // --8<-- [start:translations]
    TrackingStatus::Delivered.label(Locale::Ar);        // "تم التسليم"
    Governorate::Qalyubia.label(Locale::Ar);            // "القليوبية"
    error.label(Locale::Ar);                            // "رفضت شركة الشحن الحجز."
    quote_reason_label("not_served", Locale::En);       // Some("Doesn’t deliver there")
    // --8<-- [end:translations]

    assert_eq!(error.label(Locale::Ar), "رفضت شركة الشحن الحجز.");
}

// --8<-- [start:settings]
struct MySettings;

impl CarrierSettings for MySettings {
    fn settings(&self, carrier: &str) -> Settings {
        // read an encrypted row edited from your admin page
        Settings::new(
            json!({"base_url": "https://app.bosta.co/api/v2", "api_key": format!("{carrier}-key")}),
        )
    }

    fn environment(&self, _carrier: &str) -> Environment {
        Environment::Sandbox
    }

    fn books_by_hand(&self, _carrier: &str) -> bool {
        false
    }

    fn carriers(&self) -> Vec<String> {
        vec!["bosta".into()]
    }
}
// --8<-- [end:settings]

// --8<-- [start:provider]
struct AcmeProvider {
    ctx: CarrierContext, // settings, the logging HTTP client, the status learner, the cache
}

#[rustfmt::skip]
#[async_trait]
impl ShippingProvider for AcmeProvider {
    fn name(&self) -> &str {
        &self.ctx.name
    }

    async fn quote(&self, parcel: &Parcel) -> Result<Vec<Quote>> {
        self.ctx.quote_from_rate_card(parcel)
    }

    async fn create_shipment(&self, _request: &ShipmentRequest) -> Result<BookedShipment> {
        Err(CarrierError::not_implemented(&self.ctx.name, "createShipment"))
    }

    async fn get_label(&self, _tracking: &str, _external_id: Option<&str>) -> Result<ShippingLabel> {
        Err(CarrierError::not_implemented(&self.ctx.name, "getLabel"))
    }

    async fn track(&self, tracking: &str, _external_id: Option<&str>) -> Result<TrackingUpdate> {
        let status = self.ctx.map_status("NEW", &[("NEW", TrackingStatus::Created)], None);
        Ok(TrackingUpdate::new(tracking, "NEW", status))
    }

    async fn cancel(&self, _tracking: &str, _external_id: Option<&str>) -> Result<()> {
        Ok(())
    }

    fn verify_webhook(&self, _request: &WebhookRequest) -> bool {
        false
    }

    fn parse_webhook(&self, _request: &WebhookRequest) -> Vec<TrackingUpdate> {
        Vec::new()
    }
}
// --8<-- [end:provider]
