//! J&T's open platform as the adapter speaks it: the sandbox `?uuid=` for joint debugging, signed form
//! posts, the pay type on an order and the label size on a print, and the signed track push.

mod common;

use base64::Engine;
use common::biz_content;
use couriers_eg::{
    Carrier, Config, Couriers, Money, ShipmentRequest, TrackingStatus, WebhookRequest,
};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const API: &str = "/webopenplatformapi/api";

fn couriers(server: &MockServer) -> Config {
    Config::default()
        .set(
            "carriers.jnt.sandbox.base_url",
            format!("{}{API}", server.uri()),
        )
        .set("carriers.jnt.sandbox.api_account", "acct")
        .set("carriers.jnt.sandbox.private_key", "key")
}

fn trace_answer() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(
        json!({"code": "1", "msg": "success", "data": [{"billCode": "JT1", "details": []}]}),
    )
}

#[tokio::test]
async fn sandbox_calls_carry_the_accounts_uuid_for_joint_debugging() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(format!("{API}/logistics/trace")))
        .respond_with(trace_answer())
        .mount(&server)
        .await;
    let couriers = Couriers::new(couriers(&server).set(
        "carriers.jnt.sandbox.uuid",
        "d926331eec8441d89849018d7d0f2a4a",
    ));

    couriers
        .carrier(Carrier::Jnt)
        .unwrap()
        .track("JT1", None)
        .await
        .unwrap();

    let request = &server.received_requests().await.unwrap()[0];
    assert_eq!(
        request.url.query(),
        Some("uuid=d926331eec8441d89849018d7d0f2a4a")
    );
    assert_eq!(request.headers.get("apiAccount").unwrap(), "acct");
    assert_eq!(biz_content(&request.body), json!({"billCodes": "JT1"}));
}

#[tokio::test]
async fn without_a_uuid_the_address_stays_plain() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(format!("{API}/logistics/trace")))
        .respond_with(trace_answer())
        .mount(&server)
        .await;

    let update = Couriers::new(couriers(&server))
        .carrier("jnt")
        .unwrap()
        .track("JT1", None)
        .await
        .unwrap();

    let request = &server.received_requests().await.unwrap()[0];
    assert_eq!(request.url.query(), None);
    assert_eq!(
        (update.carrier_status.as_str(), update.status),
        ("", TrackingStatus::Created)
    );
}

/// J&T's sandbox refuses an order without payType ("Pay type error") and a print without printSize.
#[tokio::test]
async fn an_order_carries_the_pay_type_and_a_print_the_label_size() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(format!("{API}/order/addOrder")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"code": "1", "msg": "success", "data": {"billCode": "UEG1"}}),
            ),
        )
        .mount(&server)
        .await;
    let pdf = base64::engine::general_purpose::STANDARD.encode("%PDF-1.4");
    Mock::given(method("POST"))
        .and(path(format!("{API}/order/printOrder")))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"code": "1", "msg": "success", "data": {"billCode": "UEG1", "base64EncodeContent": pdf}}),
        ))
        .mount(&server)
        .await;
    let config = couriers(&server)
        .set("carriers.jnt.sandbox.customer_code", "J0086024138")
        .set("carriers.jnt.sandbox.customer_password", "pw")
        .set("carriers.jnt.sandbox.default_weight", "1");
    let jnt = Couriers::new(config).carrier("jnt").unwrap();

    let booked = jnt
        .create_shipment(&ShipmentRequest {
            reference: "ORD-1".into(),
            receiver_name: "Mona".into(),
            receiver_phone: "01011112222".into(),
            address_line: "10 Abbas El Akkad".into(),
            area: Some("Nasr City".into()),
            city: "Cairo".into(),
            governorate: Some("Cairo".into()),
            description: "Vase".into(),
            cash_on_delivery: Money::egp(10_000),
            declared_value: Money::egp(10_000),
            fragile: true,
            waybill_note: "FRAGILE".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let label = jnt
        .get_label(&booked.tracking_number, booked.external_id.as_deref())
        .await
        .unwrap();

    assert_eq!(booked.tracking_number, "UEG1");
    assert_eq!(booked.external_id.as_deref(), Some("ORD-1"));
    assert_eq!(label.contents.as_deref(), Some(&b"%PDF-1.4"[..]));
    let requests = server.received_requests().await.unwrap();
    let order = biz_content(&requests[0].body);
    assert_eq!(order["payType"], "PP_PM");
    assert_eq!(
        (
            order["goodsType"].as_str(),
            order["weight"].as_f64(),
            order["itemsValue"].as_f64()
        ),
        (Some("ITN7"), Some(1.0), Some(100.0))
    );
    assert_eq!(order["customerCode"], "J0086024138");
    assert_eq!(biz_content(&requests[1].body)["printSize"], "1");
}

#[tokio::test]
async fn the_track_push_is_verified_by_its_digest_and_answered_as_jnt_expects() {
    let couriers = Couriers::new(Config::default().set("carriers.jnt.sandbox.private_key", "key"));
    let content = json!({"billCode": "UEG1", "details": [
        {"scanTypeCode": "10", "scanTime": "2026-12-07 12:00:00"},
        {"scanTypeCode": "8", "scanTime": "2026-12-07 09:00:00", "probleDescription": null},
    ]})
    .to_string();
    let digest = {
        use md5::{Digest, Md5};
        base64::engine::general_purpose::STANDARD
            .encode(Md5::digest(format!("{content}key").as_bytes()))
    };
    let encoded: String = content
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let push = |digest: &str| {
        WebhookRequest::new(
            "POST",
            [
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("digest", digest),
            ],
            format!("bizContent={encoded}").into_bytes(),
        )
    };

    let mut updates = Vec::new();
    let response =
        couriers.handle_webhook("jnt", &push(&digest), |event| updates.push(event.update));
    let forged = couriers.handle_webhook("jnt", &push("forged"), |_| panic!("nothing is parsed"));

    assert_eq!((response.status, forged.status), (200, 401));
    assert_eq!(
        response.body,
        json!({"code": "1", "msg": "success", "data": "SUCCESS"})
    );
    let statuses: Vec<_> = updates.iter().map(|u| u.status).collect();
    assert_eq!(
        statuses,
        [TrackingStatus::OutForDelivery, TrackingStatus::Delivered]
    );
    assert_eq!(
        updates[1].event_key.as_deref(),
        Some("UEG1:10:2026-12-07 12:00:00")
    );
}
