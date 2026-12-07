//! The interface every carrier implements, and what adapters share.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{FixedOffset, NaiveDate};

use crate::cache::Cache;
use crate::config::Settings;
use crate::data::{
    BookedShipment, Parcel, PickupRequest, PickupState, Quote, ShipmentRequest, ShippingLabel,
    TrackingUpdate,
};
use crate::error::{CarrierError, Result};
use crate::http::{CarrierHttp, CarrierResponse};
use crate::json;
use crate::learning::StatusLearner;
use crate::pricing::RateCard;
use crate::types::TrackingStatus;
use crate::webhook::WebhookRequest;

/// One courier's API. Each carrier has exactly one adapter, built only from that carrier's official
/// documentation: a field the docs don't name is left out, and an operation they don't cover returns
/// [`CarrierError::not_implemented`] with a TODO in the adapter.
///
/// Every call fails only with [`CarrierError`] (transient or not), so your app can decide between
/// retrying (`transient`) and telling an admin.
#[async_trait]
pub trait ShippingProvider: Send + Sync {
    /// The carrier's key ("bosta", or the name it was registered under).
    fn name(&self) -> &str;

    /// What the parcel would cost, everything included. A carrier we have a contract with prices
    /// from its rate card; an aggregator answers one quote per courier. A carrier with neither
    /// returns [`CarrierError::not_implemented`].
    async fn quote(&self, parcel: &Parcel) -> Result<Vec<Quote>>;

    /// Book the parcel.
    async fn create_shipment(&self, request: &ShipmentRequest) -> Result<BookedShipment>;

    /// Book a pickup of a returned parcel from the customer, back to you. Only carriers that
    /// document one implement it.
    async fn create_return_pickup(&self, _request: &ShipmentRequest) -> Result<BookedShipment> {
        Err(CarrierError::not_implemented(
            self.name(),
            "createReturnPickup",
        ))
    }

    /// Whether [`ShippingProvider::create_return_pickup`] is more than the default refusal.
    fn books_return_pickups(&self) -> bool {
        false
    }

    /// The label / airway bill to print and stick on the parcel.
    async fn get_label(
        &self,
        tracking_number: &str,
        external_id: Option<&str>,
    ) -> Result<ShippingLabel>;

    /// The latest status, for polling and for carriers that don't push.
    async fn track(
        &self,
        tracking_number: &str,
        external_id: Option<&str>,
    ) -> Result<TrackingUpdate>;

    /// Call the parcel off at the carrier.
    async fn cancel(&self, tracking_number: &str, external_id: Option<&str>) -> Result<()>;

    /// Whether an incoming webhook really comes from the carrier: its signature when it signs, else
    /// the shared secret it lets us configure. False rejects the call (401) before anything is parsed.
    fn verify_webhook(&self, request: &WebhookRequest) -> bool;

    /// The updates one webhook call carries (usually one).
    fn parse_webhook(&self, request: &WebhookRequest) -> Vec<TrackingUpdate>;

    /// The exact body the carrier's push protocol expects back, when it expects one (J&T does);
    /// `None` answers with an empty JSON object.
    fn webhook_acknowledgement(&self) -> Option<serde_json::Value> {
        None
    }

    /// The explicit mapping from the carrier's status codes to ours: every code its docs list, and
    /// nothing guessed. A code missing here maps to [`TrackingStatus::Unknown`] and is learned.
    fn status_map(&self) -> &'static [(&'static str, TrackingStatus)] {
        &[]
    }

    /// The pickup scheduling this carrier offers, if any (Bosta).
    fn pickups(&self) -> Option<&dyn SchedulesPickups> {
        None
    }
}

/// A carrier whose courier comes to your business location only when asked (Bosta): one visit a day
/// collects every parcel booked with it. Ask for one when a parcel is booked and follow it with
/// [`SchedulesPickups::pickup_state`].
#[async_trait]
pub trait SchedulesPickups: Send + Sync {
    /// The days the courier can come, earliest first: the carrier decides whether today is still possible.
    async fn pickup_dates(&self) -> Result<Vec<NaiveDate>>;

