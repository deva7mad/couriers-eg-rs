//! Fincart's API as the adapter speaks it: Fincart's own city and area names for the shopper's town,
//! the default pickup location, the cash to collect, the courier's tracking number back, the label
//! PDF, tracking by status and sub-status, cancelling, its `errors` back to the admin, and the
//! token-authenticated status webhook.

use std::sync::Arc;

use couriers_eg::carriers::FincartProvider;
use couriers_eg::{
    Config, Couriers, ErrorCode, Money, ShipmentRequest, ShippingProvider, TrackingStatus,
    WebhookRequest,
};
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn config(server: &MockServer) -> Config {
    Config::default()
        .set("carriers.fincart.sandbox.base_url", server.uri())
        .set("carriers.fincart.sandbox.api_token", "fincart-token")
        .set("carriers.fincart.webhook_secret", "hook-secret")
}

fn fincart(server: &MockServer) -> Arc<dyn ShippingProvider> {
    Couriers::new(config(server)).carrier("fincart").unwrap()
}

/// GET /merchant/config/gov and GET /merchant/locations, shaped as the docs show them.
async fn fake_lookups(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/merchant/config/gov"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status": "success", "msg": "Govs lookups", "body": {"governorates": [
            {"name": "Giza", "name_ar": "الجيزة", "areas": [{"name_en": "Dokki - Dokki", "name_ar": "الدقي - الدقي", "label_en": "Dokki", "label_ar": "الدقي", "label": "Dokki"}]},
            {"name": "Cairo", "name_ar": "القاهرة", "areas": [
                {"name_en": "15 May - 15-May", "name_ar": "١٥ مايو - ١٥ مايو", "label_en": "15 May", "label_ar": "١٥ مايو", "label": "15 May"},
                {"name_en": "Abdeen - Abdeen", "name_ar": "عابدين - عابدين", "label_en": "Abdeen", "label_ar": "عابدين", "label": "Abdeen"},
                {"name_en": "Abdeen - Bab ElLouq", "name_ar": "عابدين - باب اللوق", "label_en": "Abdeen - Bab ElLouq", "label_ar": "عابدين - باب اللوق", "label": "Abdeen - Bab ElLouq"},
            ]},
        ]}})))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/merchant/locations"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status": "success", "msg": "Get merchant pickup locations", "body": [
            {"country": "EG", "_id": "671f5a8c167f3e3eaec00009", "name": "Second", "is_default": false, "contacts": []},
            {"country": "EG", "_id": "671f5a8c167f3e3eaec00001", "name": "Default Location", "city": "Cairo", "area": "Abdeen - Abdeen", "address_line": "Address", "landmark": "", "is_default": true,
                "contacts": [{"name": "Contact Person Name", "phone": "0112XXXXXXX", "is_default": true}]},
        ]})))
        .mount(server)
        .await;
}

async fn answer_create(server: &MockServer, status: u16, body: Value) {
    Mock::given(method("POST"))
        .and(path("/v4/orders/create"))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server)
        .await;
}

async fn sent_to(server: &MockServer, url_path: &str) -> Vec<wiremock::Request> {
    server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path() == url_path)
        .collect()
}

