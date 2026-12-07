//! Amounts of money, always in a currency's minor units.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::locale::Locale;

/// The currency [`Money::egp`] and [`Default`] use.
pub const DEFAULT_CURRENCY: &str = "EGP";

/// An amount in a currency's minor units (piastres, cents). Never a float: prices are stored,
/// compared and summed as integers, and only [`Money::decimal`] and [`Money::format`] divide.
///
/// ```
/// use couriers_eg::Money;
///
/// let cod = Money::egp(47_500); // EGP 475.00
/// assert_eq!(cod.minor, 47_500);
/// assert_eq!(cod.plus(&Money::egp(250)).decimal(), "477.50");
/// assert_eq!(Money::from_decimal("149.50", "EGP").unwrap().minor, 14_950);
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Money {
    /// The amount in minor units (piastres for EGP).
    pub minor: i64,
    /// The ISO 4217 code ("EGP").
    pub currency: String,
}

/// A negative amount was given where only zero or more makes sense.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("An amount can't be negative: {0}")]
pub struct InvalidAmount(pub String);

impl Money {
    /// An amount in Egyptian pounds' minor units (piastres).
    ///
    /// # Panics
    ///
    /// When `minor` is negative: use [`Money::try_of`] for amounts you didn't check.
    pub fn egp(minor: i64) -> Self {
        Self::of(minor, DEFAULT_CURRENCY)
    }

    /// An amount in the given currency's minor units.
    ///
    /// # Panics
    ///
    /// When `minor` is negative: use [`Money::try_of`] for amounts you didn't check.
    pub fn of(minor: i64, currency: impl Into<String>) -> Self {
        match Self::try_of(minor, currency) {
            Ok(money) => money,
            Err(error) => panic!("{error}"),
        }
    }

    /// An amount in the given currency's minor units, refused when negative.
    pub fn try_of(minor: i64, currency: impl Into<String>) -> Result<Self, InvalidAmount> {
        if minor < 0 {
            return Err(InvalidAmount(minor.to_string()));
        }
        Ok(Self {
            minor,
            currency: currency.into(),
        })
    }

    /// Nothing, in Egyptian pounds.
    pub fn zero() -> Self {
        Self::egp(0)
    }

    /// "149.50" as typed into a form. Rounded, not truncated: 0.29 × 100 is 28.999…
    pub fn from_decimal(amount: &str, currency: impl Into<String>) -> Result<Self, InvalidAmount> {
        let value: f64 = amount
            .trim()
            .parse()
            .map_err(|_| InvalidAmount(amount.to_string()))?;
        Self::try_of((value * 100.0).round() as i64, currency)
    }

    /// This amount `quantity` times.
    pub fn times(&self, quantity: i64) -> Self {
        Self {
            minor: self.minor * quantity,
            currency: self.currency.clone(),
        }
    }

    /// The sum, in this amount's currency.
    pub fn plus(&self, other: &Money) -> Self {
        Self {
            minor: self.minor + other.minor,
            currency: self.currency.clone(),
        }
    }

    /// The difference, in this amount's currency (it may go below zero).
    pub fn minus(&self, other: &Money) -> Self {
        Self {
            minor: self.minor - other.minor,
            currency: self.currency.clone(),
        }
    }

    /// Whether this amount is larger than `other`.
    pub fn is_greater_than(&self, other: &Money) -> bool {
        self.minor > other.minor
    }

    /// Whether this amount is zero.
    pub fn is_zero(&self) -> bool {
        self.minor == 0
    }

    /// The amount in major units with two decimals and no grouping: "475.00".
    pub fn decimal(&self) -> String {
        let sign = if self.minor < 0 { "-" } else { "" };
        let abs = self.minor.unsigned_abs();
        format!("{sign}{}.{:02}", abs / 100, abs % 100)
    }

    /// The amount in major units as a number, for carrier APIs that take decimals (475.5).
    pub fn major(&self) -> f64 {
        (self.minor as f64 / 100.0 * 100.0).round() / 100.0
    }

    /// For a person to read: "EGP 107.16", or "EGP 3,499" when the amount is whole.
    /// Arabic uses Arabic-Indic digits and the pound's Arabic sign for EGP.
    ///
    /// ```
    /// use couriers_eg::{Locale, Money};
    ///
    /// assert_eq!(Money::egp(10_716).format(Locale::En), "EGP 107.16");
    /// assert_eq!(Money::egp(349_900).format(Locale::En), "EGP 3,499");
    /// assert_eq!(Money::egp(10_716).format(Locale::Ar), "١٠٧٫١٦ ج.م.");
    /// ```
    pub fn format(&self, locale: Locale) -> String {
        let abs = self.minor.unsigned_abs();
        let whole = group(abs / 100, if locale == Locale::Ar { '٬' } else { ',' });
        let fraction = if abs % 100 == 0 {
            String::new()
        } else {
            format!(
                "{}{:02}",
                if locale == Locale::Ar { '٫' } else { '.' },
                abs % 100
            )
        };
        let sign = if self.minor < 0 { "-" } else { "" };
        match locale {
            Locale::En => format!("{} {sign}{whole}{fraction}", self.currency),
            Locale::Ar => {
                let number = arabic_digits(&format!("{sign}{whole}{fraction}"));
                let symbol = if self.currency == "EGP" {
                    "ج.م."
                } else {
                    self.currency.as_str()
                };
                format!("{number} {symbol}")
            }
        }
    }
}

impl Default for Money {
    fn default() -> Self {
        Self::zero()
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format(Locale::En))
    }
}

fn group(value: u64, separator: char) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(separator);
        }
        out.push(digit);
    }
    out
}

fn arabic_digits(text: &str) -> String {
    text.chars()
        .map(|c| match c.to_digit(10) {
            Some(d) => char::from_u32(0x0660 + d).unwrap_or(c),
            None => c,
        })
        .collect()
}
