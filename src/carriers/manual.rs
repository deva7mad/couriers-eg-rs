use async_trait::async_trait;

use crate::data::{BookedShipment, Parcel, Quote, ShipmentRequest, ShippingLabel, TrackingUpdate};
use crate::error::{CarrierError, Result};
use crate::provider::{CarrierContext, ShippingProvider};
use crate::webhook::WebhookRequest;

/// A carrier you have a contract with but no API access to yet (`by_hand` in its settings): the
/// parcel is booked at the carrier by hand, someone types its tracking number into your app, and the
/// order is moved by hand as it travels. Prices come from the contract's rate card, so it still
/// competes for "cheapest". Every API operation refuses with [`crate::ErrorCode::CarrierByHand`].
pub struct ManualProvider {
    ctx: CarrierContext,
}

impl ManualProvider {
    /// The adapter, with its context.
    pub fn new(ctx: CarrierContext) -> Self {
        Self { ctx }
    }

    fn by_hand(&self, what: &str) -> CarrierError {
        CarrierError::by_hand(&self.ctx.name, what)
    }
}

#[async_trait]
impl ShippingProvider for ManualProvider {
    fn name(&self) -> &str {
        &self.ctx.name
    }

    async fn quote(&self, parcel: &Parcel) -> Result<Vec<Quote>> {
        self.ctx.quote_from_rate_card(parcel)
    }

    async fn create_shipment(&self, _request: &ShipmentRequest) -> Result<BookedShipment> {
        Err(self.by_hand("createShipment"))
    }

    async fn get_label(
        &self,
        _tracking_number: &str,
        _external_id: Option<&str>,
    ) -> Result<ShippingLabel> {
        Err(self.by_hand("getLabel"))
    }

    async fn track(
        &self,
        _tracking_number: &str,
        _external_id: Option<&str>,
    ) -> Result<TrackingUpdate> {
        Err(self.by_hand("track"))
    }

    async fn cancel(&self, _tracking_number: &str, _external_id: Option<&str>) -> Result<()> {
        Err(self.by_hand("cancel"))
    }

    /// Nothing pushes without an API.
    fn verify_webhook(&self, _request: &WebhookRequest) -> bool {
        false
    }

    fn parse_webhook(&self, _request: &WebhookRequest) -> Vec<TrackingUpdate> {
        Vec::new()
    }
}
