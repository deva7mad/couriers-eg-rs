//! SideUp's Merchant API as the adapter speaks it: SideUp's own area id for the shopper's town (or the
//! governorate's own area), the waybill note and the cash to collect, the courier by SideUp's name,
//! its validation messages back to the admin, tracking by the order's id, cancelling.

use std::sync::Arc;

use couriers_eg::{
    Config, Couriers, ErrorCode, Money, ShipmentRequest, ShippingProvider, TrackingStatus,
};
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const API: &str = "/api/merchants";

fn sideup(server: &MockServer) -> Arc<dyn ShippingProvider> {
    let config = Config::default()
        .set(
            "carriers.sideup.sandbox.base_url",
            format!("{}{API}", server.uri()),
        )
        .set("carriers.sideup.sandbox.api_token", "sideup-token");
    Couriers::new(config).carrier("sideup").unwrap()
}

/// Damietta's areas as GET /city/10/areas answers them (live, 2026-11-24).
async fn fake_damietta_areas(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path(format!("{API}/city/10/areas")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
            {"id": 54, "name": "دمياط", "zone": {"id": 55, "name": "delta"}},
            {"id": 206, "name": "الزرقا", "zone": {"id": 55, "name": "delta"}},
            {"id": 207, "name": "دمياط الجديدة", "zone": {"id": 55, "name": "delta"}},
        ]})))
        .mount(server)
        .await;
}

async fn answer_store(server: &MockServer, status: u16, body: Value) {
    Mock::given(method("POST"))
        .and(path(format!("{API}/order/store")))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
}

fn request(governorate: &str, locality: Option<&str>, courier: Option<&str>) -> ShipmentRequest {
    ShipmentRequest {
        reference: "ORD-1-1".into(),
        receiver_name: "Layla".into(),
        receiver_phone: "+201000000000".into(),
        address_line: "12 Nile St".into(),
        city: "Damietta".into(),
        governorate: Some(governorate.into()),
        description: "2 × Vase".into(),
        pieces: 2,
        cash_on_delivery: Money::egp(47_500),
        declared_value: Money::egp(40_000),
        fragile: true,
        insure: true,
        waybill_note: "FRAGILE - GLASS".into(),
        locality: locality.map(String::from),
        weight_grams: Some(1500),
        courier: courier.map(String::from),
        ..Default::default()
    }
}

async fn store_body(server: &MockServer) -> Option<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .find(|r| r.url.path().ends_with("/order/store"))
        .map(|r| serde_json::from_slice(&r.body).unwrap())
}

#[tokio::test]
async fn a_booking_names_sideups_area_for_the_town_and_sends_glass_cash_and_a_local_phone() {
    let server = MockServer::start().await;
    fake_damietta_areas(&server).await;
    // the live answer (order 1205059): `order_id`, no tracking code yet
    answer_store(&server, 200, json!({"data": {"order_id": 1205059, "payment_link": null, "shipment_code": "ORD-1-1", "tracking_code": null, "cod_limit_exceeded": false}, "status": {"code": 200, "message": null}})).await;

    let booked = sideup(&server)
        .create_shipment(&request("damietta", Some("الزرقاء"), None))
        .await
        .unwrap();

    assert_eq!(
        (
            booked.external_id.as_deref(),
            booked.tracking_number.as_str()
        ),
        (Some("1205059"), "ORD-1-1")
    );
    let sent = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.url.path().ends_with("/order/store"))
        .unwrap();
    assert_eq!(
        sent.headers.get("Authorization").unwrap(),
        "Bearer sideup-token"
    );
    let body: Value = serde_json::from_slice(&sent.body).unwrap();
    assert_eq!(body["area_id"], 206);
    assert_eq!(body["phone"], "01000000000");
    assert_eq!(body["total_cash_collection"], 475.0);
    assert_eq!(body["zero_cash_collection"], false);
    assert_eq!(body["weight"], 1.5);
    assert!(body["item_description"]
        .as_str()
        .unwrap()
        .starts_with("FRAGILE"));
    assert_eq!(body["shipment_code"], "ORD-1-1");
    assert!(body.get("courier").is_none());
}

