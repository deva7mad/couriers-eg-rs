use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use reqwest::Method;
use serde_json::{json, Map, Value};

use super::{base64_decode, major, md5_base64, md5_hex, parse_time};
use crate::data::{BookedShipment, Parcel, Quote, ShipmentRequest, ShippingLabel, TrackingUpdate};
use crate::error::Result;
use crate::http::{CarrierRequest, CarrierResponse};
use crate::json;
use crate::provider::{CarrierContext, ShippingProvider};
use crate::types::TrackingStatus;
use crate::webhook::WebhookRequest;

const PASSWORD_SALT: &str = "jadada236t2";

/// goodsType / itemType ITN7 = "Fragile Items".
const FRAGILE_GOODS: &str = "ITN7";

/// `scanType` as numbered in the trace docs (logistics/query).
const STATUS_MAP: &[(&str, TrackingStatus)] = &[
    ("1", TrackingStatus::PickedUp),        // express mail collection
    ("2", TrackingStatus::InTransit),       // warehouse scanning (disabled)
    ("3", TrackingStatus::InTransit),       // mail scanning
    ("4", TrackingStatus::InTransit),       // arrival scanning
    ("5", TrackingStatus::InTransit),       // out of warehouse
    ("6", TrackingStatus::InTransit),       // inbound
    ("7", TrackingStatus::Unknown),         // proxy revenue scan
    ("8", TrackingStatus::OutForDelivery),  // express take-out (delivery scan)
    ("9", TrackingStatus::InTransit),       // outbound
    ("10", TrackingStatus::Delivered),      // signing for express mail
    ("11", TrackingStatus::DeliveryFailed), // problem scan
    ("12", TrackingStatus::OnHold),         // warehousing of stored parts
    ("13", TrackingStatus::Returned),       // return signature
    ("14", TrackingStatus::Returning),      // return scan
    ("15", TrackingStatus::InTransit),      // forward scan
];

/// J&T Express Egypt, from its open platform docs (<https://open.jtjms-eg.com/#/apiDoc/…>):
/// order/addOrder, order/printOrder, order/cancelOrder, logistics/trace and the
/// logistics/statusFeedback track push. Settings: `base_url`, `api_account`, `private_key`,
/// `customer_code`, `customer_password`, `default_weight` (kg), optional `uuid`, `pay_type`.
///
/// Every call is a form post with one field, `bizContent` (a JSON string), and the headers
/// `apiAccount`, `timestamp` (ms) and `digest` = base64(md5(bizContent . privateKey)). Order calls
/// also carry a business `digest` = base64(md5(customerCode . UPPER(md5(password . "jadada236t2")) . privateKey)).
///
/// Fragile: J&T has no fragile flag, but its goods types include ITN7 "Fragile Items"; insurance is
/// `offerFee` (insured amount, EGP); the declared value goes on the item (`items[].itemValue`).
///
/// TODO(jnt): the trace sample sends `scanType` as text ("Delivery scan") while the field table
/// lists numbers 1–15; the status map maps the documented numbers only — confirm what `scanTypeCode` carries.
/// TODO(jnt): webhook verification recomputes the header digest the way requests are signed; the push
/// docs list the same headers but don't state the check. Confirm with J&T, and how the push URL is registered.
/// TODO(jnt): receiver prov/city/area must match J&T's address list (errors 145003060–62); the adapter
/// sends the governorate's English name and the receiver's city/area — map them via the PCA lookup if refused.
pub struct JntProvider {
    ctx: CarrierContext,
}

impl JntProvider {
    /// The adapter, with its context.
    pub fn new(ctx: CarrierContext) -> Self {
        Self { ctx }
    }

