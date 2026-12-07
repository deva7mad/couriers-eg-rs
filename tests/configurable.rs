//! A courier described in config alone: templates in, dot paths out, its own status words and webhook.

use couriers_eg::{
    Config, Couriers, ErrorCode, Governorate, Money, Parcel, ShipmentRequest, TrackingStatus,
    WebhookRequest,
};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn acme(sandbox: &str) -> Config {
    Config::default()
        .carrier("acme", json!({
            "driver": "config",
            "mode": "production",
            "sandbox": {"base_url": sandbox},
            "production": {"base_url": "https://api.acme.test/api"},
            "auth": {"type": "header", "name": "X-Api-Key", "value": "acme-key"},
            "endpoints": {
                "create": {"method": "POST", "path": "orders", "body": {
                    "ref": "{reference}", "name": "{receiverName}", "address": "{addressLine}, {city}",
                    "cod": "{cashOnDelivery}", "pickup": {"phone": "{sender.phone}"}, "floor": "{floor}",
                }, "tracking_number": "data.awb", "external_id": "data.id"},
                "label": {"method": "GET", "path": "orders/{externalId}/label", "type": "url", "url": "data.url"},
                "track": {"method": "GET", "path": "track/{trackingNumber}", "status": "data.status", "note": "data.text", "occurred_at": "data.at"},
            },
            "statuses": {"DELIVERED": "delivered", "With Courier": "picked_up"},
            "webhook": {"secret": "hook-secret", "header": "X-Signature", "scheme": "hmac_sha256", "items": "events",
                "tracking_number": "awb", "status": "state", "event_id": "id"},
        }))
        .set("sender.phone", "01099999999")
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
        cash_on_delivery: Money::egp(47_500),
        declared_value: Money::egp(40_000),
        ..Default::default()
    }
}

async fn answer(server: &MockServer, verb: &str, url_path: &str, status: u16, body: Value) {
    Mock::given(method(verb))
        .and(path(url_path))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
}

#[tokio::test]
async fn it_is_built_from_config_and_calls_its_sandbox_outside_production() {
    let couriers = Couriers::new(acme("https://sandbox.acme.test/api"));

    assert_eq!(couriers.carrier("acme").unwrap().name(), "acme");
    assert!(couriers.supports("acme"));
    assert!(couriers.names().contains(&"acme".to_string()));
    assert_eq!(couriers.environment("acme").as_str(), "sandbox");
}

#[tokio::test]
async fn a_booking_fills_the_templates_and_reads_the_answer() {
    let server = MockServer::start().await;
    answer(
        &server,
        "POST",
        "/api/orders",
        200,
        json!({"data": {"awb": "AC123", "id": 77}}),
    )
    .await;

    let booked = Couriers::new(acme(&format!("{}/api", server.uri())))
        .carrier("acme")
        .unwrap()
        .create_shipment(&request())
        .await
        .unwrap();

    assert_eq!(
        (
            booked.tracking_number.as_str(),
            booked.external_id.as_deref()
        ),
        ("AC123", Some("77"))
    );
    let sent = &server.received_requests().await.unwrap()[0];
    assert_eq!(sent.headers.get("X-Api-Key").unwrap(), "acme-key");
    let body: Value = serde_json::from_slice(&sent.body).unwrap();
    assert_eq!(
        body,
        json!({"ref": "ORD-1", "name": "Layla", "address": "12 Nile St, Cairo", "cod": 475.0, "pickup": {"phone": "01099999999"}})
    );
}

#[tokio::test]
async fn tracking_maps_its_words_case_insensitively_and_learns_unknown_ones() {
    let server = MockServer::start().await;
    answer(
        &server,
        "GET",
        "/api/track/AC1",
        200,
        json!({"data": {"status": "with courier", "at": "2026-12-07T10:00:00Z"}}),
    )
    .await;
    answer(
        &server,
        "GET",
        "/api/track/AC2",
        200,
        json!({"data": {"status": "RTO_IN_PROGRESS", "text": "Returning to shipper"}}),
    )
    .await;
    let couriers = Couriers::new(acme(&format!("{}/api", server.uri())));
    let acme = couriers.carrier("acme").unwrap();

    let known = acme.track("AC1", None).await.unwrap();
    let unknown = acme.track("AC2", None).await.unwrap();

    assert_eq!(known.status, TrackingStatus::PickedUp);
    assert_eq!(
        known.occurred_at.unwrap().date_naive().to_string(),
        "2026-12-07"
    );
    assert_eq!(unknown.status, TrackingStatus::Unknown);
    assert_eq!(
        couriers.learner().unknown(Some("acme"))[0].suggestion,
        Some(TrackingStatus::Returning)
    );
}

