use std::collections::HashMap;

use async_trait::async_trait;
use base64::Engine;
use hmac::{Hmac, Mac};
use reqwest::Method;
use serde_json::{Map, Value};
use sha2::Sha256;

use super::{base64_decode, from_millis, parse_time};
use crate::data::{BookedShipment, Parcel, Quote, ShipmentRequest, ShippingLabel, TrackingUpdate};
use crate::error::{CarrierError, Result};
use crate::http::{CarrierRequest, CarrierResponse};
use crate::json;
use crate::provider::{CarrierContext, ShippingProvider};
use crate::template::Template;
use crate::types::TrackingStatus;
use crate::webhook::WebhookRequest;

/// A courier described entirely in config (`"driver": "config"`): its auth, one entry per operation
/// (method, path and body templates, where the answer is), its status words and its webhook. For
/// the small local couriers whose API is a handful of JSON endpoints.
///
/// The shape, the same as the PHP package's:
///
/// - `base_url` (per environment), `auth`: `{type: none | bearer (token) | header (name, value) |
///   basic (username, password) | query (param, value)}`;
/// - `endpoints.{create, return_pickup, label, track, cancel}`: `method`, `path` (a template),
///   `body` or `query` (templates), `format` (`json` or `form`), and dot paths into the answer:
///   `tracking_number`, `external_id`, `label_url` (create); `type` (`pdf` | `url` | `base64`) with
///   `url` / `content` (label); `status`, `note`, `occurred_at` (track); `error`, `success` (any);
/// - `statuses`: their word → ours, matched case-insensitively;
/// - `webhook`: `secret`, `header`, `scheme` (`secret` | `hmac_sha256` | `hmac_sha256_base64`),
///   `items`, `tracking_number`, `status`, `note`, `occurred_at`, `event_id`, `acknowledgement`.
///
/// Calls go through [`crate::CarrierHttp`] like every adapter (logged, scrubbed, 5xx/429/timeouts
/// transient, 4xx refused). An operation without an endpoint is not implemented.
pub struct ConfigurableProvider {
    ctx: CarrierContext,
}

impl ConfigurableProvider {
    /// The adapter, with its context.
    pub fn new(ctx: CarrierContext) -> Self {
        Self { ctx }
    }

    /// The carrier's word for a status, matched case-insensitively against `statuses`, through the learner.
    pub fn map_status(&self, code: &str, note: Option<&str>) -> TrackingStatus {
        let mut table = HashMap::new();
        if let Some(Value::Object(statuses)) = self.ctx.settings.get("statuses") {
            for (theirs, ours) in statuses {
                if let Some(status) = ours.as_str().and_then(TrackingStatus::parse) {
                    table.insert(theirs.to_lowercase(), status);
                }
            }
        }
        let code = code.to_lowercase();
        let known = table.get(&code).copied();
        self.ctx.learner.map(&self.ctx.name, &code, known, note)
    }

    fn webhook(&self) -> Map<String, Value> {
        self.ctx
            .settings
            .get("webhook")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }

    fn endpoint(&self, operation: &str) -> Result<Map<String, Value>> {
        self.ctx
            .settings
            .get("endpoints")
            .and_then(|endpoints| endpoints.get(operation))
            .and_then(Value::as_object)
            .filter(|endpoint| endpoint.contains_key("path"))
            .cloned()
            .ok_or_else(|| CarrierError::not_implemented(&self.ctx.name, operation))
    }

