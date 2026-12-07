//! Smart routing: quote every candidate, rule out who can't take the parcel, book the best, fall
//! back to the next on failure, and rest a carrier that was down.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::data::{BookedShipment, Parcel, Quote, ShipmentRequest};
use crate::error::{CarrierError, ErrorCode, Result};
use crate::manager::Couriers;

/// One way to ship the parcel: a carrier (and, behind an aggregator, a courier), with its quote when
/// it was priced. `skipped` says why it was ruled out: a quote reason (`not_served`,
/// `over_weight`…), `cooling_down` after a recent outage, or `rejected` by your filter or score.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    /// The carrier's key.
    pub carrier: String,
    /// The courier behind an aggregator.
    pub courier: Option<String>,
    /// Its quote, when it has one.
    pub quote: Option<Quote>,
    /// Why it was ruled out, if it was.
    pub skipped: Option<String>,
}

impl Candidate {
    /// It has a price.
    pub fn is_priced(&self) -> bool {
        self.quote.as_ref().is_some_and(|quote| quote.available)
    }

    /// Carrier and courier as one key ("bosta", "sideup:pdc").
    pub fn key(&self) -> String {
        match &self.courier {
            Some(courier) if !courier.is_empty() => format!("{}:{courier}", self.carrier),
            _ => self.carrier.clone(),
        }
    }

    /// Its total in minor units, when priced.
    pub fn total_minor(&self) -> Option<i64> {
        self.quote
            .as_ref()
            .and_then(Quote::total)
            .map(|total| total.minor)
    }

    fn skip(&self, reason: &str) -> Self {
        Self {
            skipped: Some(reason.into()),
            ..self.clone()
        }
    }
}

type Score = Arc<dyn Fn(&Candidate, &Parcel) -> Option<f64> + Send + Sync>;
type Filter = Arc<dyn Fn(&Candidate, &Parcel) -> bool + Send + Sync>;

/// How the router ranks the carriers that can take a parcel.
#[derive(Clone)]
pub enum Strategy {
    /// Lowest total first; carriers without a price after every priced one, in the order given.
    Cheapest,
    /// The order given (your preference), skipping carriers that can't take it.
    Priority,
    /// Your own score, lowest first; `None` rules the candidate out (`rejected`).
    Score(Score),
}

impl Strategy {
    /// A strategy from your own score.
    pub fn score(
        score: impl Fn(&Candidate, &Parcel) -> Option<f64> + Send + Sync + 'static,
    ) -> Self {
        Strategy::Score(Arc::new(score))
    }

    /// `cheapest` or `priority` (anything else is cheapest).
    pub fn parse(name: &str) -> Self {
        if name == "priority" {
            Strategy::Priority
        } else {
            Strategy::Cheapest
        }
    }
}

impl fmt::Debug for Strategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Strategy::Cheapest => f.write_str("Cheapest"),
            Strategy::Priority => f.write_str("Priority"),
            Strategy::Score(_) => f.write_str("Score(..)"),
        }
    }
}

/// What the router booked: with whom, at what quoted price, and every carrier that failed first.
#[derive(Clone, Debug)]
pub struct RoutedBooking {
    /// The candidate that took it.
    pub chosen: Candidate,
    /// What the carrier answered.
    pub booked: BookedShipment,
    /// Candidate key → why it failed, in the order tried.
    pub failures: Vec<(String, CarrierError)>,
}

impl RoutedBooking {
    /// The carrier that took it ("sideup").
    pub fn carrier(&self) -> &str {
        &self.chosen.carrier
    }

    /// The courier behind it ("pdc"), for an aggregator.
    pub fn courier(&self) -> Option<&str> {
        self.chosen.courier.as_deref()
    }
}

/// The router found nobody to take the parcel: every candidate was ruled out or failed. Read it from
/// [`CarrierError::no_carrier`] on an error whose code is [`ErrorCode::NoCarrierAvailable`]; the
/// error is transient when at least one carrier only failed transiently (worth retrying later).
#[derive(Clone, Debug)]
pub struct NoCarrierAvailable {
    /// Every candidate, ranked, with why the skipped ones were skipped.
    pub candidates: Vec<Candidate>,
    /// Candidate key → why booking failed, in the order tried.
    pub failures: Vec<(String, CarrierError)>,
}

