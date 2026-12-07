//! Configuration: per carrier a sandbox and a production set of keys, shared keys and a mode, the
//! rate cards, routing, status learning, and where carriers' settings come from.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::json;
use crate::types::TrackingStatus;

/// Which set of a carrier's keys calls use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    /// The carrier's test API.
    Sandbox,
    /// The real API: real parcels, real money.
    Production,
}

impl Environment {
    /// "sandbox" or "production".
    pub fn as_str(self) -> &'static str {
        match self {
            Environment::Sandbox => "sandbox",
            Environment::Production => "production",
        }
    }
}

impl fmt::Display for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where couriers collect your parcels (J&T sends it with every booking).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sender {
    /// Your shop's name.
    pub name: Option<String>,
    /// Its phone.
    pub phone: Option<String>,
    /// Street address.
    pub address: Option<String>,
    /// Area.
    pub area: Option<String>,
    /// City.
    pub city: Option<String>,
    /// Governorate.
    pub governorate: Option<String>,
}

/// How [`crate::CourierRouter`] works when you don't say otherwise.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutingConfig {
    /// The candidates, in your order of preference; empty: every carrier with a rate card.
    pub carriers: Vec<String>,
    /// `cheapest` or `priority`.
    pub strategy: String,
    /// How long a carrier that was down sits out (0: never).
    pub cooldown_seconds: u64,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            carriers: Vec::new(),
            strategy: "cheapest".into(),
            cooldown_seconds: 300,
        }
    }
}

/// Everything the crate reads, in the PHP package's config shape. Each carrier has a `sandbox` and a
/// `production` set of keys, shared keys, a `mode` choosing between them and `by_hand`. Production
/// keys are used only when [`Config::production`] is true (your app says it is production) and the
/// carrier's mode is `production`, so a developer's machine can't book a real parcel by accident.
///
/// ```
/// use couriers_eg::Config;
/// use serde_json::json;
///
/// let config = Config::default()
///     .production(true)
///     .set("carriers.bosta.mode", "production")
///     .set("carriers.bosta.production.api_key", "live-key")
///     .carrier("acme", json!({"driver": "config", "sandbox": {"base_url": "https://sandbox.acme.test"}}));
///
/// assert_eq!(config.carriers["bosta"]["production"]["base_url"], "https://app.bosta.co/api/v2");
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Your app runs in production. Nothing calls a carrier's production API unless this is true.
    pub production: bool,
    /// Outside production, always use the sandbox keys whatever `mode` says (default true).
    pub sandbox_outside_production: bool,
    /// Seconds before a carrier call gives up (a transient error).
    pub timeout_seconds: u64,
    /// The currency quotes and amounts default to.
    pub currency: String,
    /// The shop's offset from UTC in minutes, for reading carriers' dates (Bosta's pickup days).
    /// Cairo is +120 in winter and +180 in summer.
    pub utc_offset_minutes: i32,
    /// Where couriers collect your parcels.
    pub sender: Sender,
    /// Routing defaults.
    pub routing: RoutingConfig,
    /// Remember status codes no table maps ([`crate::StatusLearner`]).
    pub learn_statuses: bool,
    /// Your corrections, checked before any adapter's table: carrier → their code → our status.
    pub status_overrides: Map<String, Value>,
    /// Each carrier's settings: `mode`, `sandbox`, `production`, `by_hand`, and shared keys
    /// (`webhook_secret`, `driver`, `endpoints`… for config-only carriers).
    pub carriers: Map<String, Value>,
    /// Your contracts' prices, by carrier (see [`crate::pricing`]).
    pub rate_cards: Map<String, Value>,
}