    fn context(&self, mut values: Map<String, Value>) -> Map<String, Value> {
        values.insert(
            "sender".into(),
            self.ctx
                .settings
                .get("sender")
                .cloned()
                .unwrap_or(Value::Null),
        );
        let settings: Map<String, Value> = self
            .ctx
            .settings
            .as_map()
            .iter()
            .filter(|(key, _)| {
                !matches!(
                    key.as_str(),
                    "auth" | "webhook" | "endpoints" | "statuses" | "rate_card"
                )
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        values.insert("settings".into(), Value::Object(settings));
        values
    }

    fn lookup_context(
        &self,
        tracking_number: &str,
        external_id: Option<&str>,
    ) -> Map<String, Value> {
        let mut values = Map::new();
        values.insert("trackingNumber".into(), tracking_number.into());
        values.insert(
            "externalId".into(),
            external_id.map_or(Value::Null, Value::from),
        );
        self.context(values)
    }

    async fn call(
        &self,
        operation: &str,
        endpoint: &Map<String, Value>,
        context: &Map<String, Value>,
    ) -> Result<CarrierResponse> {
        let base = self
            .ctx
            .optional("base_url")
            .ok_or_else(|| CarrierError::not_configured(&self.ctx.name))?;
        let method = endpoint
            .get("method")
            .map(json::to_text)
            .unwrap_or_else(|| "GET".into())
            .to_uppercase();
        let method = Method::from_bytes(method.as_bytes()).unwrap_or(Method::GET);
        let path = Template::path(
            &endpoint.get("path").map(json::to_text).unwrap_or_default(),
            context,
        );
        let url = format!(
            "{}/{}",
            base.trim_end_matches('/'),
            path.trim_start_matches('/')
        );
        let template = endpoint
            .get("body")
            .filter(|b| !b.is_null())
            .or_else(|| endpoint.get("query").filter(|q| !q.is_null()))
            .cloned()
            .unwrap_or(Value::Object(Map::new()));
        let body = Template::fill(&template, context);

        let mut request = self
            .authenticate(CarrierRequest::new(&self.ctx.name, operation, method, url).body(body))?;
        if endpoint.get("format").and_then(Value::as_str) == Some("form") {
            request = request.form();
        }
        let response = self.ctx.http.send(request).await?;
        if response.client_error() {
            let message = match endpoint.get("error").map(json::to_text) {
                Some(path) => response.get(&path).map(json::to_text).unwrap_or_default(),
                None => response
                    .get("message")
                    .or_else(|| response.get("error"))
                    .map(json::to_text)
                    .unwrap_or_else(|| format!("HTTP {}", response.status)),
            };
            return Err(CarrierError::refused(format!(
                "{} {operation}: {}",
                self.ctx.name,
                json::cut(&message, 300)
            )));
        }
        if let Some(path) = endpoint.get("success").map(json::to_text) {
            if !response.get(&path).is_some_and(json::truthy) {
                let message = response
                    .get("message")
                    .map(json::to_text)
                    .unwrap_or_else(|| "refused".into());
                return Err(CarrierError::refused(format!(
                    "{} {operation}: {}",
                    self.ctx.name,
                    json::cut(&message, 300)
                )));
            }
        }
        Ok(response)
    }

    /// `auth.type`: none, bearer (token), header (name, value), basic (username, password) or query (param, value).
    fn authenticate(&self, request: CarrierRequest) -> Result<CarrierRequest> {
        let auth = self
            .ctx
            .settings
            .get("auth")
            .cloned()
            .unwrap_or(Value::Null);
        let value = |key: &str| -> Result<String> {
            auth.get(key)
                .map(json::to_text)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| CarrierError::not_configured(&self.ctx.name))
        };
        Ok(
            match auth.get("type").and_then(Value::as_str).unwrap_or("none") {
                "bearer" => request.bearer(&value("token")?),
                "header" => request.header(value("name")?, value("value")?),
                "basic" => request.basic_auth(value("username")?, value("password")?),
                "query" => request.query(value("param")?, value("value")?),
                _ => request,
            },
        )
    }

    /// The value at the endpoint's `key` path in the answer; a refusal when it is missing or empty.
    fn read(
        &self,
        response: &CarrierResponse,
        endpoint: &Map<String, Value>,
        key: &str,
        operation: &str,
    ) -> Result<Value> {
        endpoint
            .get(key)
            .map(json::to_text)
            .and_then(|path| response.get(&path).cloned())
            .filter(|value| value.as_str() != Some(""))
            .ok_or_else(|| {
                CarrierError::refused(format!(
                    "{} {operation}: no `{key}` in the answer",
                    self.ctx.name
                ))
            })
    }

    async fn book(&self, operation: &str, request: &ShipmentRequest) -> Result<BookedShipment> {
        let endpoint = self.endpoint(operation)?;
        let context = self.context(Template::booking_context(request));
        let response = self.call(operation, &endpoint, &context).await?;
        let tracking =
            json::to_text(&self.read(&response, &endpoint, "tracking_number", operation)?);
        let at = |key: &str| {
            endpoint
                .get(key)
                .map(json::to_text)
                .and_then(|path| response.get(&path))
                .map(json::to_text)
        };
        Ok(BookedShipment {
            external_id: at("external_id"),
            tracking_number: tracking,
            label_url: at("label_url").filter(|url| !url.is_empty() && url != "0"),
        })
    }
}

fn time(value: Option<&Value>) -> Option<chrono::DateTime<chrono::Utc>> {
    match value? {
        Value::Number(n) => {
            let n = n.as_f64()? as i64;
            from_millis(if n > 9_999_999_999 { n } else { n * 1000 })
        }
        Value::String(text) if !text.is_empty() => match text.trim().parse::<f64>() {
            Ok(n) => {
                let n = n as i64;
                from_millis(if n > 9_999_999_999 { n } else { n * 1000 })
            }
            Err(_) => parse_time(text),
        },
        _ => None,
    }
}

#[async_trait]
impl ShippingProvider for ConfigurableProvider {
    fn name(&self) -> &str {
        &self.ctx.name
    }