impl NoCarrierAvailable {
    /// The error for these candidates and failures.
    pub fn into_error(self) -> CarrierError {
        let reasons: Vec<String> = self
            .candidates
            .iter()
            .map(|candidate| {
                let key = candidate.key();
                let reason = candidate.skipped.clone().unwrap_or_else(|| {
                    self.failures
                        .iter()
                        .find(|(failed, _)| *failed == key)
                        .map_or_else(|| "not tried".into(), |(_, e)| e.message.clone())
                });
                format!("{key}: {reason}")
            })
            .collect();
        let transient = self.failures.iter().any(|(_, error)| error.transient);
        CarrierError::no_carrier_available(
            format!("No carrier could take the parcel. {}", reasons.join("; ")),
            transient,
            self,
        )
    }
}

/// Picks the carrier for a parcel and books it, falling back down the ranking when a carrier fails:
///
/// 1. ask every candidate carrier for a quote (an aggregator answers one per courier);
/// 2. rule out what can't take it: the rate card says not served / over weight / no price, your
///    [`CourierRouter::only`] filter says no, or the carrier failed transiently a moment ago
///    (cooling down; if every usable carrier is cooling down, they're tried anyway);
/// 3. rank the rest by the strategy (cheapest by default; carriers without a rate card go last);
/// 4. book with the first; on any [`CarrierError`] try the next, and put a carrier that was down on
///    a short cooldown so the next parcels skip it.
///
/// Immutable: [`CourierRouter::using`], [`CourierRouter::strategy`] and [`CourierRouter::only`]
/// return a configured copy.
#[derive(Clone)]
pub struct CourierRouter {
    couriers: Couriers,
    carriers: Vec<String>,
    strategy: Strategy,
    filter: Option<Filter>,
}

impl fmt::Debug for CourierRouter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CourierRouter")
            .field("carriers", &self.carriers)
            .field("strategy", &self.strategy)
            .field("filter", &self.filter.is_some())
            .finish()
    }
}

impl CourierRouter {
    pub(crate) fn new(couriers: Couriers) -> Self {
        let routing = &couriers.config().routing;
        Self {
            carriers: routing.carriers.clone(),
            strategy: Strategy::parse(&routing.strategy),
            couriers,
            filter: None,
        }
    }

    /// The candidates, in your order of preference.
    pub fn using<I, S>(&self, carriers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self {
            carriers: carriers
                .into_iter()
                .map(|c| c.as_ref().to_string())
                .collect(),
            ..self.clone()
        }
    }

    /// How to rank them.
    pub fn strategy(&self, strategy: Strategy) -> Self {
        Self {
            strategy,
            ..self.clone()
        }
    }

    /// Rank by your own score, lowest first; `None` rules the candidate out.
    pub fn score(
        &self,
        score: impl Fn(&Candidate, &Parcel) -> Option<f64> + Send + Sync + 'static,
    ) -> Self {
        self.strategy(Strategy::score(score))
    }