    /// J&T's codes onto ours.
    pub const STATUS_MAP: &'static [(&'static str, TrackingStatus)] = STATUS_MAP;

    /// A code's status in J&T's table, without overrides or learning.
    pub fn map_code(code: &str) -> TrackingStatus {
        crate::provider::lookup(STATUS_MAP, code).unwrap_or(TrackingStatus::Unknown)
    }

    /// J&T's sandbox counts a call toward "joint debugging" only with the account's `?uuid=`
    /// (Sandbox Mgt page); production has no uuid, so the address stays as it is.
    fn url(&self, path: &str) -> Result<String> {
        let url = self.ctx.url(path)?;
        Ok(match self.ctx.optional("uuid") {
            Some(uuid) => format!("{url}?uuid={}", json::raw_url_encode(&uuid)),
            None => url,
        })
    }

    fn business(&self) -> Result<Vec<(&'static str, Value)>> {
        let code = self.ctx.setting("customer_code")?;
        let cipher = md5_hex(&format!(
            "{}{PASSWORD_SALT}",
            self.ctx.setting("customer_password")?
        ))
        .to_uppercase();
        let digest = md5_base64(&format!(
            "{code}{cipher}{}",
            self.ctx.setting("private_key")?
        ));
        Ok(vec![
            ("customerCode", json!(code)),
            ("digest", json!(digest)),
        ])
    }

    async fn call(
        &self,
        operation: &str,
        path: &str,
        biz: Map<String, Value>,
    ) -> Result<CarrierResponse> {
        let filtered = json::filter_object(biz.clone(), json::not_null);
        let content = filtered.to_string();
        let private_key = self.ctx.setting("private_key")?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or_default();
        let request = CarrierRequest::new(&self.ctx.name, operation, Method::POST, self.url(path)?)
            .header("apiAccount", self.ctx.setting("api_account")?)
            .header("digest", md5_base64(&format!("{content}{private_key}")))
            .header("timestamp", timestamp.to_string())
            .body(json!({"bizContent": content}))
            .form()
            .log_body(Value::Object(biz));
        let response = self.ctx.http.send(request).await?;
        if response.failed() || response.get("code").map(json::to_text).as_deref() != Some("1") {
            return Err(self.ctx.refused(&response, operation, None));
        }
        Ok(response)
    }

    fn update(&self, bill_code: &str, scan: &Value) -> TrackingUpdate {
        let code = scan
            .get("scanTypeCode")
            .filter(|v| !v.is_null())
            .or_else(|| scan.get("scanType").filter(|v| !v.is_null()))
            .map(json::to_text)
            .unwrap_or_default();
        let scan_time = scan
            .get("scanTime")
            .filter(|v| !v.is_null())
            .map(json::to_text);
        let status = self.ctx.map_status(&code, STATUS_MAP, None);
        TrackingUpdate {
            occurred_at: scan_time.as_deref().and_then(parse_time),
            event_key: Some(format!(
                "{bill_code}:{code}:{}",
                scan_time.clone().unwrap_or_default()
            )),
            note: scan
                .get("probleDescription")
                .filter(|v| !v.is_null())
                .map(|v| json::cut(&json::to_text(v), 200)),
            ..TrackingUpdate::new(bill_code, code, status)
        }
    }
}

fn scan_time(scan: &Value) -> String {
    scan.get("scanTime").map(json::to_text).unwrap_or_default()
}

