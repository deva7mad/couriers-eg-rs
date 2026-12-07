//! The one way adapters reach a carrier: a timeout, transient vs refused, and a scrubbed log entry
//! for every call.

use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::header::HeaderMap;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{CarrierError, Result};
use crate::json;
use crate::redactor::Redactor;

/// One HTTP call to a carrier, as [`CarrierHttp`] saw it. `request` and `response` are already
/// scrubbed by [`Redactor`] (no credentials, no receiver details), so the whole thing is safe to store.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CarrierCall {
    /// The carrier's key.
    pub carrier: String,
    /// What the adapter was doing ("create", "track", "areas"…).
    pub operation: String,
    /// The HTTP method.
    pub method: String,
    /// The address (at most 500 characters).
    pub url: String,
    /// What was sent, scrubbed.
    pub request: Option<Value>,
    /// The HTTP status, when the carrier answered.
    pub status_code: Option<u16>,
    /// What came back, scrubbed.
    pub response: Option<Value>,
    /// The connection error when the carrier never answered.
    pub error: Option<String>,
    /// How long it took.
    pub duration_ms: u64,
    /// What [`crate::Couriers::with_reference`] tied the call to (your shipment id, say).
    pub reference: Option<String>,
}

impl CarrierCall {
    /// The carrier didn't answer or answered 4xx/5xx.
    pub fn failed(&self) -> bool {
        self.error.is_some() || self.status_code.map_or(true, |status| status >= 400)
    }
}

/// Where every carrier call is recorded. Implement it to keep calls in a table next to your
/// shipments; any `Fn(&CarrierCall)` closure is one.
pub trait CallLogger: Send + Sync {
    /// Record one call (already scrubbed).
    fn log(&self, call: &CarrierCall);
}

impl<F> CallLogger for F
where
    F: Fn(&CarrierCall) + Send + Sync,
{
    fn log(&self, call: &CarrierCall) {
        self(call)
    }
}

/// Logs nothing (the default).
#[derive(Clone, Copy, Debug, Default)]
pub struct NullCallLogger;

impl CallLogger for NullCallLogger {
    fn log(&self, _call: &CarrierCall) {}
}

/// One request to a carrier, built by an adapter and sent with [`CarrierHttp::send`].
///
/// The body is an object: a GET sends it as the query string, anything else as JSON (or as a form
/// with [`CarrierRequest::form`]). An empty body sends nothing.
#[derive(Clone, Debug)]
pub struct CarrierRequest {
    carrier: String,
    operation: String,
    method: Method,
    url: String,
    headers: Vec<(String, String)>,
    query: Vec<(String, String)>,
    basic: Option<(String, String)>,
    body: Value,
    as_form: bool,
    log_body: Option<Value>,
}

impl CarrierRequest {
    /// A request without a body.
    pub fn new(
        carrier: impl Into<String>,
        operation: impl Into<String>,
        method: Method,
        url: impl Into<String>,
    ) -> Self {
        Self {
            carrier: carrier.into(),
            operation: operation.into(),
            method,
            url: url.into(),
            headers: Vec::new(),
            query: Vec::new(),
            basic: None,
            body: Value::Object(Default::default()),
            as_form: false,
            log_body: None,
        }
    }

    /// Adds a header.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// `Authorization: Bearer <token>`.
    pub fn bearer(self, token: &str) -> Self {
        self.header("Authorization", format!("Bearer {token}"))
    }

    /// HTTP basic auth.
    pub fn basic_auth(mut self, username: impl Into<String>, password: impl Into<String>) -> Self {
        self.basic = Some((username.into(), password.into()));
        self
    }

    /// Adds a query parameter (on top of a GET body).
    pub fn query(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.query.push((name.into(), value.into()));
        self
    }

    /// The body (an object).
    pub fn body(mut self, body: Value) -> Self {
        self.body = body;
        self
    }

    /// Send the body as `application/x-www-form-urlencoded`.
    pub fn form(mut self) -> Self {
        self.as_form = true;
        self
    }

    /// What to log instead of the body (J&T's body is a JSON string inside a form).
    pub fn log_body(mut self, body: Value) -> Self {
        self.log_body = Some(body);
        self
    }
}

/// What a carrier answered, whatever the status (4xx are the adapter's to read).
#[derive(Clone, Debug)]
pub struct CarrierResponse {
    /// The HTTP status.
    pub status: u16,
    headers: HeaderMap,
    body: Vec<u8>,
    json: Option<Value>,
}