fn request(locality: &str) -> ShipmentRequest {
    ShipmentRequest {
        reference: "ORD-1-1".into(),
        receiver_name: "Layla".into(),
        receiver_phone: "+201000000000".into(),
        address_line: "12 Nile St".into(),
        city: "Cairo".into(),
        governorate: Some("cairo".into()),
        description: "2 × Vase".into(),
        pieces: 2,
        cash_on_delivery: Money::egp(47_500),
        declared_value: Money::egp(40_000),
        fragile: true,
        insure: true,
        waybill_note: "FRAGILE - GLASS".into(),
        locality: Some(locality.into()),
        weight_grams: Some(1500),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_booking_names_fincarts_city_and_area_the_default_pickup_location_and_the_cash() {
    let server = MockServer::start().await;
    fake_lookups(&server).await;
    answer_create(&server, 201, json!({"statusCode": 201, "message": "Order Created Successfully", "data": {
        "orderCode": "DMA-EX-00001234", "orderId": "6877b613a665f49134ef0001", "externalId": "JEG000336967001", "courier": "J&T",
        "orderStatus": "pending", "orderSubStatus": "new", "shortId": "Ab3C", "trackURL": "https://fincart.io/t/Ab3C", "courierLogo": "images/jt.png",
    }})).await;

    let booked = fincart(&server)
        .create_shipment(&request("باب اللوق"))
        .await
        .unwrap();

    assert_eq!(
        (
            booked.external_id.as_deref(),
            booked.tracking_number.as_str()
        ),
        (Some("6877b613a665f49134ef0001"), "JEG000336967001")
    );
    let sent = &sent_to(&server, "/v4/orders/create").await[0];
    assert_eq!(sent.headers.get("Authorization").unwrap(), "fincart-token");
    let body: Value = serde_json::from_slice(&sent.body).unwrap();
    assert_eq!(
        (&body["instaShip"], &body["source"], &body["orderType"]),
        (&json!(true), &json!("s2s"), &json!("delivery"))
    );
    assert!(body.get("courierID").is_none());
    assert_eq!(body["customerDetails"]["phone"], "01000000000");
    assert_eq!(body["customerDetails"]["address"]["city"], "Cairo");
    assert_eq!(
        body["customerDetails"]["address"]["area"],
        "Abdeen - Bab ElLouq"
    );
    let order = &body["orderDetails"];
    assert_eq!(order["paymentType"], "with_cash_collection");
    assert_eq!(order["pickupLocationId"], "671f5a8c167f3e3eaec00001");
    assert_eq!(order["amount"], 475.0);
    assert_eq!(order["noOfItems"], 2);
    assert_eq!(order["openPackageAllowed"], false);
    assert_eq!(order["referenceNumber"], "ORD-1-1");
    assert_eq!(order["serviceType"], "standard");
    assert!(order["description"]
        .as_str()
        .unwrap()
        .starts_with("FRAGILE"));
}

#[tokio::test]
async fn a_booking_fincart_holds_without_a_courier_keeps_its_order_code() {
    let server = MockServer::start().await;
    fake_lookups(&server).await;
    answer_create(&server, 201, json!({"statusCode": 201, "message": "Order marked as Missing Tracking. Review in Fincart Action Center.", "data": {
        "orderCode": "DMA-DR-00005678", "orderId": "6877b613a665f49134ef0002", "orderStatus": "pending", "orderSubStatus": "missing tracking",
        "shortId": "Xy9Z", "trackURL": "https://fincart.io/t/Xy9Z", "courier": null, "courierLogo": null,
    }})).await;

    let booked = fincart(&server)
        .create_shipment(&request("Abdeen"))
        .await
        .unwrap();

    assert_eq!(booked.tracking_number, "DMA-DR-00005678");
    let body: Value =
        serde_json::from_slice(&sent_to(&server, "/v4/orders/create").await[0].body).unwrap();
    assert_eq!(
        body["customerDetails"]["address"]["area"],
        "Abdeen - Abdeen"
    );
}

#[tokio::test]
async fn a_return_pickup_goes_to_the_return_location_without_cash() {
    let server = MockServer::start().await;
    fake_lookups(&server).await;
    answer_create(&server, 201, json!({"statusCode": 201, "data": {"orderId": "6877b613a665f49134ef0003", "orderCode": "DMA-RT-1"}})).await;

    fincart(&server)
        .create_return_pickup(&request("Abdeen"))
        .await
        .unwrap();

    let body: Value =
        serde_json::from_slice(&sent_to(&server, "/v4/orders/create").await[0].body).unwrap();
    let order = &body["orderDetails"];
    assert_eq!(body["orderType"], "return");
    assert_eq!(order["paymentType"], "without_cash_refund");
    assert_eq!(order["returnLocationId"], "671f5a8c167f3e3eaec00001");
    assert!(order.get("pickupLocationId").is_none());
    assert_eq!(order["amount"], json!(0));
}

#[tokio::test]
async fn no_matching_area_refuses_the_booking_without_sending_it() {
    let server = MockServer::start().await;
    fake_lookups(&server).await;

    let error = fincart(&server)
        .create_shipment(&request("Unknown town"))
        .await
        .unwrap_err();

    assert_eq!(
        (error.transient, error.code),
        (false, ErrorCode::CarrierRefused)
    );
    assert!(sent_to(&server, "/v4/orders/create").await.is_empty());
}

#[tokio::test]
async fn fincarts_errors_reach_the_admin() {
    let server = MockServer::start().await;
    fake_lookups(&server).await;
    answer_create(&server, 400, json!({"statusCode": 400, "timestamp": "2025-07-16T14:35:59.275Z", "path": "/v4/orders/create", "message": "Bad Request Exception", "errors": ["Invalid Phone"]})).await;

    let error = fincart(&server)
        .create_shipment(&request("Abdeen"))
        .await
        .unwrap_err();

    assert!(!error.transient);
    assert!(error.message.contains("Invalid Phone"), "{error}");
}

#[tokio::test]
async fn the_label_is_the_pdf_fincart_prints_for_the_order() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v4/orders/awb"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("%PDF-1.4 label", "application/pdf"))
        .mount(&server)
        .await;
    let fincart = Couriers::new(config(&server).set("carriers.fincart.label_type", "a6"))
        .carrier("fincart")
        .unwrap();

    let label = fincart
        .get_label("JEG000336967001", Some("6877b613a665f49134ef0001"))
        .await
        .unwrap();

    assert_eq!(
        (label.contents.as_deref(), label.mime_type.as_str()),
        (Some(&b"%PDF-1.4 label"[..]), "application/pdf")
    );
    let body: Value =
        serde_json::from_slice(&sent_to(&server, "/v4/orders/awb").await[0].body).unwrap();
    assert_eq!(
        body["filters"],
        json!({"ids": ["6877b613a665f49134ef0001"], "type": "a6"})
    );
}

#[tokio::test]
async fn tracking_maps_status_and_sub_status_with_the_failed_attempts_reason() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v4/orders/external/6877b613a665f49134ef0001"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"statusCode": 200, "data": {
            "id": "6877b613a665f49134ef0001", "orderNumber": "TAC-DR-00000001", "status": "processing", "subStatus": "failed attempt",
            "externalId": "JEG000336967001", "rejectionReason": "no answer",
        }})))
        .mount(&server)
        .await;

    let update = fincart(&server)
        .track("JEG000336967001", Some("6877b613a665f49134ef0001"))
        .await
        .unwrap();

    assert_eq!(
        (
            update.carrier_status.as_str(),
            update.status,
            update.note.as_deref()
        ),
        (
            "processing:failed attempt",
            TrackingStatus::DeliveryFailed,
            Some("no answer")
        )
    );
    assert_eq!(
        FincartProvider::map_code("processing:out for delivery"),
        TrackingStatus::OutForDelivery
    );
    assert_eq!(
        FincartProvider::map_code("successful:delivered to customer"),
        TrackingStatus::Delivered
    );
}

