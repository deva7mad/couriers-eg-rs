//! Builds carriers' adapters with the settings of the environment they should run in.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::FixedOffset;
use serde_json::Value;

use crate::cache::{Cache, MemoryCache};
use crate::carriers::{
    BostaProvider, ConfigurableProvider, FincartProvider, JntProvider, ManualProvider,
    SideUpProvider,
};
use crate::config::{CarrierSettings, Config, ConfigSettings, Environment};
use crate::error::{CarrierError, Result};
use crate::http::{CallLogger, CarrierHttp, NullCallLogger};
use crate::learning::StatusLearner;
use crate::provider::{CarrierContext, ShippingProvider};
use crate::routing::CourierRouter;
use crate::types::Carrier;

/// Builds a carrier you registered with [`Couriers::extend`].
pub type CarrierFactory = Arc<dyn Fn(CarrierContext) -> Arc<dyn ShippingProvider> + Send + Sync>;

struct Inner {
    config: Config,
    settings: Arc<dyn CarrierSettings>,
    http: CarrierHttp,
    learner: Arc<StatusLearner>,
    cache: Arc<dyn Cache>,
    custom: RwLock<HashMap<String, CarrierFactory>>,
}

/// The entry point: builds a carrier's adapter with the settings of the environment it should run
/// in, routes parcels between carriers and handles webhooks.
///
/// - a built-in carrier (`bosta`, `jnt`, `sideup`, `fincart`) gets its adapter;
/// - any carrier whose settings say `by_hand` gets the manual adapter (no API calls, still quoted
///   from its rate card): the way to book carriers this crate has no adapter for yet;
/// - a carrier configured with `"driver": "config"` gets [`ConfigurableProvider`];
/// - a carrier you registered with [`Couriers::extend`] gets your factory's adapter.
///
/// Cheap to clone and holds no per-request state: [`Couriers::with_reference`] returns a copy whose
/// adapters tag their log entries.
///
/// ```
/// use couriers_eg::{Config, Couriers, Governorate, Money, Parcel};
/// use serde_json::json;
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), couriers_eg::CarrierError> {
/// let couriers = Couriers::new(Config::default().rate_card("acme", json!({
///     "type": "zone",
///     "rates": {"1": 60},
///     "fees": {"vat_percent": 14},
///     "zones": {"cairo": "1"},
/// })).carrier("acme", json!({"driver": "config"})));
///
/// let quotes = couriers.carrier("acme")?.quote(&Parcel { governorate: Some(Governorate::Cairo), ..Default::default() }).await?;
/// assert_eq!(quotes[0].total(), Some(Money::egp(6_840)));
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Couriers {
    inner: Arc<Inner>,
    reference: Option<String>,
}

impl fmt::Debug for Couriers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Couriers")
            .field("production", &self.inner.config.production)
            .field("reference", &self.reference)
            .finish_non_exhaustive()
    }
}

/// Puts a [`Couriers`] together with your own settings source, call logger, cache or HTTP client.
pub struct CouriersBuilder {
    config: Config,
    settings: Option<Arc<dyn CarrierSettings>>,
    logger: Arc<dyn CallLogger>,
    cache: Arc<dyn Cache>,
    client: Option<reqwest::Client>,
    learner: Option<Arc<StatusLearner>>,
}

impl CouriersBuilder {
    /// Read carriers' credentials from your own source (a database, say) instead of the config.
    pub fn settings(mut self, settings: impl CarrierSettings + 'static) -> Self {
        self.settings = Some(Arc::new(settings));
        self
    }

    /// Record every carrier call (already scrubbed).
    pub fn logger(mut self, logger: impl CallLogger + 'static) -> Self {
        self.logger = Arc::new(logger);
        self
    }

    /// Keep lookups and cooldowns in your own cache (shared between servers).
    pub fn cache(mut self, cache: impl Cache + 'static) -> Self {
        self.cache = Arc::new(cache);
        self
    }

    /// Use your own `reqwest::Client` (your TLS backend, proxy…). The timeout still comes from the config.
    pub fn http_client(mut self, client: reqwest::Client) -> Self {
        self.client = Some(client);
        self
    }

    /// Use your own status learner (to share it, or restore what it learned).
    pub fn learner(mut self, learner: Arc<StatusLearner>) -> Self {
        self.learner = Some(learner);
        self
    }

    /// The manager.
    ///
    /// # Panics
    ///
    /// When no HTTP client was given and the default one can't be built (no TLS roots).
    pub fn build(self) -> Couriers {
        let client = self.client.unwrap_or_else(default_client);
        let http = CarrierHttp::new(
            client,
            self.logger,
            Duration::from_secs(self.config.timeout_seconds),
        );
        let learner = self.learner.unwrap_or_else(|| {
            Arc::new(StatusLearner::with_overrides(
                self.config.learn_statuses,
                &self.config.status_overrides,
            ))
        });
        let settings = self
            .settings
            .unwrap_or_else(|| Arc::new(ConfigSettings::new(self.config.clone())));
        Couriers {
            inner: Arc::new(Inner {
                config: self.config,
                settings,
                http,
                learner,
                cache: self.cache,
                custom: RwLock::new(HashMap::new()),
            }),
            reference: None,
        }
    }
}

#[cfg(not(any(feature = "ring", feature = "rustcrypto")))]
compile_error!(
    "couriers-eg needs a TLS backend: enable the `ring` feature (default) or `rustcrypto`."
);

/// A reqwest client on rustls with the `ring` crypto provider and the Mozilla roots (the default).
#[cfg(feature = "ring")]
fn default_client() -> reqwest::Client {
    reqwest::Client::builder()
        .build()
        .expect("couriers-eg: building the HTTP client failed")
}