    async fn quote(&self, parcel: &Parcel) -> Result<Vec<Quote>> {
        self.ctx.quote_from_rate_card(parcel)
    }

    async fn create_shipment(&self, request: &ShipmentRequest) -> Result<BookedShipment> {
        self.book("create", request).await
    }

    async fn create_return_pickup(&self, request: &ShipmentRequest) -> Result<BookedShipment> {
        self.book("return_pickup", request).await
    }

    fn books_return_pickups(&self) -> bool {
        self.endpoint("return_pickup").is_ok()
    }

    async fn get_label(
        &self,
        tracking_number: &str,
        external_id: Option<&str>,
    ) -> Result<ShippingLabel> {
        let endpoint = self.endpoint("label")?;
        let response = self
            .call(
                "label",
                &endpoint,
                &self.lookup_context(tracking_number, external_id),
            )
            .await?;
        match endpoint
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("pdf")
        {
            "url" => Ok(ShippingLabel::link(json::to_text(
                &self.read(&response, &endpoint, "url", "label")?,
            ))),
            "base64" => {
                let encoded = json::to_text(&self.read(&response, &endpoint, "content", "label")?);
                match base64_decode(&encoded).filter(|bytes| !bytes.is_empty()) {
                    Some(bytes) => Ok(ShippingLabel::pdf(bytes)),
                    None => Err(CarrierError::refused(format!(
                        "{} label: not base64",
                        self.ctx.name
                    ))),
                }
            }
            _ => Ok(ShippingLabel::file(
                response.bytes().to_vec(),
                response
                    .header("Content-Type")
                    .filter(|t| !t.is_empty())
                    .unwrap_or("application/pdf"),
            )),
        }
    }

    async fn track(
        &self,
        tracking_number: &str,
        external_id: Option<&str>,
    ) -> Result<TrackingUpdate> {
        let endpoint = self.endpoint("track")?;
        let response = self
            .call(
                "track",
                &endpoint,
                &self.lookup_context(tracking_number, external_id),
            )
            .await?;
        let code = json::to_text(&self.read(&response, &endpoint, "status", "track")?);
        let at = |key: &str| {
            endpoint
                .get(key)
                .map(json::to_text)
                .and_then(|path| response.get(&path))
        };
        let note = at("note").map(json::to_text).filter(|n| !n.is_empty());
        let status = self.map_status(&code, note.as_deref());
        Ok(TrackingUpdate {
            occurred_at: time(at("occurred_at")),
            note,
            ..TrackingUpdate::new(tracking_number, code, status)
        })
    }

