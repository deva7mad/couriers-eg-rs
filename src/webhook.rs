//! Incoming webhooks without a web framework: a plain request in, a status and JSON body out.

use serde_json::{json, Map, Value};

use crate::data::TrackingUpdate;
use crate::json;
use crate::manager::Couriers;
use crate::redactor::Redactor;

/// An incoming HTTP request as any framework hands it over: method, headers, raw body.
///
/// ```
/// use couriers_eg::WebhookRequest;
///
/// let request = WebhookRequest::new("POST", [("Content-Type", "application/json"), ("Authorization", "s3cret")], br#"{"state": 45}"#.to_vec());
/// assert_eq!(request.header("authorization"), Some("s3cret"));
/// assert_eq!(request.input("state"), Some(serde_json::json!(45)));
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebhookRequest {
    /// The HTTP method ("POST").
    pub method: String,
    /// The headers, in any case.
    pub headers: Vec<(String, String)>,
    /// The raw body, exactly as received (signatures are computed over it).
    pub body: Vec<u8>,
}

impl WebhookRequest {
    /// A request from its parts.
    pub fn new<K: Into<String>, V: Into<String>>(
        method: impl Into<String>,
        headers: impl IntoIterator<Item = (K, V)>,
        body: Vec<u8>,
    ) -> Self {
        Self {
            method: method.into(),
            headers: headers
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
            body,
        }
    }

    /// A JSON POST with extra headers (handy in tests).
    pub fn json<K: Into<String>, V: Into<String>>(
        body: &Value,
        headers: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        let mut request = Self::new("POST", headers, body.to_string().into_bytes());
        request
            .headers
            .push(("Content-Type".into(), "application/json".into()));
        request
    }

    /// A header's value, by case-insensitive name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The body read as the input: a JSON body (when it is JSON), else form fields, as an object.
    pub fn all(&self) -> Value {
        let is_json = self
            .header("Content-Type")
            .is_some_and(|t| t.contains("/json") || t.contains("+json"));
        let parsed: Option<Value> = serde_json::from_slice(&self.body).ok();
        match parsed {
            Some(value @ Value::Object(_)) if is_json || !self.looks_like_form() => value,
            _ => {
                let text = String::from_utf8_lossy(&self.body);
                Value::Object(
                    json::form_decode(&text)
                        .into_iter()
                        .map(|(k, v)| (k, Value::String(v)))
                        .collect::<Map<String, Value>>(),
                )
            }
        }
    }

    /// One input field (from the JSON body or the form), `None` when missing or null.
    pub fn input(&self, key: &str) -> Option<Value> {
        json::get(&self.all(), key).cloned()
    }

    fn looks_like_form(&self) -> bool {
        self.header("Content-Type")
            .is_some_and(|t| t.contains("application/x-www-form-urlencoded"))
    }
}

/// What to answer the carrier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebhookResponse {
    /// 200, 401 (verification failed, nothing parsed), 404 (no such carrier) or 405 (not a POST).
    pub status: u16,
    /// The JSON body: the carrier's expected acknowledgement, else `{}`.
    pub body: Value,
}

/// One update a verified push carried. Carriers retry pushes: apply each `update.event_key` once.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackingUpdated {
    /// The carrier's key.
    pub carrier: String,
    /// The update.
    pub update: TrackingUpdate,
    /// The webhook body, scrubbed by [`Redactor`].
    pub payload: Value,
}

impl Couriers {
    /// Handles `POST …/{carrier}` from any web framework: 404 for a carrier it doesn't know, 405 for
    /// anything but POST, 401 when verification fails (nothing is parsed), else calls `on_update` for
    /// each update and answers what the carrier's push protocol expects.
    ///
    /// ```
    /// use couriers_eg::{Config, Couriers, TrackingStatus, WebhookRequest};
    /// use serde_json::json;
    ///
    /// let couriers = Couriers::new(Config::default().set("carriers.bosta.webhook_secret", "bosta-secret"));
    /// let push = WebhookRequest::json(&json!({"_id": "d1", "trackingNumber": "7234", "state": 45, "timeStamp": 1765000000000_u64}), [("Authorization", "bosta-secret")]);
    ///
    /// let mut updates = Vec::new();
    /// let response = couriers.handle_webhook("bosta", &push, |event| updates.push(event));
    ///
    /// assert_eq!(response.status, 200);
    /// assert_eq!(updates[0].update.status, TrackingStatus::Delivered);
    /// assert_eq!(updates[0].update.event_key.as_deref(), Some("d1:45:1765000000000"));
    /// ```
    pub fn handle_webhook(
        &self,
        carrier: &str,
        request: &WebhookRequest,
        mut on_update: impl FnMut(TrackingUpdated),
    ) -> WebhookResponse {
        let refuse = |status: u16| WebhookResponse {
            status,
            body: json!({}),
        };
        if !self.supports(carrier) {
            return refuse(404);
        }
        if !request.method.eq_ignore_ascii_case("POST") {
            return refuse(405);
        }
        let provider = match self.carrier(carrier) {
            Ok(provider) => provider,
            Err(_) => return refuse(404),
        };
        if !provider.verify_webhook(request) {
            return refuse(401);
        }
        let payload = Redactor::scrub(&request.all());
        for update in provider.parse_webhook(request) {
            on_update(TrackingUpdated {
                carrier: carrier.to_string(),
                update,
                payload: payload.clone(),
            });
        }
        WebhookResponse {
            status: 200,
            body: provider
                .webhook_acknowledgement()
                .unwrap_or_else(|| json!({})),
        }
    }
}
