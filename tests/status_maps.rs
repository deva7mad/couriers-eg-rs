//! Each carrier's codes onto ours (the explicit tables), and what our statuses mean for an order.

use couriers_eg::carriers::{BostaProvider, FincartProvider, JntProvider, SideUpProvider};
use couriers_eg::{Locale, TrackingStatus};

type Map = fn(&str) -> TrackingStatus;

#[test]
fn a_documented_carrier_code_maps_to_its_status() {
    let cases: &[(&str, Map, &str, TrackingStatus)] = &[
        (
            "bosta pickup requested",
            BostaProvider::map_code,
            "10",
            TrackingStatus::Created,
        ),
        (
            "bosta picked up from business",
            BostaProvider::map_code,
            "21",
            TrackingStatus::PickedUp,
        ),
        (
            "bosta between hubs",
            BostaProvider::map_code,
            "30",
            TrackingStatus::InTransit,
        ),
        (
            "bosta out for delivery",
            BostaProvider::map_code,
            "41",
            TrackingStatus::OutForDelivery,
        ),
        (
            "bosta delivered",
            BostaProvider::map_code,
            "45",
            TrackingStatus::Delivered,
        ),
        (
            "bosta returned to business",
            BostaProvider::map_code,
            "46",
            TrackingStatus::Returned,
        ),
        (
            "bosta exception",
            BostaProvider::map_code,
            "47",
            TrackingStatus::DeliveryFailed,
        ),
        (
            "bosta terminated",
            BostaProvider::map_code,
            "48",
            TrackingStatus::Cancelled,
        ),
        (
            "bosta lost",
            BostaProvider::map_code,
            "100",
            TrackingStatus::Lost,
        ),
        (
            "bosta damaged",
            BostaProvider::map_code,
            "101",
            TrackingStatus::Damaged,
        ),
        (
            "bosta on hold",
            BostaProvider::map_code,
            "105",
            TrackingStatus::OnHold,
        ),
        (
            "jnt collected",
            JntProvider::map_code,
            "1",
            TrackingStatus::PickedUp,
        ),
        (
            "jnt delivery scan",
            JntProvider::map_code,
            "8",
            TrackingStatus::OutForDelivery,
        ),
        (
            "jnt signed for",
            JntProvider::map_code,
            "10",
            TrackingStatus::Delivered,
        ),
        (
            "jnt problem scan",
            JntProvider::map_code,
            "11",
            TrackingStatus::DeliveryFailed,
        ),
        (
            "jnt return scan",
            JntProvider::map_code,
            "14",
            TrackingStatus::Returning,
        ),
        (
            "jnt return signature",
            JntProvider::map_code,
            "13",
            TrackingStatus::Returned,
        ),
        (
            "sideup booked without a courier",
            SideUpProvider::map_code,
            "to_be_assigned",
            TrackingStatus::Created,
        ),
        (
            "sideup waiting for pickup",
            SideUpProvider::map_code,
            "to_be_picked",
            TrackingStatus::Created,
        ),
        (
            "sideup with the courier",
            SideUpProvider::map_code,
            "to_be_delivered",
            TrackingStatus::InTransit,
        ),
        (
            "sideup delivered",
            SideUpProvider::map_code,
            "delivered",
            TrackingStatus::Delivered,
        ),
        (
            "sideup returned",
            SideUpProvider::map_code,
            "returned",
            TrackingStatus::Returned,
        ),
        (
            "sideup cancelled",
            SideUpProvider::map_code,
            "cancelled",
            TrackingStatus::Cancelled,
        ),
        (
            "sideup needs action",
            SideUpProvider::map_code,
            "needs_action",
            TrackingStatus::OnHold,
        ),
        (
            "fincart out for delivery",
            FincartProvider::map_code,
            "processing:out for delivery",
            TrackingStatus::OutForDelivery,
        ),
        (
            "fincart delivered",
            FincartProvider::map_code,
            "successful:delivered to customer",
            TrackingStatus::Delivered,
        ),
        (
            "fincart held for review",
            FincartProvider::map_code,
            "pending:missing tracking",
            TrackingStatus::OnHold,
        ),
        (
            "fincart cancelled",
            FincartProvider::map_code,
            "cancelled:cancelled",
            TrackingStatus::Cancelled,
        ),
    ];
    for (case, map, code, expected) in cases {
        assert_eq!(map(code), *expected, "{case}");
    }
}

#[test]
fn a_code_the_carrier_table_does_not_list_maps_to_unknown() {
    let cases: &[(&str, Map, &str)] = &[
        ("bosta unlisted", BostaProvider::map_code, "999"),
        (
            "jnt text instead of a number",
            JntProvider::map_code,
            "Delivery scan",
        ),
        (
            "sideup words not yet read as a code",
            SideUpProvider::map_code,
            "To Be Picked",
        ),
        (
            "fincart unlisted pair",
            FincartProvider::map_code,
            "processing:teleported",
        ),
    ];
    for (case, map, code) in cases {
        assert_eq!(map(code), TrackingStatus::Unknown, "{case}");
    }
}

#[test]
fn statuses_say_what_they_mean_for_an_order() {
    assert!(
        TrackingStatus::Delivered.is_terminal() && !TrackingStatus::Delivered.needs_attention()
    );
    assert!(
        TrackingStatus::DeliveryFailed.needs_attention()
            && TrackingStatus::DeliveryFailed.is_shown_to_shopper()
    );
    assert!(
        !TrackingStatus::Returning.is_shown_to_shopper()
            && !TrackingStatus::Returning.is_terminal()
    );
    assert_eq!(TrackingStatus::OnHold.rank(), None);
    assert_eq!(TrackingStatus::Delivered.label(Locale::Ar), "تم التسليم");
}
