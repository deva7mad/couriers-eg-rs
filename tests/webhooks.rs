//! The framework-agnostic webhook handler: the carrier's secret checked first, then one update per
//! event, and the answer the carrier expects.

use couriers_eg::{Config, Couriers, Redactor, TrackingStatus, WebhookRequest};
use serde_json::json;

fn couriers() -> Couriers {
    Couriers::new(Config::default().set("carriers.bosta.webhook_secret", "bosta-secret"))
}

#[test]
fn a_verified_push_fires_tracking_updated_with_the_mapped_status() {
    let push = WebhookRequest::json(
        &json!({"_id": "d1", "trackingNumber": "7234", "state": 45, "timeStamp": 1765000000000_u64, "receiver": {"phone": "010"}}),
        [("Authorization", "bosta-secret")],
    );

    let mut events = Vec::new();
    let response = couriers().handle_webhook("bosta", &push, |event| events.push(event));

    assert_eq!((response.status, response.body.clone()), (200, json!({})));
    let event = &events[0];
    assert_eq!(event.carrier, "bosta");
    assert_eq!(event.update.tracking_number, "7234");
    assert_eq!(event.update.status, TrackingStatus::Delivered);
    assert_eq!(
        event.update.event_key.as_deref(),
        Some("d1:45:1765000000000")
    );
    assert_eq!(event.payload["receiver"], Redactor::MASK);
}

#[test]
fn a_wrong_secret_is_refused_before_anything_is_parsed() {
    let push = WebhookRequest::json(
        &json!({"trackingNumber": "7234", "state": 45}),
        [("Authorization", "guess")],
    );

    let response = couriers().handle_webhook("bosta", &push, |_| panic!("nothing is parsed"));

    assert_eq!(response.status, 401);
}

#[test]
fn an_unknown_carrier_is_not_found_and_only_posts_are_read() {
    let empty = WebhookRequest::json(&json!({}), Vec::<(String, String)>::new());
    let get = WebhookRequest::new("GET", [("Authorization", "bosta-secret")], Vec::new());

    assert_eq!(
        couriers().handle_webhook("nope", &empty, |_| {}).status,
        404
    );
    assert_eq!(couriers().handle_webhook("bosta", &get, |_| {}).status, 405);
}

#[test]
fn a_carrier_without_webhooks_refuses_every_push() {
    let push = WebhookRequest::json(
        &json!({"trackingNumber": "1"}),
        [("Authorization", "anything")],
    );

    assert_eq!(
        couriers().handle_webhook("sideup", &push, |_| {}).status,
        401
    );
}
