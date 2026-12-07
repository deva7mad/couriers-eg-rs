//! Codes nobody mapped are remembered with a suggestion; your overrides win; nothing is applied by itself.

use std::sync::{Arc, Mutex};

use couriers_eg::carriers::BostaProvider;
use couriers_eg::{Config, Couriers, StatusLearner, TrackingStatus};
use serde_json::json;

/// Maps a Bosta code the way the adapter does: through the manager's learner and Bosta's table.
fn map_bosta(couriers: &Couriers, code: &str, note: Option<&str>) -> TrackingStatus {
    let table = couriers_eg::carriers::BostaProvider::STATUS_MAP
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, s)| *s);
    couriers.learner().map("bosta", code, table, note)
}

#[test]
fn an_unknown_code_is_remembered_counted_and_announced_once() {
    let couriers = Couriers::new(Config::default());
    let announced = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&announced);
    couriers
        .learner()
        .on_unknown(move |seen| sink.lock().unwrap().push(seen.clone()));

    let first = map_bosta(&couriers, "99", Some("Out for delivery with hub courier"));
    map_bosta(&couriers, "99", None);

    assert_eq!(first, TrackingStatus::Unknown);
    let row = &couriers.learner().unknown(Some("bosta"))[0];
    assert_eq!(
        (
            row.code.as_str(),
            row.count,
            row.note.as_deref(),
            row.suggestion
        ),
        (
            "99",
            2,
            Some("Out for delivery with hub courier"),
            Some(TrackingStatus::OutForDelivery)
        )
    );
    assert_eq!(announced.lock().unwrap().len(), 1);
}

#[test]
fn your_override_wins_over_the_table_and_over_unknown() {
    let config = Config::default()
        .status_override("bosta", "99", TrackingStatus::InTransit)
        .set("status_overrides.bosta.45", "on_hold");
    let couriers = Couriers::new(config);

    assert_eq!(
        (
            map_bosta(&couriers, "99", None),
            map_bosta(&couriers, "45", None)
        ),
        (TrackingStatus::InTransit, TrackingStatus::OnHold)
    );
    assert!(couriers.learner().unknown(None).is_empty());
}

#[test]
fn a_known_code_is_not_remembered_and_learning_can_be_off() {
    let couriers = Couriers::new(Config::default());
    map_bosta(&couriers, "45", None);
    let quiet = Couriers::new(Config {
        learn_statuses: false,
        ..Config::default()
    });
    map_bosta(&quiet, "98", None);

    assert!(couriers.learner().unknown(None).is_empty());
    assert!(quiet.learner().unknown(None).is_empty());
}

#[test]
fn suggestions_read_the_carriers_words_in_either_language() {
    let cases = [
        ("DELIVERED_TO_CUSTOMER", Some(TrackingStatus::Delivered)),
        ("Out For Delivery", Some(TrackingStatus::OutForDelivery)),
        ("Returned to shipper", Some(TrackingStatus::Returned)),
        ("RTO_IN_PROGRESS", Some(TrackingStatus::Returning)),
        (
            "Delivery attempt failed",
            Some(TrackingStatus::DeliveryFailed),
        ),
        ("تم التسليم للعميل", Some(TrackingStatus::Delivered)),
        ("مرتجع", Some(TrackingStatus::Returning)),
        ("في الطريق", Some(TrackingStatus::InTransit)),
        ("ZX-17", None),
    ];
    for (words, expected) in cases {
        assert_eq!(StatusLearner::suggest(words, None), expected, "{words}");
    }
}

#[test]
fn the_report_lists_them_with_the_lines_to_paste_and_forgets() {
    let couriers = Couriers::new(Config::default());
    map_bosta(&couriers, "99", Some("Received at sorting hub"));

    let report = couriers.learner().report(None);
    assert!(report.contains("| bosta"), "{report}");
    assert!(report.contains(r#""99": "in_transit""#), "{report}");

    couriers.learner().forget(None);
    assert!(couriers.learner().unknown(None).is_empty());
}

#[test]
fn the_snippet_is_valid_status_overrides_json() {
    let learner = StatusLearner::new(true);
    learner.map(
        "acme",
        "rto_in_progress",
        None,
        Some("Returning to shipper after 3 failed attempts"),
    );
    learner.map("acme", "lost in hub", None, None);

    let snippet = format!("{{\n{}}}", learner.override_snippet(None));
    let parsed: serde_json::Value = serde_json::from_str(&snippet).expect("valid JSON");

    assert_eq!(
        parsed,
        json!({"acme": {"rto_in_progress": "returning", "lost in hub": "lost"}})
    );
    assert_eq!(BostaProvider::map_code("45"), TrackingStatus::Delivered);
}
