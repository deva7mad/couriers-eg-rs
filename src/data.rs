//! The carrier-neutral values every adapter takes and answers.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use crate::money::Money;
use crate::types::{Governorate, ParcelSize, PickupStatus, ShipmentKind, TrackingStatus};

/// Everything an adapter needs to book one parcel. Your app builds it from its order; each adapter
/// translates it into its own fields and leaves out what its API has no place for.
///
/// `waybill_note` is printed on the waybill by every carrier (a "FRAGILE" warning, say), `fragile`
/// sets the carrier's own flag where it has one, and `declared_value` is what the parcel is worth so
/// carriers that insure by value can.
///
/// ```
/// use couriers_eg::{Money, ShipmentRequest};
///
/// let request = ShipmentRequest {
///     reference: "ORD-1001".into(),
///     receiver_name: "Layla Hassan".into(),
///     receiver_phone: "01012345678".into(),
///     address_line: "12 Nile St".into(),
///     city: "Cairo".into(),
///     governorate: Some("cairo".into()),
///     description: "2 × Vase".into(),
///     cash_on_delivery: Money::egp(47_500),
///     ..Default::default()
/// };
/// assert_eq!(request.pieces, 1);
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShipmentRequest {
    /// Your order number: the carrier's "business reference".
    pub reference: String,
    /// The receiver's full name.
    pub receiver_name: String,
    /// The receiver's phone (local `01…` or `+20…`).
    pub receiver_phone: String,
    /// A second phone, if any.
    pub receiver_second_phone: Option<String>,
    /// The receiver's email, if any.
    pub receiver_email: Option<String>,
    /// Street and number.
    pub address_line: String,
    /// Building number.
    pub building: Option<String>,
    /// Floor.
    pub floor: Option<String>,
    /// Apartment.
    pub apartment: Option<String>,
    /// District or area.
    pub area: Option<String>,
    /// The city as the shopper gave it.
    pub city: String,
    /// The governorate key ("cairo", see [`Governorate::as_str`]).
    pub governorate: Option<String>,
    /// Latitude, if known.
    pub latitude: Option<f64>,
    /// Longitude, if known.
    pub longitude: Option<f64>,
    /// What is inside.
    pub description: String,
    /// How many pieces.
    pub pieces: u32,
    /// Cash to collect at the door; zero when the order was paid online.
    pub cash_on_delivery: Money,
    /// What the parcel is worth.
    pub declared_value: Money,
    /// Needs careful handling.
    pub fragile: bool,
    /// Insure it, where the carrier insures per parcel.
    pub insure: bool,
    /// Printed on the waybill by every carrier.
    pub waybill_note: String,
    /// The town or district as the shopper typed it ("العبور").
    pub locality: Option<String>,
    /// The packed parcel's weight, for carriers that price or book by weight.
    pub weight_grams: Option<u32>,
    /// The shopper may open the parcel before accepting it.
    pub allow_open: bool,
    /// Behind an aggregator (SideUp): which courier books it.
    pub courier: Option<String>,
    /// Public links to the products' photos (Bosta's and Fincart's allow-open needs them).
    pub photo_urls: Vec<String>,
}

impl Default for ShipmentRequest {
    fn default() -> Self {
        Self {
            reference: String::new(),
            receiver_name: String::new(),
            receiver_phone: String::new(),
            receiver_second_phone: None,
            receiver_email: None,
            address_line: String::new(),
            building: None,
            floor: None,
            apartment: None,
            area: None,
            city: String::new(),
            governorate: None,
            latitude: None,
            longitude: None,
            description: String::new(),
            pieces: 1,
            cash_on_delivery: Money::zero(),
            declared_value: Money::zero(),
            fragile: false,
            insure: false,
            waybill_note: String::new(),
            locality: None,
            weight_grams: None,
            allow_open: false,
            courier: None,
            photo_urls: Vec::new(),
        }
    }
}

impl ShipmentRequest {
    /// A copy booked with a given courier behind an aggregator.
    pub fn with_courier(&self, courier: impl Into<String>) -> Self {
        Self {
            courier: Some(courier.into()),
            ..self.clone()
        }
    }
}