/// A reqwest client on rustls with a pure-Rust crypto provider (RustCrypto) and the Mozilla roots,
/// for targets without a C compiler. Opt in with `default-features = false, features = ["rustcrypto"]`.
#[cfg(all(feature = "rustcrypto", not(feature = "ring")))]
fn default_client() -> reqwest::Client {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_safe_default_protocol_versions()
        .expect("the RustCrypto provider supports TLS 1.2 and 1.3")
        .with_root_certificates(roots)
        .with_no_client_auth();
    reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .build()
        .expect("couriers-eg: building the HTTP client failed")
}

impl Couriers {
    /// A manager reading everything from `config`, logging nothing, caching in memory.
    pub fn new(config: Config) -> Self {
        Self::builder(config).build()
    }

    /// A builder to plug in your own settings source, logger, cache or HTTP client.
    pub fn builder(config: Config) -> CouriersBuilder {
        CouriersBuilder {
            config,
            settings: None,
            logger: Arc::new(NullCallLogger),
            cache: Arc::new(MemoryCache::new()),
            client: None,
            learner: None,
        }
    }

    /// The carrier's adapter: a [`Carrier`], its key ("bosta") or the name of one you registered or
    /// described in config.
    pub fn carrier(&self, carrier: impl AsRef<str>) -> Result<Arc<dyn ShippingProvider>> {
        let name = carrier.as_ref();
        let ctx = self.context(name);
        if let Some(factory) = self.factory(name) {
            return Ok(factory(ctx));
        }
        let built_in = Carrier::parse(name);
        if built_in.is_none() && self.is_config_only(name) {
            return Ok(Arc::new(ConfigurableProvider::new(ctx)));
        }
        // booked by hand: a built-in carrier, or any other one you have a contract (rate card) with
        if self.inner.settings.books_by_hand(name) {
            return Ok(Arc::new(ManualProvider::new(ctx)));
        }
        let built_in = built_in.ok_or_else(|| CarrierError::unknown_carrier(name))?;
        Ok(match built_in {
            Carrier::Bosta => Arc::new(BostaProvider::new(ctx)),
            Carrier::Jnt => Arc::new(JntProvider::new(ctx)),
            Carrier::SideUp => Arc::new(SideUpProvider::new(ctx)),
            Carrier::Fincart => Arc::new(FincartProvider::new(ctx)),
        })
    }

    /// Registers a carrier (or replaces a built-in one). The factory gets the carrier's context:
    /// its settings, the logging HTTP client, the learner and the cache.
    pub fn extend(
        &self,
        name: impl Into<String>,
        factory: impl Fn(CarrierContext) -> Arc<dyn ShippingProvider> + Send + Sync + 'static,
    ) -> &Self {
        self.inner
            .custom
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.into(), Arc::new(factory));
        self
    }

    /// Whether [`Couriers::carrier`] can build this carrier.
    pub fn supports(&self, name: &str) -> bool {
        self.factory(name).is_some()
            || Carrier::parse(name).is_some()
            || self.is_config_only(name)
            || self.inner.settings.books_by_hand(name)
    }

    /// Every carrier this manager can build.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = Carrier::ALL
            .iter()
            .map(|c| c.as_str().to_string())
            .collect();
        let custom: Vec<String> = self
            .inner
            .custom
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        for name in
            custom
                .into_iter()
                .chain(self.inner.settings.carriers().into_iter().filter(|name| {
                    self.is_config_only(name) || self.inner.settings.books_by_hand(name)
                }))
        {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    /// Where a carrier's calls really go.
    pub fn environment(&self, carrier: impl AsRef<str>) -> Environment {
        self.inner.settings.environment(carrier.as_ref())
    }

    /// Picks the carrier for a parcel and books it, falling back on failure ([`CourierRouter`]).
    /// The candidates come from [`crate::RoutingConfig::carriers`] until you name them with `using`.
    pub fn router(&self) -> CourierRouter {
        CourierRouter::new(self.clone())
    }

    /// A copy whose carrier calls are logged tied to your record (a shipment id).
    pub fn with_reference(&self, reference: impl Into<String>) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            reference: Some(reference.into()),
        }
    }

    /// The status learner every adapter maps through.
    pub fn learner(&self) -> &Arc<StatusLearner> {
        &self.inner.learner
    }

    /// The cache lookups and cooldowns live in.
    pub fn cache(&self) -> &Arc<dyn Cache> {
        &self.inner.cache
    }

    /// The configuration.
    pub fn config(&self) -> &Config {
        &self.inner.config
    }

    /// Where carriers' settings come from.
    pub fn settings(&self) -> &Arc<dyn CarrierSettings> {
        &self.inner.settings
    }

    /// The logging HTTP client adapters use (tagged with this copy's reference).
    pub fn http(&self) -> CarrierHttp {
        self.inner.http.with_reference(self.reference.clone())
    }

    fn context(&self, name: &str) -> CarrierContext {
        CarrierContext {
            name: name.to_string(),
            settings: self.inner.settings.settings(name),
            http: self.http(),
            learner: Arc::clone(&self.inner.learner),
            cache: Arc::clone(&self.inner.cache),
            utc_offset: FixedOffset::east_opt(self.inner.config.utc_offset_minutes * 60)
                .unwrap_or_else(|| FixedOffset::east_opt(0).expect("zero is a valid offset")),
        }
    }

    fn factory(&self, name: &str) -> Option<CarrierFactory> {
        self.inner
            .custom
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
    }

    /// A carrier described in config alone (`"driver": "config"`).
    fn is_config_only(&self, name: &str) -> bool {
        self.inner
            .settings
            .settings(name)
            .get("driver")
            .and_then(Value::as_str)
            == Some("config")
    }
}
