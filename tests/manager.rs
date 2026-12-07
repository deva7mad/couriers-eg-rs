//! Building adapters: the sandbox outside production, by-hand carriers, carriers you register, and
//! every call logged (scrubbed, tied to your reference) with outages told apart from refusals.

mod common;

use std::sync::{Arc, Mutex};

use common::recording;
use couriers_eg::{
    Carrier, CarrierError, CarrierRequest, Config, Couriers, Environment, ErrorCode, Locale,
    Method, ShippingProvider,
};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn bosta_at(server: &MockServer) -> Config {
    Config::default()
        .set("carriers.bosta.sandbox.base_url", server.uri())
        .set("carriers.bosta.sandbox.api_key", "sandbox-key")
        .set("carriers.bosta.production.api_key", "live-key")
}

#[test]
fn outside_production_a_carrier_in_production_mode_still_calls_its_sandbox() {
    let couriers = Couriers::new(Config::default().set("carriers.bosta.mode", "production"));

    assert_eq!(couriers.environment(Carrier::Bosta), Environment::Sandbox);
}

#[test]
fn in_production_the_mode_decides() {
    let couriers = Couriers::new(
        Config::default()
            .production(true)
            .set("carriers.bosta.mode", "production")
            .set("carriers.jnt.mode", "sandbox"),
    );

    assert_eq!(
        (couriers.environment("bosta"), couriers.environment("jnt")),
        (Environment::Production, Environment::Sandbox)
    );
}

#[tokio::test]
async fn the_adapter_reads_the_keys_of_the_environment_in_use() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"data": {"state": {"code": 24}}})),
        )
        .mount(&server)
        .await;

    Couriers::new(bosta_at(&server))
        .carrier("bosta")
        .unwrap()
        .track("T1", None)
        .await
        .unwrap();

    let sent = &server.received_requests().await.unwrap()[0];
    assert_eq!(sent.headers.get("Authorization").unwrap(), "sandbox-key");
    assert_eq!(sent.url.path(), "/deliveries/business/T1");
}

#[tokio::test]
async fn a_carrier_booked_by_hand_gets_the_manual_adapter_which_refuses_api_calls() {
    let couriers = Couriers::new(Config::default().set("carriers.jnt.by_hand", true));

    let error = couriers
        .carrier(Carrier::Jnt)
        .unwrap()
        .track("T1", None)
        .await
        .unwrap_err();

    assert_eq!(
        (error.message.as_str(), error.transient, error.code),
        (
            "jnt: track is done by hand (no API access)",
            false,
            ErrorCode::CarrierByHand
        )
    );
}

#[test]
fn built_in_carriers_get_their_own_adapter() {
    let couriers = Couriers::new(Config::default());

    for carrier in Carrier::ALL {
        let adapter = couriers.carrier(carrier).unwrap();
        assert_eq!(adapter.name(), carrier.as_str());
        assert!(!adapter.status_map().is_empty());
    }
    assert!(couriers.carrier("bosta").unwrap().pickups().is_some());
    assert!(couriers.carrier("jnt").unwrap().pickups().is_none());
}

#[test]
fn a_registered_carrier_is_built_with_its_settings() {
    let couriers = Couriers::new(Config::default().carrier("acme", json!({"api_key": "acme-key"})));
    let received = Arc::new(Mutex::new(None));
    let sink = Arc::clone(&received);
    couriers.extend("acme", move |ctx| {
        *sink.lock().unwrap() = Some((ctx.settings.text("api_key"), ctx.name.clone()));
        Arc::new(couriers_eg::carriers::ManualProvider::new(ctx)) as Arc<dyn ShippingProvider>
    });

    couriers.carrier("acme").unwrap();

    assert_eq!(
        *received.lock().unwrap(),
        Some((Some("acme-key".to_string()), "acme".to_string()))
    );
    assert!(couriers.supports("acme"));
    assert!(couriers.names().contains(&"acme".to_string()));
}

#[test]
fn an_unknown_carrier_is_refused() {
    let error = Couriers::new(Config::default())
        .carrier("nope")
        .err()
        .unwrap();

    assert_eq!(error.code, ErrorCode::UnknownCarrier);
}

#[tokio::test]
async fn every_call_is_logged_scrubbed_and_tied_to_the_reference() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"data": {"state": {"code": 45}}, "receiver": {"phone": "01000000000"}}),
        ))
        .mount(&server)
        .await;
    let (couriers, calls) = recording(bosta_at(&server));

    couriers
        .with_reference("42")
        .carrier("bosta")
        .unwrap()
        .track("T1", None)
        .await
        .unwrap();
    couriers
        .carrier("bosta")
        .unwrap()
        .track("T2", None)
        .await
        .unwrap();

    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    let first = &calls[0];
    assert_eq!(
        (
            first.carrier.as_str(),
            first.operation.as_str(),
            first.method.as_str(),
            first.status_code,
            first.reference.as_deref()
        ),
        ("bosta", "track", "GET", Some(200), Some("42"))
    );
    assert_eq!(first.response.as_ref().unwrap()["receiver"], "[redacted]");
    assert_eq!(calls[1].reference, None);
}