/// Everything a price depends on, carrier-neutral. `weight_known` / `size_known` are false when some
/// product had none and a default stood in: the quote is then an estimate, and says so.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Parcel {
    /// Where it goes.
    pub governorate: Option<Governorate>,
    /// The town and area as the shopper typed them, for carriers that price some towns apart.
    pub localities: Vec<String>,
    /// Its weight.
    pub weight_grams: u32,
    /// Whether the weight is real (not a default).
    pub weight_known: bool,
    /// Its size class.
    pub size: ParcelSize,
    /// Whether the size is real (not a default).
    pub size_known: bool,
    /// What it is worth.
    pub declared_value: Money,
    /// Cash to collect.
    pub cash_on_delivery: Money,
    /// Insure it.
    pub insure: bool,
    /// The shopper may open it before accepting.
    pub allow_open: bool,
    /// What the carrier is paid to do.
    pub kind: ShipmentKind,
}

impl Default for Parcel {
    fn default() -> Self {
        Self {
            governorate: None,
            localities: Vec::new(),
            weight_grams: 1000,
            weight_known: true,
            size: ParcelSize::Medium,
            size_known: true,
            declared_value: Money::zero(),
            cash_on_delivery: Money::zero(),
            insure: false,
            allow_open: false,
            kind: ShipmentKind::Forward,
        }
    }
}

/// Where a quote's price came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuoteSource {
    /// Our contract prices (a rate card).
    #[default]
    RateCard,
    /// The carrier's pricing API.
    Live,
}

/// What one carrier (and, behind an aggregator, one courier) would charge for one parcel, VAT
/// included, line by line in minor units: shipping, size, weight, postal, cod, insurance, open, vat.
/// An unavailable quote carries why ([`crate::quote_reason_label`]) instead of a total.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Quote {
    /// The carrier's key ("bosta", or a carrier you registered).
    pub carrier: String,
    /// The courier behind an aggregator.
    pub courier: Option<String>,
    /// Whether it can be booked at this price.
    pub available: bool,
    /// The non-zero price lines, in order, in minor units.
    pub lines: Vec<(String, i64)>,
    /// The currency of the lines.
    pub currency: String,
    /// The contract's zone the parcel fell in.
    pub zone: Option<String>,
    /// Priced from a default weight or size.
    pub estimated: bool,
    /// Where the price came from.
    pub source: QuoteSource,
    /// Why it is unavailable (`not_served`, `over_weight`, `no_price`, `cod_over_limit`…).
    pub reason: Option<String>,
}

impl Quote {
    /// A price; zero lines are left out.
    pub fn priced(
        carrier: impl Into<String>,
        lines: Vec<(&str, i64)>,
        currency: impl Into<String>,
        zone: Option<String>,
        estimated: bool,
        courier: Option<String>,
    ) -> Self {
        Self {
            carrier: carrier.into(),
            courier,
            available: true,
            lines: lines
                .into_iter()
                .filter(|(_, minor)| *minor != 0)
                .map(|(name, minor)| (name.to_string(), minor))
                .collect(),
            currency: currency.into(),
            zone,
            estimated,
            source: QuoteSource::RateCard,
            reason: None,
        }
    }

    /// No price, and why.
    pub fn unavailable(
        carrier: impl Into<String>,
        reason: impl Into<String>,
        courier: Option<String>,
        zone: Option<String>,
    ) -> Self {
        Self {
            carrier: carrier.into(),
            courier,
            available: false,
            lines: Vec::new(),
            currency: crate::money::DEFAULT_CURRENCY.into(),
            zone,
            estimated: false,
            source: QuoteSource::RateCard,
            reason: Some(reason.into()),
        }
    }

    /// The sum of the lines; `None` when unavailable.
    pub fn total(&self) -> Option<Money> {
        self.available.then(|| Money {
            minor: self.lines.iter().map(|(_, minor)| minor).sum(),
            currency: self.currency.clone(),
        })
    }