    /// Rule candidates out: `false` rejects one (e.g. no carrier without COD for cash on delivery).
    pub fn only(
        &self,
        filter: impl Fn(&Candidate, &Parcel) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            filter: Some(Arc::new(filter)),
            ..self.clone()
        }
    }

    /// Every candidate: the usable ones ranked best first, then the ruled-out ones with `skipped` set.
    pub async fn candidates(&self, parcel: &Parcel) -> Result<Vec<Candidate>> {
        let mut usable = Vec::new();
        let mut skipped = Vec::new();
        let mut cooling = Vec::new();
        for (order, candidate) in self.collect(parcel).await?.into_iter().enumerate() {
            if candidate.skipped.is_some() {
                skipped.push(candidate);
            } else if self
                .filter
                .as_ref()
                .is_some_and(|filter| !filter(&candidate, parcel))
            {
                skipped.push(candidate.skip("rejected"));
            } else if self.is_cooling_down(&candidate.carrier).await {
                cooling.push((order, candidate));
            } else {
                usable.push((order, candidate));
            }
        }

        let ranked = self.rank(usable, parcel, &mut skipped);
        // every usable carrier was down a moment ago: try them anyway rather than give up
        if ranked.is_empty() && !cooling.is_empty() {
            let mut all = self.rank(cooling, parcel, &mut skipped);
            all.extend(skipped);
            return Ok(all);
        }
        let mut all = ranked;
        all.extend(skipped);
        all.extend(cooling.into_iter().map(|(_, c)| c.skip("cooling_down")));
        Ok(all)
    }

    /// The best candidate, or `None` when nobody can take the parcel.
    pub async fn choose(&self, parcel: &Parcel) -> Result<Option<Candidate>> {
        Ok(self
            .candidates(parcel)
            .await?
            .into_iter()
            .next()
            .filter(|best| best.skipped.is_none()))
    }

    /// Book with the best candidate, falling back to the next on failure. Fails with
    /// [`ErrorCode::NoCarrierAvailable`] when every candidate was ruled out or failed.
    pub async fn book(&self, parcel: &Parcel, request: &ShipmentRequest) -> Result<RoutedBooking> {
        let candidates = self.candidates(parcel).await?;
        let mut failures: Vec<(String, CarrierError)> = Vec::new();
        for candidate in candidates.iter().filter(|c| c.skipped.is_none()) {
            let attempt = async {
                let provider = self.couriers.carrier(&candidate.carrier)?;
                match &candidate.courier {
                    Some(courier) => {
                        provider
                            .create_shipment(&request.with_courier(courier))
                            .await
                    }
                    None => provider.create_shipment(request).await,
                }
            };
            match attempt.await {
                Ok(booked) => {
                    return Ok(RoutedBooking {
                        chosen: candidate.clone(),
                        booked,
                        failures,
                    })
                }
                Err(error) => {
                    if error.transient {
                        self.cool_down(&candidate.carrier).await;
                    }
                    failures.push((candidate.key(), error));
                }
            }
        }
        Err(NoCarrierAvailable {
            candidates,
            failures,
        }
        .into_error())
    }

    /// One per carrier, or per courier behind an aggregator, in the given order.
    async fn collect(&self, parcel: &Parcel) -> Result<Vec<Candidate>> {
        let mut candidates = Vec::new();
        for carrier in self.carrier_names()? {
            let provider = self.couriers.carrier(&carrier)?;
            match provider.quote(parcel).await {
                Ok(quotes) => {
                    for quote in quotes {
                        candidates.push(Candidate {
                            carrier: carrier.clone(),
                            courier: quote.courier.clone(),
                            skipped: (!quote.available).then(|| {
                                quote.reason.clone().unwrap_or_else(|| "unavailable".into())
                            }),
                            quote: Some(quote),
                        });
                    }
                }
                // no rate card / pricing API down: bookable, just unpriced
                Err(_) => candidates.push(Candidate {
                    carrier,
                    courier: None,
                    quote: None,
                    skipped: None,
                }),
            }
        }
        Ok(candidates)
    }

    fn rank(
        &self,
        mut usable: Vec<(usize, Candidate)>,
        parcel: &Parcel,
        skipped: &mut Vec<Candidate>,
    ) -> Vec<Candidate> {
        match &self.strategy {
            Strategy::Score(score) => {
                let mut scored = Vec::new();
                for (order, candidate) in usable {
                    match score(&candidate, parcel) {
                        Some(value) => scored.push((value, order, candidate)),
                        None => skipped.push(candidate.skip("rejected")),
                    }
                }
                scored.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                scored.into_iter().map(|(_, _, c)| c).collect()
            }
            Strategy::Cheapest => {
                usable.sort_by_key(|(order, c)| {
                    (!c.is_priced(), c.total_minor().unwrap_or(i64::MAX), *order)
                });
                usable.into_iter().map(|(_, c)| c).collect()
            }
            Strategy::Priority => {
                usable.sort_by_key(|(order, _)| *order);
                usable.into_iter().map(|(_, c)| c).collect()
            }
        }
    }

    fn carrier_names(&self) -> Result<Vec<String>> {
        if !self.carriers.is_empty() {
            return Ok(self.carriers.clone());
        }
        // nothing named: every carrier you have a rate card for
        let priced = self.couriers.settings().priced_carriers();
        if priced.is_empty() {
            return Err(CarrierError::new(
                "Name the carriers to route between: using([...]) or Config::routing.carriers.",
                false,
                ErrorCode::NoCarrierAvailable,
            ));
        }
        Ok(priced)
    }

    async fn is_cooling_down(&self, carrier: &str) -> bool {
        self.couriers
            .cache()
            .get(&cooldown_key(carrier))
            .await
            .is_some_and(|value| crate::json::truthy(&value))
    }

    async fn cool_down(&self, carrier: &str) {
        let seconds = self.couriers.config().routing.cooldown_seconds;
        if seconds > 0 {
            self.couriers
                .cache()
                .put(
                    &cooldown_key(carrier),
                    Value::Bool(true),
                    Some(Duration::from_secs(seconds)),
                )
                .await;
        }
    }
}

/// The cache key a carrier's cooldown is kept under.
pub fn cooldown_key(carrier: &str) -> String {
    format!("couriers-eg:cooldown:{carrier}")
}