    async fn cancel(&self, tracking_number: &str, external_id: Option<&str>) -> Result<()> {
        let endpoint = self.endpoint("cancel")?;
        self.call(
            "cancel",
            &endpoint,
            &self.lookup_context(tracking_number, external_id),
        )
        .await
        .map(|_| ())
    }

    /// `webhook.scheme`: `secret` (the header equals the secret), `hmac_sha256` (hex HMAC of the raw
    /// body) or `hmac_sha256_base64`. No webhook config (or no secret) refuses every push.
    fn verify_webhook(&self, request: &WebhookRequest) -> bool {
        let hook = self.webhook();
        let secret = hook.get("secret").map(json::to_text).unwrap_or_default();
        let header = hook
            .get("header")
            .map(json::to_text)
            .unwrap_or_else(|| "X-Webhook-Secret".into());
        let given = request.header(&header).unwrap_or("");
        if secret.is_empty() || given.is_empty() {
            return false;
        }
        let signature = || {
            let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
                .expect("HMAC takes a key of any size");
            mac.update(&request.body);
            mac.finalize().into_bytes()
        };
        let expected = match hook
            .get("scheme")
            .and_then(Value::as_str)
            .unwrap_or("secret")
        {
            "hmac_sha256" => json::hex(&signature()),
            "hmac_sha256_base64" => base64::engine::general_purpose::STANDARD.encode(signature()),
            _ => secret.clone(),
        };
        json::constant_time_eq(&expected, given)
    }

    /// `webhook.items` names a list of events in the body; without it the body is one event.
    fn parse_webhook(&self, request: &WebhookRequest) -> Vec<TrackingUpdate> {
        let hook = self.webhook();
        let body = request.all();
        let path = |key: &str, default: &str| {
            hook.get(key)
                .map(json::to_text)
                .unwrap_or_else(|| default.into())
        };
        let events = match hook.get("items").map(json::to_text) {
            Some(items) => json::get(&body, &items)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            None => vec![body.clone()],
        };
        let mut updates = Vec::new();
        for event in &events {
            let text = |key: &str, default: &str| {
                json::get(event, &path(key, default))
                    .map(json::to_text)
                    .unwrap_or_default()
            };
            let tracking = text("tracking_number", "tracking_number");
            let code = text("status", "status");
            if tracking.is_empty() || code.is_empty() {
                continue;
            }
            let optional = |key: &str| {
                hook.get(key)
                    .map(json::to_text)
                    .and_then(|p| json::get(event, &p).cloned())
            };
            let note = optional("note")
                .map(|n| json::to_text(&n))
                .filter(|n| !n.is_empty());
            let at = optional("occurred_at");
            let id = optional("event_id")
                .map(|id| json::to_text(&id))
                .filter(|id| !id.is_empty());
            let at_text = at
                .as_ref()
                .filter(|v| json::is_scalar(v))
                .map(json::to_text)
                .unwrap_or_default();
            let status = self.map_status(&code, note.as_deref());
            updates.push(TrackingUpdate {
                occurred_at: time(at.as_ref()),
                event_key: Some(id.unwrap_or_else(|| format!("{tracking}:{code}:{at_text}"))),
                note,
                ..TrackingUpdate::new(tracking, code, status)
            });
        }
        updates
    }

    fn webhook_acknowledgement(&self) -> Option<Value> {
        self.webhook()
            .get("acknowledgement")
            .filter(|ack| ack.is_object() || ack.is_array())
            .cloned()
    }
}