#[tokio::test]
async fn a_town_sideup_does_not_list_goes_to_the_governorates_own_area_with_the_couriers_name() {
    let server = MockServer::start().await;
    fake_damietta_areas(&server).await;
    answer_store(
        &server,
        200,
        json!({"status": 200, "data": {"id": 1, "shipment_code": "ORD-1-1"}}),
    )
    .await;

    let booked = sideup(&server)
        .create_shipment(&request("damietta", Some("كفر المياسرة"), Some("jnt")))
        .await
        .unwrap();

    assert_eq!(booked.tracking_number, "ORD-1-1");
    let body = store_body(&server).await.unwrap();
    assert_eq!(
        (body["area_id"].as_i64(), body["courier"].as_str()),
        (Some(54), Some("Jt"))
    );
}

#[tokio::test]
async fn no_matching_area_refuses_the_booking_without_sending_it() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("{API}/city/30/areas")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"id": 12, "name": "مدينة نصر"}]})),
        )
        .mount(&server)
        .await;

    let error = sideup(&server)
        .create_shipment(&request("giza", Some("Unknown town"), None))
        .await
        .unwrap_err();

    assert_eq!(
        (error.transient, error.code),
        (false, ErrorCode::CarrierRefused)
    );
    assert!(store_body(&server).await.is_none());
}

#[tokio::test]
async fn sideups_validation_messages_reach_the_admin() {
    let server = MockServer::start().await;
    fake_damietta_areas(&server).await;
    answer_store(&server, 422, json!({"status": 422, "message": "Validation failed", "errors": {"phone": ["The phone field is required."]}})).await;

    let error = sideup(&server)
        .create_shipment(&request("damietta", None, None))
        .await
        .unwrap_err();

    assert!(
        error.message.contains("The phone field is required."),
        "{error}"
    );
}

#[tokio::test]
async fn an_account_refusal_reaches_the_admin_with_sideups_reason() {
    let server = MockServer::start().await;
    fake_damietta_areas(&server).await;
    answer_store(&server, 403, json!({"code": "agreements_required", "error": "Accept the SIDEUP platform agreement first.", "status": {"code": 403, "message": "Accept the SIDEUP platform agreement first."}, "missing": ["platform_agreement"]})).await;

    let error = sideup(&server)
        .create_shipment(&request("damietta", None, None))
        .await
        .unwrap_err();

    assert!(
        error
            .message
            .contains("Accept the SIDEUP platform agreement first."),
        "{error}"
    );
}

#[tokio::test]
async fn a_route_sideup_cannot_price_reaches_the_admin_with_its_reason() {
    let server = MockServer::start().await;
    fake_damietta_areas(&server).await;
    answer_store(&server, 400, json!({"data": ["zone not Found , 3 from area: El Zarqa to area: El Zarqa"], "status": {"code": 400, "message": null}})).await;

    let error = sideup(&server)
        .create_shipment(&request("damietta", None, None))
        .await
        .unwrap_err();

    assert!(error.message.contains("zone not Found"), "{error}");
}

#[tokio::test]
async fn tracking_reads_this_orders_status_from_the_order_list() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("{API}/order")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status": 200, "data": {"items": [
            {"id": 7, "shipment_code": "ORD-1-10", "status": "Delivered"},
            {"id": 90341, "shipment_code": "ORD-1-1", "status": "To Be Delivered", "courier_track_code": "JEG000590469922"},
        ]}})))
        .mount(&server)
        .await;

    let update = sideup(&server)
        .track("ORD-1-1", Some("90341"))
        .await
        .unwrap();

    assert_eq!(
        (update.carrier_status.as_str(), update.status),
        ("To Be Delivered", TrackingStatus::InTransit)
    );
    let sent = &server.received_requests().await.unwrap()[0];
    assert!(sent.url.query().unwrap().contains("keyword=ORD-1-1"));
}

#[tokio::test]
async fn cancelling_posts_to_the_orders_cancel_and_a_refusal_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(format!("{API}/orders/90341/cancelNormalOrder")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status": 200, "data": []})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{API}/orders/5/cancelNormalOrder")))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_json(json!({"status": 400, "message": "Order already picked"})),
        )
        .mount(&server)
        .await;
    let sideup = sideup(&server);

    sideup.cancel("ORD-1-1", Some("90341")).await.unwrap();
    let refusal = sideup.cancel("ORD-1-2", Some("5")).await.unwrap_err();

    assert!(!refusal.transient);
    assert!(
        refusal.message.contains("Order already picked"),
        "{refusal}"
    );
}