impl CarrierResponse {
    /// A response from parts (for tests and custom transports).
    pub fn new(status: u16, headers: HeaderMap, body: Vec<u8>) -> Self {
        let json = serde_json::from_slice(&body).ok();
        Self {
            status,
            headers,
            body,
            json,
        }
    }

    /// The body decoded as JSON, if it is JSON.
    pub fn json(&self) -> Option<&Value> {
        self.json.as_ref()
    }

    /// The value at a dot path into the JSON body ("data.trackingNumber"), `None` when missing or null.
    pub fn get(&self, path: &str) -> Option<&Value> {
        self.json.as_ref().and_then(|json| json::get(json, path))
    }

    /// The text at a dot path, `None` when missing, null or empty.
    pub fn text_at(&self, path: &str) -> Option<String> {
        self.json.as_ref().and_then(|json| json::text(json, path))
    }

    /// The raw body.
    pub fn bytes(&self) -> &[u8] {
        &self.body
    }

    /// The body as text (lossy UTF-8).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// A header's value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    /// 2xx.
    pub fn successful(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// 4xx or 5xx.
    pub fn failed(&self) -> bool {
        self.status >= 400
    }

    /// 4xx.
    pub fn client_error(&self) -> bool {
        (400..500).contains(&self.status)
    }

    /// 5xx.
    pub fn server_error(&self) -> bool {
        self.status >= 500
    }
}

/// The one way adapters reach a carrier: a timeout, and a [`CallLogger`] entry for every call
/// (scrubbed by [`Redactor`]). A carrier that is down, times out, rate-limits us or answers 5xx
/// becomes a transient [`CarrierError`]; anything else comes back as the response for the adapter to
/// read. A SOAP `Client` fault (HTTP 500) is our request's fault: a refusal, not an outage.
///
/// Cheap to clone. A clone made with [`CarrierHttp::with_reference`] tags its log entries.
#[derive(Clone)]
pub struct CarrierHttp {
    client: reqwest::Client,
    logger: Arc<dyn CallLogger>,
    timeout: Duration,
    reference: Option<String>,
}

impl CarrierHttp {
    /// A client logging to `logger`, giving up after `timeout`.
    pub fn new(client: reqwest::Client, logger: Arc<dyn CallLogger>, timeout: Duration) -> Self {
        Self {
            client,
            logger,
            timeout,
            reference: None,
        }
    }

    /// A copy whose calls are logged with this reference (your shipment id).
    pub fn with_reference(&self, reference: Option<String>) -> Self {
        Self {
            reference,
            ..self.clone()
        }
    }

    /// The reference this copy tags its calls with.
    pub fn reference(&self) -> Option<&str> {
        self.reference.as_deref()
    }

    /// Sends the request, logs it, and sorts outages (transient) from answers.
    pub async fn send(&self, request: CarrierRequest) -> Result<CarrierResponse> {
        let CarrierRequest {
            carrier,
            operation,
            method,
            url,
            headers,
            mut query,
            basic,
            body,
            as_form,
            log_body,
        } = request;
        let started = Instant::now();
        let logged_url = json::cut(&url, 500);
        let request_log =
            Some(Redactor::scrub(log_body.as_ref().unwrap_or(&body))).filter(json::truthy);

        let has_body = json::truthy(&body);
        if method == Method::GET && has_body {
            query.extend(json::query_pairs(&body));
        }
        let mut builder = self
            .client
            .request(method.clone(), &url)
            .timeout(self.timeout)
            .header("Accept", "application/json");
        if !query.is_empty() {
            builder = builder.query(&query);
        }
        for (name, value) in &headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        if let Some((username, password)) = &basic {
            builder = builder.basic_auth(username, Some(password));
        }
        if method != Method::GET && has_body {
            builder = if as_form {
                builder
                    .header("Content-Type", "application/x-www-form-urlencoded")
                    .body(form_encode(&json::query_pairs(&body)))
            } else {
                builder.json(&body)
            };
        }

        let outcome = match builder.send().await {
            Ok(response) => {
                let status = response.status().as_u16();
                let headers = response.headers().clone();
                response
                    .bytes()
                    .await
                    .map(|bytes| CarrierResponse::new(status, headers, bytes.to_vec()))
            }
            Err(error) => Err(error),
        };
        let response = match outcome {
            Ok(response) => response,
            Err(error) => {
                let message = error_chain(&error);
                self.log(CarrierCall {
                    carrier: carrier.clone(),
                    operation: operation.clone(),
                    method: method.to_string(),
                    url: logged_url,
                    request: request_log,
                    status_code: None,
                    response: None,
                    error: Some(json::cut(&message, 500)),
                    duration_ms: started.elapsed().as_millis() as u64,
                    reference: self.reference.clone(),
                });
                return Err(CarrierError::down(format!(
                    "{carrier} {operation}: {message}"
                )));
            }
        };

        self.log(CarrierCall {
            carrier: carrier.clone(),
            operation: operation.clone(),
            method: method.to_string(),
            url: logged_url,
            request: request_log,
            status_code: Some(response.status),
            response: response_for_log(&response),
            error: None,
            duration_ms: started.elapsed().as_millis() as u64,
            reference: self.reference.clone(),
        });

        if response.server_error() {
            if let Some(fault) = soap_client_fault(&response.text()) {
                return Err(CarrierError::refused(format!(
                    "{carrier} {operation}: {}",
                    json::cut(&fault, 300)
                )));
            }
        }
        if response.server_error() || response.status == 429 {
            return Err(CarrierError::down(format!(
                "{carrier} {operation}: HTTP {}",
                response.status
            )));
        }
        Ok(response)
    }