impl Default for Config {
    fn default() -> Self {
        let carriers = json!({
            "bosta": {
                "mode": "sandbox",
                "sandbox": {"base_url": "https://stg-app.bosta.co/api/v2"},
                "production": {"base_url": "https://app.bosta.co/api/v2"},
                "by_hand": false,
            },
            "jnt": {
                "mode": "sandbox",
                "sandbox": {"base_url": "https://demoopenapi.jtjms-eg.com/webopenplatformapi/api"},
                "production": {"base_url": "https://openapi.jtjms-eg.com/webopenplatformapi/api"},
                "pay_type": "PP_PM",
                "by_hand": false,
            },
            "sideup": {
                "mode": "sandbox",
                "sandbox": {},
                "production": {"base_url": "https://portal.eg.sideup.co/api/merchants"},
                "by_hand": false,
            },
            "fincart": {
                "mode": "sandbox",
                "sandbox": {"base_url": "https://api.dev.fincart.io"},
                "production": {"base_url": "https://api.fincart.io"},
                "service_type": "standard",
                "by_hand": false,
            },
        });
        Self {
            production: false,
            sandbox_outside_production: true,
            timeout_seconds: 20,
            currency: crate::money::DEFAULT_CURRENCY.into(),
            utc_offset_minutes: 120,
            sender: Sender::default(),
            routing: RoutingConfig::default(),
            learn_statuses: true,
            status_overrides: Map::new(),
            carriers: match carriers {
                Value::Object(map) => map,
                _ => Map::new(),
            },
            rate_cards: Map::new(),
        }
    }
}

/// The environment variables each built-in carrier reads in [`Config::from_env`]: per environment
/// keys (`<CARRIER>_<SANDBOX|PRODUCTION>_<KEY>`) and shared ones (`<CARRIER>_<KEY>`).
const ENV_KEYS: &[(&str, &str, &[&str], &[&str])] = &[
    (
        "bosta",
        "BOSTA",
        &["base_url", "api_key", "business_location_id"],
        &["webhook_secret"],
    ),
    (
        "jnt",
        "JNT",
        &[
            "base_url",
            "api_account",
            "private_key",
            "customer_code",
            "customer_password",
            "default_weight",
            "uuid",
        ],
        &["pay_type"],
    ),
    (
        "sideup",
        "SIDEUP",
        &["base_url", "api_token"],
        &["default_courier"],
    ),
    (
        "fincart",
        "FINCART",
        &["base_url", "api_token", "pickup_location_id"],
        &["webhook_secret", "service_type", "label_type"],
    ),
];

impl Config {
    /// The defaults: every built-in carrier in sandbox mode with its documented base URLs.
    pub fn new() -> Self {
        Self::default()
    }