#[tokio::test]
async fn a_carrier_answering_5xx_is_a_transient_failure_and_a_4xx_is_not() {
    let server = MockServer::start().await;
    Mock::given(path("/deliveries/business/T1"))
        .respond_with(ResponseTemplate::new(503).set_body_string("down"))
        .mount(&server)
        .await;
    Mock::given(path("/deliveries/business/T2"))
        .respond_with(
            ResponseTemplate::new(404).set_body_json(json!({"message": "Delivery not found"})),
        )
        .mount(&server)
        .await;
    let (couriers, calls) = recording(bosta_at(&server));
    let bosta = couriers.carrier("bosta").unwrap();

    let outage = bosta.track("T1", None).await.unwrap_err();
    let refusal = bosta.track("T2", None).await.unwrap_err();

    assert_eq!(
        (outage.transient, outage.code),
        (true, ErrorCode::CarrierUnavailable)
    );
    assert_eq!(
        (refusal.transient, refusal.code),
        (false, ErrorCode::CarrierRefused)
    );
    assert_eq!(refusal.message, "bosta track: Delivery not found");
    assert!(calls.lock().unwrap()[0].failed());
}

#[tokio::test]
async fn a_carrier_that_never_answers_is_a_transient_failure() {
    let (couriers, calls) = recording(
        Config::default()
            .set("carriers.bosta.sandbox.base_url", "http://127.0.0.1:9")
            .set("carriers.bosta.sandbox.api_key", "k"),
    );

    let error = couriers
        .carrier("bosta")
        .unwrap()
        .track("T1", None)
        .await
        .unwrap_err();

    assert_eq!(
        (error.transient, error.code),
        (true, ErrorCode::CarrierUnavailable)
    );
    assert!(calls.lock().unwrap()[0].error.is_some());
}

#[tokio::test]
async fn a_soap_client_fault_is_a_refusal_not_an_outage() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500).set_body_string(
            "<soap:Envelope><soap:Body><soap:Fault><faultcode>soap:Client</faultcode><faultstring>Invalid ClientID</faultstring></soap:Fault></soap:Body></soap:Envelope>",
        ))
        .mount(&server)
        .await;
    let couriers = Couriers::new(Config::default());

    let fault = couriers
        .http()
        .send(CarrierRequest::new(
            "naqel",
            "create",
            Method::POST,
            format!("{}/x.asmx", server.uri()),
        ))
        .await
        .unwrap_err();

    assert_eq!(
        (fault.transient, fault.message.as_str()),
        (false, "naqel create: Invalid ClientID")
    );
}

#[test]
fn a_failure_reads_in_the_apps_language() {
    assert_eq!(
        CarrierError::refused("x").label(Locale::Ar),
        "رفضت شركة الشحن الحجز."
    );
    assert_eq!(Carrier::Bosta.label(Locale::Ar), "بوسطة");
}

#[test]
fn config_reads_the_environment_like_the_php_package() {
    let vars = [
        ("APP_ENV", "production"),
        ("BOSTA_MODE", "production"),
        ("BOSTA_PRODUCTION_API_KEY", "live-key"),
        ("FINCART_WEBHOOK_SECRET", "hook"),
        ("JNT_BY_HAND", "true"),
        ("COURIERS_EG_ROUTING_CARRIERS", "bosta, jnt"),
    ];
    let config = Config::from_vars(|name| {
        vars.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.to_string())
    });
    let couriers = Couriers::new(config.clone());

    assert!(config.production);
    assert_eq!(config.routing.carriers, ["bosta", "jnt"]);
    assert_eq!(couriers.environment("bosta"), Environment::Production);
    let bosta = couriers.settings().settings("bosta");
    assert_eq!(
        (
            bosta.text("api_key").as_deref(),
            bosta.text("base_url").as_deref()
        ),
        (Some("live-key"), Some("https://app.bosta.co/api/v2"))
    );
    assert_eq!(
        couriers
            .settings()
            .settings("fincart")
            .text("webhook_secret")
            .as_deref(),
        Some("hook")
    );
    assert!(couriers.settings().books_by_hand("jnt"));
}

#[tokio::test]
async fn a_carrier_without_an_adapter_yet_is_booked_by_hand_and_still_quoted() {
    let couriers = Couriers::new(
        Config::default()
            .carrier("smsa", json!({"by_hand": true}))
            .rate_card(
                "smsa",
                json!({"type": "zone", "rates": {"1": 50}, "zones": {"cairo": "1"}}),
            ),
    );
    let smsa = couriers.carrier("smsa").unwrap();
    let parcel = couriers_eg::Parcel {
        governorate: Some(couriers_eg::Governorate::Cairo),
        ..Default::default()
    };

    let quote = smsa.quote(&parcel).await.unwrap().remove(0);
    let error = smsa.track("S1", None).await.unwrap_err();

    assert_eq!(quote.total().unwrap().minor, 5000);
    assert_eq!(error.code, ErrorCode::CarrierByHand);
    assert!(couriers.supports("smsa") && couriers.names().contains(&"smsa".to_string()));
}