    /// A visit already on the carrier's books for that day and still to happen, whoever asked for it.
    async fn find_pickup(&self, date: NaiveDate) -> Result<Option<PickupState>>;

    /// Ask for a visit.
    async fn request_pickup(&self, request: &PickupRequest) -> Result<PickupState>;

    /// Where a visit stands.
    async fn pickup_state(&self, id: &str) -> Result<PickupState>;

    /// Call a visit off.
    async fn cancel_pickup(&self, id: &str) -> Result<()>;
}

/// What every adapter is built with: its name, the settings of the environment it runs in (already
/// chosen by [`crate::CarrierSettings`]), the logging HTTP client, the status learner and the cache.
#[derive(Clone)]
pub struct CarrierContext {
    /// The carrier's key.
    pub name: String,
    /// The environment's keys plus the carrier's shared keys, `sender` and `rate_card`.
    pub settings: Settings,
    /// The logging HTTP client (tagged with the reference, if any).
    pub http: CarrierHttp,
    /// Maps and learns status codes.
    pub learner: Arc<StatusLearner>,
    /// Lookups (areas, cities, pickup locations) are kept here.
    pub cache: Arc<dyn Cache>,
    /// The shop's offset from UTC, for reading carriers' dates.
    pub utc_offset: FixedOffset,
}

impl CarrierContext {
    /// A setting the call can't go without: missing means the carrier isn't set up for this environment.
    pub fn setting(&self, key: &str) -> Result<String> {
        self.settings
            .text(key)
            .ok_or_else(|| CarrierError::not_configured(&self.name))
    }

    /// A setting that may be missing.
    pub fn optional(&self, key: &str) -> Option<String> {
        self.settings.text(key)
    }

    /// `base_url` joined with a path.
    pub fn url(&self, path: &str) -> Result<String> {
        Ok(format!(
            "{}/{}",
            self.setting("base_url")?.trim_end_matches('/'),
            path.trim_start_matches('/')
        ))
    }

    /// Ours for a carrier code: your override, else the carrier's `table`, else `Unknown`, which the
    /// learner remembers with a suggested mapping for an admin to confirm.
    pub fn map_status(
        &self,
        code: &str,
        table: &[(&str, TrackingStatus)],
        note: Option<&str>,
    ) -> TrackingStatus {
        self.learner
            .map(&self.name, code, lookup(table, code), note)
    }

    /// The contract's rate card, if the carrier has one.
    pub fn rate_card(&self) -> Option<RateCard> {
        RateCard::for_carrier(&self.name, self.settings.get("rate_card"))
    }

    /// Quotes from the rate card, or not implemented when there is none.
    pub fn quote_from_rate_card(&self, parcel: &Parcel) -> Result<Vec<Quote>> {
        match self.rate_card() {
            Some(card) => Ok(vec![card.quote(parcel)]),
            None => Err(CarrierError::not_implemented(&self.name, "quote")),
        }
    }

    /// A 4xx: the carrier refused, trying again won't help. Its message (never our payload) goes to
    /// the admin: `message`, else the answer's `message` / `msg` / `detail` / `ErrorDescription`.
    pub fn refused(
        &self,
        response: &CarrierResponse,
        operation: &str,
        message: Option<String>,
    ) -> CarrierError {
        let message = message.unwrap_or_else(|| {
            ["message", "msg", "detail", "ErrorDescription"]
                .iter()
                .find_map(|key| response.get(key).map(json::to_text))
                .unwrap_or_else(|| format!("HTTP {}", response.status))
        });
        CarrierError::refused(format!(
            "{} {operation}: {}",
            self.name,
            json::cut(&message, 300)
        ))
    }
}

/// A code's status in a carrier's table.
pub fn lookup(table: &[(&str, TrackingStatus)], code: &str) -> Option<TrackingStatus> {
    table
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, status)| *status)
}