    /// The defaults overlaid with environment variables, as the PHP config reads them:
    ///
    /// - `COURIERS_EG_PRODUCTION=true` (or `APP_ENV=production`) turns on [`Config::production`];
    /// - `COURIERS_EG_TIMEOUT`, `COURIERS_EG_CURRENCY`, `COURIERS_EG_SENDER_{NAME,PHONE,ADDRESS,AREA,CITY,GOVERNORATE}`,
    ///   `COURIERS_EG_ROUTING_CARRIERS` (comma separated), `COURIERS_EG_ROUTING_STRATEGY`,
    ///   `COURIERS_EG_ROUTING_COOLDOWN`, `COURIERS_EG_LEARN_STATUSES`;
    /// - per carrier `BOSTA_MODE`, `BOSTA_BY_HAND`, `BOSTA_SANDBOX_API_KEY`, `BOSTA_PRODUCTION_API_KEY`,
    ///   `BOSTA_WEBHOOK_SECRET`… (J&T is `JNT_`, SideUp `SIDEUP_`, Fincart `FINCART_`).
    pub fn from_env() -> Self {
        Self::from_vars(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
    }

    /// [`Config::from_env`] reading from any source of variables (a map in tests, say).
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> Self {
        let flag = |name: &str| {
            var(name).map(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        };
        let mut config = Self {
            production: flag("COURIERS_EG_PRODUCTION")
                .unwrap_or_else(|| var("APP_ENV").as_deref() == Some("production")),
            ..Self::default()
        };
        if let Some(timeout) = var("COURIERS_EG_TIMEOUT").and_then(|v| v.parse().ok()) {
            config.timeout_seconds = timeout;
        }
        if let Some(currency) = var("COURIERS_EG_CURRENCY") {
            config.currency = currency;
        }
        config.sender = Sender {
            name: var("COURIERS_EG_SENDER_NAME"),
            phone: var("COURIERS_EG_SENDER_PHONE"),
            address: var("COURIERS_EG_SENDER_ADDRESS"),
            area: var("COURIERS_EG_SENDER_AREA"),
            city: var("COURIERS_EG_SENDER_CITY"),
            governorate: var("COURIERS_EG_SENDER_GOVERNORATE"),
        };
        if let Some(carriers) = var("COURIERS_EG_ROUTING_CARRIERS") {
            config.routing.carriers = carriers
                .split(',')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(String::from)
                .collect();
        }
        if let Some(strategy) = var("COURIERS_EG_ROUTING_STRATEGY") {
            config.routing.strategy = strategy;
        }
        if let Some(cooldown) = var("COURIERS_EG_ROUTING_COOLDOWN").and_then(|v| v.parse().ok()) {
            config.routing.cooldown_seconds = cooldown;
        }
        if let Some(learn) = flag("COURIERS_EG_LEARN_STATUSES") {
            config.learn_statuses = learn;
        }
        for (carrier, prefix, per_environment, shared) in ENV_KEYS {
            let mut overlay = Map::new();
            if let Some(mode) = var(&format!("{prefix}_MODE")) {
                overlay.insert("mode".into(), mode.into());
            }
            if let Some(by_hand) = flag(&format!("{prefix}_BY_HAND")) {
                overlay.insert("by_hand".into(), by_hand.into());
            }
            for environment in ["sandbox", "production"] {
                let mut keys = Map::new();
                for key in *per_environment {
                    let name = format!("{prefix}_{environment}_{key}").to_uppercase();
                    if let Some(value) = var(&name) {
                        keys.insert((*key).into(), value.into());
                    }
                }
                overlay.insert(environment.into(), Value::Object(keys));
            }
            for key in *shared {
                if let Some(value) = var(&format!("{prefix}_{key}").to_uppercase()) {
                    overlay.insert((*key).into(), value.into());
                }
            }
            config = config.carrier(carrier, Value::Object(overlay));
        }
        config
    }

    /// Says whether your app runs in production.
    pub fn production(mut self, production: bool) -> Self {
        self.production = production;
        self
    }

    /// Merges settings into a carrier's (objects merge key by key; a new carrier is added).
    pub fn carrier(mut self, name: &str, settings: Value) -> Self {
        let current = self
            .carriers
            .entry(name.to_string())
            .or_insert(Value::Object(Map::new()));
        merge(current, settings);
        self
    }

    /// Sets a carrier's rate card (see [`crate::pricing`]).
    pub fn rate_card(mut self, carrier: &str, card: Value) -> Self {
        self.rate_cards.insert(carrier.to_string(), card);
        self
    }

    /// Maps a carrier's code to our status before any adapter's table does.
    pub fn status_override(mut self, carrier: &str, code: &str, status: TrackingStatus) -> Self {
        let codes = self
            .status_overrides
            .entry(carrier.to_string())
            .or_insert(Value::Object(Map::new()));
        if let Value::Object(codes) = codes {
            codes.insert(code.to_string(), status.as_str().into());
        }
        self
    }

    /// Sets where couriers collect your parcels.
    pub fn sender(mut self, sender: Sender) -> Self {
        self.sender = sender;
        self
    }

    /// Sets any value by its dot path, Laravel-config style: `carriers.bosta.sandbox.api_key`,
    /// `rate_cards.acme`, `routing.cooldown_seconds`, `production`.
    ///
    /// # Panics
    ///
    /// When the value doesn't fit the field it names (a string for `timeout_seconds`, say).
    pub fn set(self, path: &str, value: impl Into<Value>) -> Self {
        let mut tree = serde_json::to_value(&self).unwrap_or(Value::Null);
        let mut node = &mut tree;
        for segment in path.split('.') {
            if !node.is_object() {
                *node = Value::Object(Map::new());
            }
            node = match node {
                Value::Object(map) => map.entry(segment.to_string()).or_insert(Value::Null),
                _ => unreachable!("made an object above"),
            };
        }
        *node = value.into();
        match serde_json::from_value(tree) {
            Ok(config) => config,
            Err(error) => panic!("couriers-eg config: `{path}` can't take that value: {error}"),
        }
    }

    /// A carrier's raw settings block, if configured.
    pub fn carrier_settings(&self, name: &str) -> Option<&Value> {
        self.carriers.get(name)
    }
}

fn merge(target: &mut Value, overlay: Value) {
    match (target, overlay) {
        (Value::Object(target), Value::Object(overlay)) => {
            for (key, value) in overlay {
                match target.get_mut(&key) {
                    Some(existing) if existing.is_object() && value.is_object() => {
                        merge(existing, value)
                    }
                    _ => {
                        target.insert(key, value);
                    }
                }
            }
        }
        (target, overlay) => *target = overlay,
    }
}

/// One carrier's settings as an adapter reads them: the environment's keys plus the carrier's shared
/// keys, `sender` and `rate_card`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings(Map<String, Value>);

impl Settings {
    /// Settings from a JSON object (anything else is empty).
    pub fn new(value: Value) -> Self {
        match value {
            Value::Object(map) => Self(map),
            _ => Self::default(),
        }
    }

    /// A value, `None` when missing or null.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key).filter(|value| !value.is_null())
    }

    /// A value as text, `None` when missing, null or empty.
    pub fn text(&self, key: &str) -> Option<String> {
        self.get(key)
            .map(json::to_text)
            .filter(|text| !text.is_empty())
    }

    /// The settings as a JSON object.
    pub fn as_map(&self) -> &Map<String, Value> {
        &self.0
    }

    /// The settings as a JSON value.
    pub fn to_value(&self) -> Value {
        Value::Object(self.0.clone())
    }
}

impl From<Value> for Settings {
    fn from(value: Value) -> Self {
        Self::new(value)
    }
}

/// Where carriers' credentials and options come from. The default reads a [`Config`]; implement it
/// to keep them in your database (edited from an admin page, encrypted…).
pub trait CarrierSettings: Send + Sync {
    /// Everything the adapter reads: the carrier's shared keys, the keys of the environment in use,
    /// `sender` (where the courier collects) and `rate_card` (null when not priced from a contract).
    fn settings(&self, carrier: &str) -> Settings;