    fn log(&self, call: CarrierCall) {
        self.logger.log(&call);
    }
}

fn error_chain(error: &reqwest::Error) -> String {
    let mut message = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

fn response_for_log(response: &CarrierResponse) -> Option<Value> {
    match response.json() {
        Some(json @ (Value::Object(_) | Value::Array(_))) => Some(Redactor::scrub(json)),
        _ if response.bytes().is_empty() => None,
        _ => Some(json!({ "body": Redactor::scrub_text(&response.text()) })),
    }
}

fn form_encode(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}",
                json::raw_url_encode(key),
                json::raw_url_encode(value)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// The fault string of a SOAP fault whose code is `Client` (`<faultcode>soap:Client</faultcode>`).
fn soap_client_fault(body: &str) -> Option<String> {
    let mut rest = body;
    while let Some(start) = find_tag(rest, "faultcode") {
        let after_open = &rest[start..];
        let content_end = after_open.find('<')?;
        let code = &after_open[..content_end];
        let code = code.rsplit(':').next().unwrap_or(code);
        let after_code = &after_open[content_end..];
        if code == "Client" && closes(after_code, "faultcode") {
            let fault_start = find_tag(after_code, "faultstring")?;
            let fault = &after_code[fault_start..];
            let end = fault.find("</")?;
            return Some(decode_entities(&fault[..end]));
        }
        rest = after_code;
    }
    None
}

/// The position right after an opening tag `<name ...>` or `<ns:name ...>`.
fn find_tag(text: &str, name: &str) -> Option<usize> {
    let mut offset = 0;
    while let Some(lt) = text[offset..].find('<') {
        let tag_start = offset + lt + 1;
        let tag = &text[tag_start..];
        let tag_name_end = tag
            .find(|c: char| c == '>' || c.is_whitespace())
            .unwrap_or(tag.len());
        let tag_name = &tag[..tag_name_end];
        let local = tag_name.rsplit(':').next().unwrap_or(tag_name);
        let prefix_ok = tag_name.split_once(':').map_or(true, |(ns, _)| {
            ns.chars().all(|c| c.is_alphanumeric() || c == '_')
        });
        if local == name && prefix_ok && !tag_name.starts_with('/') {
            let close = tag.find('>')?;
            return Some(tag_start + close + 1);
        }
        offset = tag_start;
    }
    None
}

fn closes(text: &str, name: &str) -> bool {
    text.strip_prefix("</").is_some_and(|rest| {
        let end = rest.find('>').unwrap_or(rest.len());
        let tag = &rest[..end];
        tag.rsplit(':').next() == Some(name)
    })
}

fn decode_entities(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::soap_client_fault;

    #[test]
    fn reads_a_soap_client_fault_but_not_a_server_one() {
        let client = "<soap:Envelope><soap:Body><soap:Fault><faultcode>soap:Client</faultcode><faultstring>Invalid ClientID &amp; key</faultstring></soap:Fault></soap:Body></soap:Envelope>";
        let server = "<soap:Fault><faultcode>soap:Server</faultcode><faultstring>Down</faultstring></soap:Fault>";
        assert_eq!(
            soap_client_fault(client).as_deref(),
            Some("Invalid ClientID & key")
        );
        assert_eq!(soap_client_fault(server), None);
        assert_eq!(
            soap_client_fault(
                "<faultcode>Client</faultcode><faultstring xml:lang=\"en\">Bad</faultstring>"
            )
            .as_deref(),
            Some("Bad")
        );
    }
}