    /// One line by name ("vat"), `None` when it is zero or absent.
    pub fn line(&self, name: &str) -> Option<i64> {
        self.lines
            .iter()
            .find(|(line, _)| line == name)
            .map(|(_, minor)| *minor)
    }

    /// Carrier and courier as one key ("bosta", "sideup:pdc"), for pickers.
    pub fn key(&self) -> String {
        match &self.courier {
            Some(courier) if !courier.is_empty() => format!("{}:{courier}", self.carrier),
            _ => self.carrier.clone(),
        }
    }
}

/// What a carrier answered when it accepted a parcel.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookedShipment {
    /// The carrier's own id for the shipment, when it has one apart from the tracking number.
    pub external_id: Option<String>,
    /// What the parcel is tracked by.
    pub tracking_number: String,
    /// A link to the label the carrier hosts, if it gave one; it may expire, so keep a copy.
    pub label_url: Option<String>,
}

/// A printable label: the file itself, or only a link when that is all the carrier gives.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingLabel {
    /// The file's bytes.
    pub contents: Option<Vec<u8>>,
    /// Its type: `application/pdf`, or `text/html` for SideUp's printable page.
    pub mime_type: String,
    /// A link, when the carrier gives one instead of the file.
    pub url: Option<String>,
}

impl ShippingLabel {
    /// A PDF.
    pub fn pdf(contents: Vec<u8>) -> Self {
        Self::file(contents, "application/pdf")
    }

    /// A file of a given type.
    pub fn file(contents: Vec<u8>, mime_type: impl Into<String>) -> Self {
        Self {
            contents: Some(contents),
            mime_type: mime_type.into(),
            url: None,
        }
    }

    /// Only a link.
    pub fn link(url: impl Into<String>) -> Self {
        Self {
            contents: None,
            mime_type: "application/pdf".into(),
            url: Some(url.into()),
        }
    }
}

/// One status a carrier reported, from a webhook or a tracking call. `carrier_status` is the raw
/// code as the carrier sent it; `status` is our mapping of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackingUpdate {
    /// The parcel.
    pub tracking_number: String,
    /// The carrier's own code, kept for the record and the admin.
    pub carrier_status: String,
    /// Our reading of it.
    pub status: TrackingStatus,
    /// When it happened at the carrier, when it says.
    pub occurred_at: Option<DateTime<Utc>>,
    /// What makes this update unique at the carrier, for idempotency: the carrier's event id when it
    /// sends one, else what the adapter documents as the next best thing (tracking + status + time).
    pub event_key: Option<String>,
    /// The carrier's words about it (a failed attempt's reason).
    pub note: Option<String>,
}

impl TrackingUpdate {
    /// An update with just the code and our status.
    pub fn new(
        tracking_number: impl Into<String>,
        carrier_status: impl Into<String>,
        status: TrackingStatus,
    ) -> Self {
        Self {
            tracking_number: tracking_number.into(),
            carrier_status: carrier_status.into(),
            status,
            occurred_at: None,
            event_key: None,
            note: None,
        }
    }
}

/// Ask a carrier's courier to come to your business location on a day, for the parcels booked with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickupRequest {
    /// The day.
    pub date: NaiveDate,
    /// Who hands the parcels over.
    pub contact_name: String,
    /// Their phone.
    pub contact_phone: Option<String>,
    /// How many parcels.
    pub parcels: u32,
    /// The parcels known to be waiting so far (more may join before it comes).
    pub tracking_numbers: Vec<String>,
    /// A note for the courier.
    pub note: String,
    /// The parcels need careful handling (Bosta's `hasFragileItems`).
    pub fragile: bool,
}

/// A courier's visit to your location as the carrier reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickupState {
    /// The carrier's id for it.
    pub id: String,
    /// Where it stands.
    pub status: PickupStatus,
    /// The carrier's own word ("Route Assigned"), kept as is.
    pub carrier_state: String,
    /// The day it is on.
    pub date: Option<NaiveDate>,
    /// The hours, when the carrier says.
    pub time_slot: Option<String>,
}