#[tokio::test]
async fn cancelling_posts_the_order_id_and_a_refusal_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v4/orders/cancel"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"statusCode": 200, "message": "Bulk Orders cancelled successfully", "data": {"status": "success", "msg": "Orders have been successfully canceled."}})))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v4/orders/cancel"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({"statusCode": 403, "message": "User is not authorized", "errors": ["User is not authorized"]})))
        .with_priority(2)
        .mount(&server)
        .await;
    let fincart = fincart(&server);

    fincart
        .cancel("JEG000336967001", Some("6877b613a665f49134ef0001"))
        .await
        .unwrap();
    let refusal = fincart
        .cancel("JEG000336967002", Some("6877b613a665f49134ef0002"))
        .await
        .unwrap_err();

    let first: Value =
        serde_json::from_slice(&sent_to(&server, "/v4/orders/cancel").await[0].body).unwrap();
    assert_eq!(
        first["filters"],
        json!({"ids": ["6877b613a665f49134ef0001"]})
    );
    assert!(!refusal.transient);
    assert!(
        refusal.message.contains("User is not authorized"),
        "{refusal}"
    );
}

#[tokio::test]
async fn a_webhook_is_accepted_only_with_the_token_and_reads_as_one_update() {
    let server = MockServer::start().await;
    let fincart = fincart(&server);
    let body = json!({
        "status": "processing", "subStatus": "out for delivery", "rejectionReason": null, "supportNote": "Customer requested a delay",
        "trackingNumber": "ARX123456001", "returnTrackingNumber": null, "statusUpdatedDate": 1738336796675_u64,
        "orderId": "67387ce18aa2230090e00001", "orderNumber": "ZZZ-DR-0013001", "courier": "J&T", "courierLogo": "logo",
        "action": "Order Status Changed", "refNumber": "ORD-1-1",
    });
    let push =
        |token: Option<&str>| WebhookRequest::json(&body, token.map(|t| ("Authorization", t)));

    assert!(fincart.verify_webhook(&push(Some("hook-secret"))));
    assert!(!fincart.verify_webhook(&push(Some("wrong"))));
    assert!(!fincart.verify_webhook(&push(None)));

    let updates = fincart.parse_webhook(&push(Some("hook-secret")));
    let update = &updates[0];
    assert_eq!(
        (
            update.tracking_number.as_str(),
            update.carrier_status.as_str(),
            update.status,
            update.note.as_deref()
        ),
        (
            "ARX123456001",
            "processing:out for delivery",
            TrackingStatus::OutForDelivery,
            Some("Customer requested a delay")
        )
    );
    assert_eq!(
        update.event_key.as_deref(),
        Some("67387ce18aa2230090e00001:processing:out for delivery:1738336796675")
    );
    assert_eq!(
        update.occurred_at.map(|t| t.timestamp_millis()),
        Some(1_738_336_796_675)
    );
}
