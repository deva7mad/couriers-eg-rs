//! # Couriers EG
//!
//! Egyptian couriers behind one async interface: book, label, track and cancel parcels with Bosta,
//! J&T Express, SideUp and Fincart; let the router pick the cheapest carrier that can deliver; price
//! parcels from your contracts' rate cards; add any other courier from config alone. A Rust port of
//! the PHP package [deva7mad/laravel-couriers-eg](https://github.com/deva7mad/laravel-couriers-eg).
//!
//! ```no_run
//! use couriers_eg::{Config, Couriers, Money, ShipmentRequest};
//!
//! # async fn run() -> Result<(), couriers_eg::CarrierError> {
//! let couriers = Couriers::new(Config::from_env());
//! let bosta = couriers.carrier("bosta")?;
//!
//! let booked = bosta.create_shipment(&ShipmentRequest {
//!     reference: "ORD-1001".into(),
//!     receiver_name: "Layla Hassan".into(),
//!     receiver_phone: "01012345678".into(),
//!     address_line: "12 Nile St".into(),
//!     city: "Cairo".into(),
//!     governorate: Some("cairo".into()),
//!     description: "2 × Vase".into(),
//!     cash_on_delivery: Money::egp(47_500), // EGP 475.00: money is always in piastres
//!     ..Default::default()
//! }).await?;
//!
//! let update = bosta.track(&booked.tracking_number, booked.external_id.as_deref()).await?;
//! println!("{}", update.status);
//! # Ok(())
//! # }
//! ```
//!
//! Every operation fails only with [`CarrierError`]: `transient` says whether retrying can help,
//! and [`CarrierError::label`] gives an admin-ready message in English or Arabic.
//!
//! Production APIs are called only when [`Config::production`] is true and the carrier's mode is
//! `production`. Every call is logged through a [`CallLogger`] with keys, passwords, names, phones
//! and addresses redacted ([`Redactor`]).

#![warn(missing_docs)]

mod cache;
pub mod carriers;
mod config;
mod data;
mod error;
mod http;
mod json;
mod learning;
mod locale;
mod manager;
mod money;
pub mod pricing;
mod provider;
mod redactor;
mod routing;
mod template;
mod types;
mod webhook;

pub use cache::{Cache, MemoryCache};
pub use config::{
    CarrierSettings, Config, ConfigSettings, Environment, RoutingConfig, Sender, Settings,
};
pub use data::{
    BookedShipment, Parcel, PickupRequest, PickupState, Quote, QuoteSource, ShipmentRequest,
    ShippingLabel, TrackingUpdate,
};
pub use error::{CarrierError, ErrorCode, Result};
pub use http::{
    CallLogger, CarrierCall, CarrierHttp, CarrierRequest, CarrierResponse, NullCallLogger,
};
pub use learning::{StatusLearner, UnknownStatus, UnknownStatusSeen};
pub use locale::{carrier_label, courier_label, quote_reason_label, Locale};
pub use manager::{CarrierFactory, Couriers, CouriersBuilder};
pub use money::{InvalidAmount, Money, DEFAULT_CURRENCY};
pub use provider::{CarrierContext, SchedulesPickups, ShippingProvider};
pub use redactor::Redactor;
pub use routing::{
    cooldown_key, Candidate, CourierRouter, NoCarrierAvailable, RoutedBooking, Strategy,
};
pub use template::Template;
pub use types::{
    Carrier, Governorate, ParcelSize, PickupStatus, ShipmentKind, TrackingStatus, UnknownValue,
};
pub use webhook::{TrackingUpdated, WebhookRequest, WebhookResponse};

/// `async_trait`, re-exported so your own carriers can implement [`ShippingProvider`] without
/// adding the dependency.
pub use async_trait::async_trait;
/// `reqwest::Method`, for building [`CarrierRequest`]s in your own carriers.
pub use reqwest::Method;
