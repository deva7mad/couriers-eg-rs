//! The one error every operation returns.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::locale::Locale;
use crate::routing::NoCarrierAvailable;

/// What kind of failure a [`CarrierError`] is; also its translation key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The carrier is down, timed out, rate-limited us or answered 5xx (transient).
    CarrierUnavailable,
    /// The carrier refused the request: bad address, bad credentials… (not transient).
    CarrierRefused,
    /// The adapter can't do this: the carrier's docs don't cover it (see the adapter's TODO).
    CarrierNotImplemented,
    /// Credentials are missing for the environment in use.
    CarrierNotConfigured,
    /// The carrier is booked by hand: there is no API to call.
    CarrierByHand,
    /// The router found nobody to take the parcel.
    NoCarrierAvailable,
    /// No adapter, registration or config exists under that carrier name.
    UnknownCarrier,
    /// Anything else a carrier returned.
    CarrierError,
}

impl ErrorCode {
    /// The key ("carrier_refused").
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::CarrierUnavailable => "carrier_unavailable",
            ErrorCode::CarrierRefused => "carrier_refused",
            ErrorCode::CarrierNotImplemented => "carrier_not_implemented",
            ErrorCode::CarrierNotConfigured => "carrier_not_configured",
            ErrorCode::CarrierByHand => "carrier_by_hand",
            ErrorCode::NoCarrierAvailable => "no_carrier_available",
            ErrorCode::UnknownCarrier => "unknown_carrier",
            ErrorCode::CarrierError => "carrier_error",
        }
    }

    /// The failure for an admin to read.
    pub fn label(self, locale: Locale) -> &'static str {
        let (en, ar) = match self {
            ErrorCode::CarrierUnavailable => (
                "The carrier didn’t answer. We keep retrying.",
                "لم تستجب شركة الشحن. نواصل المحاولة.",
            ),
            ErrorCode::CarrierRefused => (
                "The carrier refused the booking.",
                "رفضت شركة الشحن الحجز.",
            ),
            ErrorCode::CarrierNotConfigured => (
                "This carrier isn’t set up for this environment yet.",
                "شركة الشحن هذه غير مُعدّة لهذه البيئة بعد.",
            ),
            ErrorCode::CarrierNotImplemented => (
                "This carrier isn’t connected yet.",
                "شركة الشحن هذه غير مربوطة بعد.",
            ),
            ErrorCode::CarrierError => (
                "The carrier returned an error.",
                "أعادت شركة الشحن خطأ.",
            ),
            ErrorCode::CarrierByHand => (
                "This courier is booked by hand: there is no API to call.",
                "شركة الشحن هذه تُحجز يدويًا: لا توجد واجهة لاستدعائها.",
            ),
            ErrorCode::NoCarrierAvailable => (
                "No carrier could take the parcel.",
                "لم تتمكن أي شركة شحن من استلام الشحنة.",
            ),
            ErrorCode::UnknownCarrier => (
                "This carrier isn’t known.",
                "شركة الشحن هذه غير معروفة.",
            ),
        };
        locale.pick(en, ar)
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A carrier call that didn't work. `transient` says whether trying again could help (the carrier is
/// down, timed out, rate-limited us) or not (it refused the request: bad address, bad credentials,
/// a missing adapter TODO). Retry only the transient ones.
///
/// The message is for logs and an admin, never the end customer: the carrier's own words or a code,
/// and never credentials or the receiver's details.
///
/// ```
/// use couriers_eg::{CarrierError, ErrorCode, Locale};
///
/// let error = CarrierError::refused("bosta create: Invalid phone");
/// assert!(!error.transient);
/// assert_eq!(error.code, ErrorCode::CarrierRefused);
/// assert_eq!(error.label(Locale::Ar), "رفضت شركة الشحن الحجز.");
/// ```
#[derive(Clone, Debug, thiserror::Error)]
#[error("{message}")]
pub struct CarrierError {
    /// For logs and an admin.
    pub message: String,
    /// Whether retrying later can help.
    pub transient: bool,
    /// What kind of failure it is.
    pub code: ErrorCode,
    details: Option<Box<NoCarrierAvailable>>,
}

impl CarrierError {
    /// Any failure.
    pub fn new(message: impl Into<String>, transient: bool, code: ErrorCode) -> Self {
        Self {
            message: message.into(),
            transient,
            code,
            details: None,
        }
    }

    /// The carrier is down, timed out or rate-limited us: worth retrying.
    pub fn down(message: impl Into<String>) -> Self {
        Self::new(message, true, ErrorCode::CarrierUnavailable)
    }

    /// The carrier refused: retrying won't help.
    pub fn refused(message: impl Into<String>) -> Self {
        Self::new(message, false, ErrorCode::CarrierRefused)
    }

    /// The adapter can't do this: the carrier's docs weren't available when it was written.
    pub fn not_implemented(carrier: &str, what: &str) -> Self {
        Self::new(
            format!("{carrier}: {what} is not implemented (see the adapter's TODO)"),
            false,
            ErrorCode::CarrierNotImplemented,
        )
    }

    /// A setting the call can't go without is missing for the environment in use.
    pub fn not_configured(carrier: &str) -> Self {
        Self::new(
            format!("{carrier}: credentials are not configured for this environment"),
            false,
            ErrorCode::CarrierNotConfigured,
        )
    }

    /// The carrier is booked by hand.
    pub fn by_hand(carrier: &str, what: &str) -> Self {
        Self::new(
            format!("{carrier}: {what} is done by hand (no API access)"),
            false,
            ErrorCode::CarrierByHand,
        )
    }

    /// No carrier under that name.
    pub fn unknown_carrier(carrier: &str) -> Self {
        Self::new(
            format!("Unknown carrier [{carrier}]."),
            false,
            ErrorCode::UnknownCarrier,
        )
    }

    pub(crate) fn no_carrier_available(message: String, transient: bool, details: NoCarrierAvailable) -> Self {
        Self {
            message,
            transient,
            code: ErrorCode::NoCarrierAvailable,
            details: Some(Box::new(details)),
        }
    }

    /// The failure in a language, for an admin.
    pub fn label(&self, locale: Locale) -> &'static str {
        self.code.label(locale)
    }

    /// When the router gave up: every candidate and why each failed.
    pub fn no_carrier(&self) -> Option<&NoCarrierAvailable> {
        self.details.as_deref()
    }
}

/// What every operation returns.
pub type Result<T, E = CarrierError> = std::result::Result<T, E>;