#[tokio::test]
async fn a_label_link_and_a_missing_operation() {
    let server = MockServer::start().await;
    answer(
        &server,
        "GET",
        "/api/orders/77/label",
        200,
        json!({"data": {"url": "https://acme.test/l/77.pdf"}}),
    )
    .await;
    let acme = Couriers::new(acme(&format!("{}/api", server.uri())))
        .carrier("acme")
        .unwrap();

    let label = acme.get_label("AC123", Some("77")).await.unwrap();
    let missing = acme.cancel("AC123", Some("77")).await.unwrap_err();

    assert_eq!(label.url.as_deref(), Some("https://acme.test/l/77.pdf"));
    assert_eq!(missing.code, ErrorCode::CarrierNotImplemented);
    assert_eq!(
        missing.message,
        "acme: cancel is not implemented (see the adapter's TODO)"
    );
}

#[tokio::test]
async fn a_refusal_carries_the_couriers_message() {
    let server = MockServer::start().await;
    answer(
        &server,
        "POST",
        "/api/orders",
        422,
        json!({"message": "Invalid phone"}),
    )
    .await;

    let error = Couriers::new(acme(&format!("{}/api", server.uri())))
        .carrier("acme")
        .unwrap()
        .create_shipment(&request())
        .await
        .unwrap_err();

    assert_eq!(error.message, "acme create: Invalid phone");
}

#[test]
fn its_signed_webhook_reaches_the_app_and_a_bad_signature_is_refused() {
    let couriers = Couriers::new(acme("https://sandbox.acme.test/api"));
    let body = json!({"events": [{"id": "e1", "awb": "AC123", "state": "DELIVERED"}, {"id": "e2", "awb": "AC124", "state": "With Courier"}]}).to_string();
    let signature = {
        let mut mac = Hmac::<Sha256>::new_from_slice(b"hook-secret").unwrap();
        mac.update(body.as_bytes());
        mac.finalize()
            .into_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let send = |signature: &str| {
        WebhookRequest::new(
            "POST",
            [
                ("Content-Type", "application/json"),
                ("X-Signature", signature),
            ],
            body.clone().into_bytes(),
        )
    };

    let mut updates = Vec::new();
    let ok = couriers.handle_webhook("acme", &send(&signature), |event| {
        updates.push(event.update)
    });
    let forged =
        couriers.handle_webhook("acme", &send("forged"), |event| updates.push(event.update));

    assert_eq!((ok.status, forged.status), (200, 401));
    assert_eq!(updates.len(), 2);
    assert_eq!(
        (updates[0].event_key.as_deref(), updates[0].status),
        (Some("e1"), TrackingStatus::Delivered)
    );
}

#[tokio::test]
async fn a_zone_rate_card_prices_any_carrier() {
    let couriers = Couriers::new(acme("https://sandbox.acme.test/api").rate_card("acme", json!({
        "type": "zone",
        "rates": {"1": 60, "2": 80},
        "fees": {"free_kg": 1, "extra_kg_fee": 5, "cod_fixed": 5, "cod_free_up_to": 1000, "cod_percent": 1, "vat_percent": 14},
        "zones": {"cairo": "1", "damietta": "2", "north_sinai": ""},
        "city_zones": [{"zone": "2", "names": ["Obour", "العبور"]}],
    })));
    let acme = couriers.carrier("acme").unwrap();
    let parcel = |governorate, towns: &[&str]| Parcel {
        governorate: Some(governorate),
        localities: towns.iter().map(|t| t.to_string()).collect(),
        weight_grams: 2500,
        cash_on_delivery: Money::egp(150_000),
        ..Default::default()
    };

    // zone 1: 60; 2.5 kg = 3 kg, 2 above the free one: 10; COD 5 + 1% of the 500 above 1,000 = 10; VAT 14% of 80
    let cairo = acme
        .quote(&parcel(Governorate::Cairo, &[]))
        .await
        .unwrap()
        .remove(0);
    let obour = acme
        .quote(&parcel(Governorate::Qalyubia, &["العبور"]))
        .await
        .unwrap()
        .remove(0);
    let sinai = acme
        .quote(&parcel(Governorate::NorthSinai, &[]))
        .await
        .unwrap()
        .remove(0);

    let expected: Vec<(String, i64)> = [
        ("shipping", 6000),
        ("weight", 1000),
        ("cod", 1000),
        ("vat", 1120),
    ]
    .iter()
    .map(|(n, m)| (n.to_string(), *m))
    .collect();
    assert_eq!(cairo.lines, expected);
    assert_eq!(
        (obour.zone.as_deref(), sinai.reason.as_deref()),
        (Some("2"), Some("not_served"))
    );
}