fn object(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

#[async_trait]
impl ShippingProvider for JntProvider {
    fn name(&self) -> &str {
        &self.ctx.name
    }

    async fn quote(&self, parcel: &Parcel) -> Result<Vec<Quote>> {
        self.ctx.quote_from_rate_card(parcel)
    }

    async fn create_shipment(&self, request: &ShipmentRequest) -> Result<BookedShipment> {
        let receiver = object(vec![
            ("name", json!(request.receiver_name)),
            ("mobile", json!(request.receiver_phone)),
            (
                "phone",
                json!(request
                    .receiver_second_phone
                    .as_ref()
                    .unwrap_or(&request.receiver_phone)),
            ),
            ("countryCode", json!("EGY")),
            ("prov", json!(request.city)),
            (
                "city",
                json!(request.area.as_ref().unwrap_or(&request.city)),
            ),
            (
                "area",
                json!(request.area.as_ref().unwrap_or(&request.city)),
            ),
            ("street", json!(request.address_line)),
            ("building", json!(request.building)),
            ("floor", json!(request.floor)),
            ("flats", json!(request.apartment)),
            ("longitude", json!(request.longitude)),
            ("latitude", json!(request.latitude)),
        ]);
        let sender = self
            .ctx
            .settings
            .get("sender")
            .cloned()
            .unwrap_or(Value::Null);
        let from_sender = |key: &str| sender.get(key).cloned().unwrap_or(Value::Null);
        let sender = object(vec![
            ("name", from_sender("name")),
            ("mobile", from_sender("phone")),
            ("phone", from_sender("phone")),
            ("countryCode", json!("EGY")),
            ("prov", from_sender("governorate")),
            ("city", from_sender("city")),
            ("area", from_sender("area")),
            ("street", from_sender("address")),
        ]);
        let goods = if request.fragile {
            FRAGILE_GOODS
        } else {
            "ITN6"
        };
        let weight = match request.weight_grams {
            Some(grams) if grams > 0 => json::round2(f64::from(grams) / 1000.0),
            _ => json!(json::to_f64(Some(&json!(self
                .ctx
                .setting("default_weight")?)))),
        };

        let mut biz = self.business()?;
        biz.extend([
            ("txlogisticId", json!(request.reference)),
            // required ("Pay type error" without it). PP_PM: the merchant settles freight monthly with J&T (setting `pay_type`)
            (
                "payType",
                json!(self
                    .ctx
                    .optional("pay_type")
                    .unwrap_or_else(|| "PP_PM".into())),
            ),
            ("expressType", json!("EZ")),
            ("deliveryType", json!("04")),
            ("operateType", json!(1)),
            ("goodsType", json!(goods)),
            ("weight", weight),
            ("totalQuantity", json!(1)),
            ("itemsValue", major(&request.cash_on_delivery)),
            ("priceCurrency", json!("EGP")),
            (
                "offerFee",
                if request.insure {
                    major(&request.declared_value)
                } else {
                    Value::Null
                },
            ),
            ("remark", json!(json::cut(&request.waybill_note, 200))),
            ("sender", json::filter_object(sender, json::truthy)),
            ("receiver", json::filter_object(receiver, json::filled)),
            (
                "items",
                json!([{
                    "itemType": goods,
                    "itemName": json::cut(&request.description, 100),
                    "number": 1,
                    "itemValue": major(&request.declared_value),
                    "priceCurrency": "EGP",
                    "desc": json::cut(&request.waybill_note, 200),
                }]),
            ),
        ]);

        let response = self.call("create", "order/addOrder", object(biz)).await?;
        let bill_code = response.text_at("data.billCode").unwrap_or_default();
        if bill_code.is_empty() {
            return Err(self.ctx.refused(&response, "create", None));
        }
        // txlogisticId is what cancelOrder takes: kept as the external id
        Ok(BookedShipment {
            external_id: Some(request.reference.clone()),
            tracking_number: bill_code,
            label_url: None,
        })
    }

    async fn get_label(
        &self,
        tracking_number: &str,
        _external_id: Option<&str>,
    ) -> Result<ShippingLabel> {
        // printSize is required ("printSize not null"); 1 = the 100×150 mm label
        let mut biz = self.business()?;
        biz.extend([
            ("billCode", json!(tracking_number)),
            ("printSize", json!("1")),
        ]);
        let response = self.call("label", "order/printOrder", object(biz)).await?;
        let pdf = response
            .text_at("data.base64EncodeContent")
            .and_then(|encoded| base64_decode(&encoded))
            .filter(|pdf| !pdf.is_empty());
        match pdf {
            Some(pdf) => Ok(ShippingLabel::pdf(pdf)),
            None => Err(self.ctx.refused(&response, "label", None)),
        }
    }

    async fn track(
        &self,
        tracking_number: &str,
        _external_id: Option<&str>,
    ) -> Result<TrackingUpdate> {
        let response = self
            .call(
                "track",
                "logistics/trace",
                object(vec![("billCodes", json!(tracking_number))]),
            )
            .await?;
        let mut details = response
            .get("data.0.details")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        details.sort_by_key(|scan| std::cmp::Reverse(scan_time(scan)));
        match details.first() {
            Some(latest) => Ok(self.update(tracking_number, latest)),
            None => Ok(TrackingUpdate::new(
                tracking_number,
                "",
                TrackingStatus::Created,
            )),
        }
    }

    async fn cancel(&self, tracking_number: &str, external_id: Option<&str>) -> Result<()> {
        let mut biz = self.business()?;
        biz.extend([
            ("orderType", json!(2)),
            (
                "txlogisticId",
                json!(external_id.unwrap_or(tracking_number)),
            ),
            ("reason", json!("Cancelled by merchant")),
        ]);
        self.call("cancel", "order/cancelOrder", object(biz))
            .await
            .map(|_| ())
    }

    /// Recomputes the header digest over the pushed bizContent (see the TODO above).
    fn verify_webhook(&self, request: &WebhookRequest) -> bool {
        let content = request
            .input("bizContent")
            .map(|v| json::to_text(&v))
            .unwrap_or_default();
        let digest = request.header("digest").unwrap_or("");
        match self.ctx.optional("private_key") {
            Some(key) if !content.is_empty() && !digest.is_empty() => {
                json::constant_time_eq(&md5_base64(&format!("{content}{key}")), digest)
            }
            _ => false,
        }
    }

    /// A track push: one bizContent with the waybill and its scans; each scan is one update.
    fn parse_webhook(&self, request: &WebhookRequest) -> Vec<TrackingUpdate> {
        let content = request
            .input("bizContent")
            .and_then(|v| serde_json::from_str::<Value>(&json::to_text(&v)).ok())
            .unwrap_or(Value::Null);
        let bill_code = content
            .get("billCode")
            .map(json::to_text)
            .unwrap_or_default();
        if bill_code.is_empty() {
            return Vec::new();
        }
        let mut details = content
            .get("details")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        details.sort_by_key(scan_time);
        details
            .iter()
            .map(|scan| self.update(&bill_code, scan))
            .collect()
    }

    /// J&T's push protocol expects exactly this reply (logistics/statusFeedback).
    fn webhook_acknowledgement(&self) -> Option<Value> {
        Some(json!({"code": "1", "msg": "success", "data": "SUCCESS"}))
    }

    fn status_map(&self) -> &'static [(&'static str, TrackingStatus)] {
        STATUS_MAP
    }
}