    /// Where calls really go.
    fn environment(&self, carrier: &str) -> Environment;

    /// Booked by hand (no API access): the manager builds a manual adapter, which still quotes.
    fn books_by_hand(&self, carrier: &str) -> bool;

    /// Every carrier this source has settings for (to find config-only carriers).
    fn carriers(&self) -> Vec<String>;

    /// The carriers priced from a rate card, in order: who the router compares when you name nobody.
    fn priced_carriers(&self) -> Vec<String> {
        self.carriers()
            .into_iter()
            .filter(|carrier| self.settings(carrier).get("rate_card").is_some())
            .collect()
    }
}

/// [`CarrierSettings`] read from a [`Config`].
#[derive(Clone, Debug)]
pub struct ConfigSettings {
    config: Config,
}

impl ConfigSettings {
    /// Settings read from `config`.
    pub fn new(config: Config) -> Self {
        Self { config }
    }
}

impl CarrierSettings for ConfigSettings {
    fn settings(&self, carrier: &str) -> Settings {
        let all = self
            .config
            .carriers
            .get(carrier)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut map = Map::new();
        map.insert(
            "sender".into(),
            serde_json::to_value(&self.config.sender).unwrap_or(Value::Null),
        );
        map.insert(
            "rate_card".into(),
            self.config
                .rate_cards
                .get(carrier)
                .filter(|card| json::truthy(card))
                .cloned()
                .unwrap_or(Value::Null),
        );
        for (key, value) in &all {
            if !matches!(key.as_str(), "sandbox" | "production" | "mode" | "by_hand") {
                map.insert(key.clone(), value.clone());
            }
        }
        if let Some(Value::Object(keys)) = all.get(self.environment(carrier).as_str()) {
            for (key, value) in keys {
                map.insert(key.clone(), value.clone());
            }
        }
        Settings(map)
    }

    fn environment(&self, carrier: &str) -> Environment {
        let wants_production = self
            .config
            .carriers
            .get(carrier)
            .and_then(|c| c.get("mode"))
            .and_then(Value::as_str)
            == Some("production");
        let allowed = self.config.production || !self.config.sandbox_outside_production;
        if wants_production && allowed {
            Environment::Production
        } else {
            Environment::Sandbox
        }
    }

    fn books_by_hand(&self, carrier: &str) -> bool {
        self.config
            .carriers
            .get(carrier)
            .and_then(|c| c.get("by_hand"))
            .is_some_and(json::truthy)
    }

    fn carriers(&self) -> Vec<String> {
        let mut names: Vec<String> = self.config.carriers.keys().cloned().collect();
        for name in self.config.rate_cards.keys() {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        names
    }

    fn priced_carriers(&self) -> Vec<String> {
        self.config
            .rate_cards
            .iter()
            .filter(|(_, card)| json::truthy(card))
            .map(|(name, _)| name.clone())
            .collect()
    }
}
