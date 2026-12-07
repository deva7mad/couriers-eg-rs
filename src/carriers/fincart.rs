use std::time::Duration;

use async_trait::async_trait;
use reqwest::Method;
use serde_json::{json, Value};

use super::sideup::flatten;
use super::{from_millis, local_phone, md5_hex, noted, plain_place_name, ALLOW_OPEN_NOTE};
use crate::data::{BookedShipment, Parcel, Quote, ShipmentRequest, ShippingLabel, TrackingUpdate};
use crate::error::{CarrierError, Result};
use crate::http::{CarrierRequest, CarrierResponse};
use crate::json;
use crate::locale::Locale;
use crate::provider::{CarrierContext, ShippingProvider};
use crate::types::{Governorate, TrackingStatus};
use crate::webhook::WebhookRequest;

/// `status:subStatus`, every pair the docs list (setup-your-webhooks, get-order-logs) for delivery,
/// return and exchange orders. A failed attempt's reason comes separately as `rejectionReason`.
const STATUS_MAP: &[(&str, TrackingStatus)] = &[
    ("pending:new", TrackingStatus::Created),
    ("pending:ready", TrackingStatus::Created), // a return, waiting for the courier
    ("pending:duplicate", TrackingStatus::OnHold), // held in Fincart's Action Center
    ("pending:missing area", TrackingStatus::OnHold),
    ("pending:missing tracking", TrackingStatus::OnHold),
    ("processing:picked up", TrackingStatus::PickedUp),
    ("processing:at courier hub", TrackingStatus::InTransit),
    (
        "processing:out for delivery",
        TrackingStatus::OutForDelivery,
    ),
    (
        "processing:out for exchange",
        TrackingStatus::OutForDelivery,
    ),
    ("processing:out for return", TrackingStatus::Returning), // on the way to collect from the shopper
    ("processing:failed attempt", TrackingStatus::DeliveryFailed),
    ("processing:returned to courier", TrackingStatus::Returning), // a return, collected from the shopper
    (
        "processing:exchanged & returned to courier",
        TrackingStatus::Returning,
    ),
    (
        "successful:delivered to customer",
        TrackingStatus::Delivered,
    ),
    ("successful:returned to merchant", TrackingStatus::Returned),
    (
        "successful:exchanged & returned to merchant",
        TrackingStatus::Returned,
    ),
    (
        "unsuccessful:delivery failed & returned to merchant",
        TrackingStatus::Returned,
    ),
    (
        "unsuccessful:delivery failed & returned to merchants",
        TrackingStatus::Returned,
    ), // get-order-logs' spelling
    (
        "unsuccessful:exchange failed & returned to merchant",
        TrackingStatus::Returned,
    ),
    ("unsuccessful:return failed", TrackingStatus::DeliveryFailed),
    ("unsuccessful:problematic", TrackingStatus::OnHold),
    ("cancelled:cancelled", TrackingStatus::Cancelled),
];

/// Fincart (fincart.io), an aggregator: one API books 25+ couriers and Fincart picks the courier
/// itself (`instaShip`), so the courier it chose comes back on the booking. Built from Fincart's API
/// docs (<https://fincart.gitbook.io/fincart-api>, read in full on 2026-12-07). Settings: `base_url`,
/// `api_token`, optional `pickup_location_id`, `webhook_secret`, `service_type`, `label_type`.
///
/// Auth: the merchant portal's access token as the bare `Authorization` value. Pricing: the docs
/// document no pricing endpoint, so quotes come from the rate card (if any).
///
/// Address: Fincart wants its own city and area names (GET /merchant/config/gov, cached a day). Our
/// governorate is matched to Fincart's by name (either language), and the town the shopper typed to
/// one of its areas (the whole name, else the part after "District - "); unmatched, the area named
/// after the governorate stands in, else the booking is refused rather than sent to a guessed area.
///
/// Pickup: every order names the merchant's `pickupLocationId` (`returnLocationId` on a return): the
/// `pickup_location_id` setting, else the default location from GET /merchant/locations (cached a day).
/// Fragile: no flag in the docs, so the waybill note leads the `description` and the `shippingNotes`.
/// Declared value / insurance / weight: no create field in the docs, so nothing is sent.
/// Allow-open: `openPackageAllowed`, which the docs say needs `images` (the products' photos).
///
/// Booking: a 201 can still hold the order back for review in Fincart's Action Center (`orderSubStatus`
/// "duplicate" or "missing tracking", with no courier yet). It is booked all the same; the courier's
/// tracking number (`externalId`) is ours when there is one, else Fincart's `orderCode`.
///
/// TODO(fincart): `courierID` appears only in the bulk-create example and no endpoint lists couriers:
/// a request's `courier` is sent only when it is already a Fincart courier id (24 hex digits).
/// TODO(fincart): the areas list gives `name_en` and `label_en` (they differ); the create examples
/// don't say which one `area` takes. `name_en` is sent: confirm with Fincart.
/// TODO(fincart): the docs' `Authorization` is the bare token everywhere except the
/// set-default-location page (`<publicKey>:<signature>:<nonce>`); the bare token is used here.
pub struct FincartProvider {
    ctx: CarrierContext,
}

impl FincartProvider {
    /// The adapter, with its context.
    pub fn new(ctx: CarrierContext) -> Self {
        Self { ctx }
    }

    /// Fincart's `status:subStatus` codes onto ours.
    pub const STATUS_MAP: &'static [(&'static str, TrackingStatus)] = STATUS_MAP;

    /// A code's status in Fincart's table, without overrides or learning.
    pub fn map_code(code: &str) -> TrackingStatus {
        crate::provider::lookup(STATUS_MAP, code).unwrap_or(TrackingStatus::Unknown)
    }

    fn request(&self, operation: &str, method: Method, path: &str) -> Result<CarrierRequest> {
        Ok(
            CarrierRequest::new(&self.ctx.name, operation, method, self.ctx.url(path)?)
                .header("Authorization", self.ctx.setting("api_token")?),
        )
    }

    async fn book(
        &self,
        request: &ShipmentRequest,
        returning: bool,
        operation: &str,
    ) -> Result<BookedShipment> {
        let Some((city, area)) = self.place(request).await? else {
            return Err(CarrierError::refused(format!(
                "fincart {operation}: no Fincart area matches the shopper's town in governorate '{}'",
                request.governorate.as_deref().unwrap_or("")
            )));
        };
        let cod = if returning {
            0
        } else {
            request.cash_on_delivery.minor
        };
        let allow_open = request.allow_open && !returning;
        let address_line = [
            Some(&request.address_line),
            request.building.as_ref(),
            request.floor.as_ref(),
            request.apartment.as_ref(),
            request.locality.as_ref(),
        ]
        .into_iter()
        .flatten()
        .filter(|part| json::truthy(&json!(part)))
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
        let customer = json!({
            "name": request.receiver_name,
            "phone": local_phone(&request.receiver_phone),
            "address": {"addressLine": address_line, "city": city, "area": area},
            "shippingNotes": noted(&request.waybill_note, if allow_open { ALLOW_OPEN_NOTE } else { "" }, " / "),
            "backupPhone": request.receiver_second_phone.as_deref().filter(|p| !p.is_empty()).map(local_phone),
        });
        let location_key = if returning {
            "returnLocationId"
        } else {
            "pickupLocationId"
        };
        let mut order = serde_json::Map::new();
        order.insert(
            "paymentType".into(),
            json!(if returning {
                "without_cash_refund"
            } else if cod > 0 {
                "with_cash_collection"
            } else {
                "without_cash_collection"
            }),
        );
        order.insert(location_key.into(), json!(self.pickup_location_id().await?));
        order.insert("packageType".into(), json!("parcel"));
        order.insert(
            "amount".into(),
            if cod > 0 {
                json::round2(cod as f64 / 100.0)
            } else {
                json!(0)
            },
        );
        order.insert("noOfItems".into(), json!(request.pieces.max(1)));
        order.insert(
            "description".into(),
            json!(noted(&request.waybill_note, &request.description, " — ")),
        );
        order.insert("openPackageAllowed".into(), json!(allow_open));
        order.insert(
            "images".into(),
            if allow_open && !request.photo_urls.is_empty() {
                json!(request.photo_urls)
            } else {
                Value::Null
            },
        );
        order.insert("referenceNumber".into(), json!(request.reference));
        order.insert(
            "serviceType".into(),
            json!(self
                .ctx
                .optional("service_type")
                .unwrap_or_else(|| "standard".into())),
        );
        let body = json!({
            "instaShip": true,
            "source": "s2s",
            "orderType": if returning { "return" } else { "delivery" },
            "courierID": courier_id(request.courier.as_deref()),
            "customerDetails": json::filter_object(customer.as_object().cloned().unwrap_or_default(), json::not_null),
            "orderDetails": json::filter_object(order, json::not_null),
        });
        let body = json::filter_object(
            body.as_object().cloned().unwrap_or_default(),
            json::not_null,
        );

        let response = self
            .ctx
            .http
            .send(
                self.request(operation, Method::POST, "v4/orders/create")?
                    .body(body),
            )
            .await?;
        let id = response
            .get("data.orderId")
            .filter(|v| json::truthy(v))
            .map(json::to_text);
        let Some(id) = id.filter(|_| !response.failed()) else {
            return Err(self.ctx.refused(&response, operation, errors(&response)));
        };
        let tracking = response
            .text_at("data.externalId")
            .filter(|t| t != "0")
            .or_else(|| response.text_at("data.orderCode").filter(|t| t != "0"))
            .unwrap_or_else(|| request.reference.clone());
        Ok(BookedShipment {
            external_id: Some(id),
            tracking_number: tracking,
            label_url: None,
        })
    }

    /// Fincart's city and area names for the parcel: the governorate by name, then the shopper's town
    /// (or area) among its areas, else the area named after the governorate. `None` when either is missing.
    async fn place(&self, request: &ShipmentRequest) -> Result<Option<(String, String)>> {
        let Some(governorate) = request.governorate.as_deref().and_then(Governorate::parse) else {
            return Ok(None);
        };
        let names = [
            plain_place_name(governorate.label(Locale::En)),
            plain_place_name(governorate.label(Locale::Ar)),
        ];
        let governorates = self.governorates().await?;
        let text = |value: &Value, key: &str| value.get(key).map(json::to_text).unwrap_or_default();
        let Some(city) = governorates.iter().find(|g| {
            [
                plain_place_name(&text(g, "name")),
                plain_place_name(&text(g, "name_ar")),
            ]
            .iter()
            .any(|name| names.contains(name))
        }) else {
            return Ok(None);
        };
        let areas: Vec<Value> = city
            .get("areas")
            .and_then(Value::as_array)
            .map(|areas| {
                areas
                    .iter()
                    .filter(|a| a.get("name_en").is_some_and(|n| !n.is_null()))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let typed = [
            request.locality.clone(),
            request.area.clone(),
            Some(governorate.label(Locale::Ar).to_string()),
            Some(governorate.label(Locale::En).to_string()),
        ];
        for typed in typed.iter().flatten().filter(|t| !t.is_empty()) {
            if let Some(area) = match_area(&areas, typed) {
                return Ok(Some((text(city, "name"), area)));
            }
        }
        Ok(None)
    }

    /// Fincart's governorates with their areas (GET /merchant/config/gov, cached a day). A failed or
    /// empty answer isn't kept.
    async fn governorates(&self) -> Result<Vec<Value>> {
        let key = format!(
            "fincart:governorates:{}",
            md5_hex(&self.ctx.setting("base_url")?)
        );
        if let Some(Value::Array(cached)) = self.ctx.cache.get(&key).await {
            return Ok(cached);
        }
        let response = self
            .ctx
            .http
            .send(self.request("areas", Method::GET, "merchant/config/gov")?)
            .await?;
        let list: Vec<Value> = if response.successful() {
            response
                .get("body.governorates")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter(|g| g.get("name").is_some_and(|n| !n.is_null()))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if !list.is_empty() {
            self.ctx
                .cache
                .put(
                    &key,
                    Value::Array(list.clone()),
                    Some(Duration::from_secs(86_400)),
                )
                .await;
        }
        Ok(list)
    }

    /// The `pickup_location_id` setting, else the merchant's default pickup location
    /// (GET /merchant/locations, cached a day).
    async fn pickup_location_id(&self) -> Result<String> {
        if let Some(id) = self.ctx.optional("pickup_location_id") {
            return Ok(id);
        }
        let key = format!(
            "fincart:pickup-location:{}",
            md5_hex(&format!(
                "{}{}",
                self.ctx.setting("base_url")?,
                self.ctx.setting("api_token")?
            ))
        );
        if let Some(Value::String(cached)) = self.ctx.cache.get(&key).await {
            if !cached.is_empty() {
                return Ok(cached);
            }
        }
        let response = self
            .ctx
            .http
            .send(self.request("pickup_locations", Method::GET, "merchant/locations")?)
            .await?;
        let locations: Vec<Value> = if response.successful() {
            response
                .get("body")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter(|l| l.get("_id").is_some_and(|id| !id.is_null()))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let default = locations
            .iter()
            .find(|l| l.get("is_default") == Some(&Value::Bool(true)))
            .or_else(|| locations.first());
        let Some(id) = default.and_then(|l| l.get("_id")).map(json::to_text) else {
            return Err(CarrierError::refused(
                "fincart pickup: no pickup location (Fincart portal → pickup locations)",
            ));
        };
        self.ctx
            .cache
            .put(
                &key,
                Value::String(id.clone()),
                Some(Duration::from_secs(86_400)),
            )
            .await;
        Ok(id)
    }

    fn order_id<'a>(&self, external_id: Option<&'a str>, operation: &str) -> Result<&'a str> {
        external_id.filter(|id| !id.is_empty()).ok_or_else(|| {
            CarrierError::refused(format!("fincart {operation}: needs the Fincart order id"))
        })
    }
}

/// The area a typed town names: the same name as an area or its label (English or Arabic, spelling
/// evened out), else the same as the part after the dash ("Bab ElLouq" is "Abdeen - Bab ElLouq").
/// Never a partial match.
fn match_area(areas: &[Value], typed: &str) -> Option<String> {
    let needle = plain_place_name(typed);
    if needle.is_empty() {
        return None;
    }
    let text = |area: &Value, key: &str| area.get(key).map(json::to_text).unwrap_or_default();
    let whole = |area: &Value| -> Vec<String> {
        ["name_en", "name_ar", "label_en", "label_ar"]
            .iter()
            .map(|key| plain_place_name(&text(area, key)))
            .collect()
    };
    let part = |area: &Value| -> Vec<String> {
        ["name_en", "name_ar"]
            .iter()
            .map(|key| {
                let name = text(area, key);
                plain_place_name(name.rsplit(" - ").next().unwrap_or(&name))
            })
            .collect()
    };
    areas
        .iter()
        .find(|area| whole(area).contains(&needle))
        .or_else(|| areas.iter().find(|area| part(area).contains(&needle)))
        .map(|area| text(area, "name_en"))
}

/// A Fincart courier id (a 24-hex ObjectId), else nothing: Fincart chooses.
fn courier_id(courier: Option<&str>) -> Option<String> {
    courier
        .filter(|c| c.len() == 24 && c.chars().all(|ch| ch.is_ascii_hexdigit()))
        .map(String::from)
}

/// Fincart's reasons for a refusal (`errors`: ["Invalid Phone"]), which say more than its `message`.
fn errors(response: &CarrierResponse) -> Option<String> {
    let errors = response
        .get("errors")
        .filter(|e| e.is_array() || e.is_object())?;
    let joined = flatten(errors)
        .into_iter()
        .filter(|e| !e.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!joined.is_empty()).then_some(joined)
}

/// "Processing" + "At Courier Hub" (the order) and "processing" + "at courier hub" (the webhook) are one code.
fn status_code(status: Option<&Value>, sub_status: Option<&Value>) -> String {
    let clean = |value: Option<&Value>| {
        value
            .map(json::to_text)
            .unwrap_or_default()
            .trim()
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    format!("{}:{}", clean(status), clean(sub_status))
}

#[async_trait]
impl ShippingProvider for FincartProvider {
    fn name(&self) -> &str {
        &self.ctx.name
    }

    async fn quote(&self, parcel: &Parcel) -> Result<Vec<Quote>> {
        self.ctx.quote_from_rate_card(parcel)
    }

    async fn create_shipment(&self, request: &ShipmentRequest) -> Result<BookedShipment> {
        self.book(request, false, "create").await
    }

    /// `orderType: return`: the courier collects the parcel from the shopper and brings it to
    /// `returnLocationId`, no cash.
    async fn create_return_pickup(&self, request: &ShipmentRequest) -> Result<BookedShipment> {
        self.book(request, true, "create_return").await
    }

    fn books_return_pickups(&self) -> bool {
        true
    }

    /// POST /v4/orders/awb: a PDF, for pending orders only. `label_type` picks paper (A5, Fincart's
    /// default), a6 or thermal.
    async fn get_label(
        &self,
        _tracking_number: &str,
        external_id: Option<&str>,
    ) -> Result<ShippingLabel> {
        let mut filters = serde_json::Map::new();
        filters.insert("ids".into(), json!([self.order_id(external_id, "label")?]));
        if let Some(kind) = self.ctx.optional("label_type") {
            filters.insert("type".into(), json!(kind));
        }
        let request = self
            .request("label", Method::POST, "v4/orders/awb")?
            .body(json!({"filters": filters}));
        let response = self.ctx.http.send(request).await?;
        if response.failed() || !response.bytes().starts_with(b"%PDF") {
            return Err(self.ctx.refused(&response, "label", errors(&response)));
        }
        Ok(ShippingLabel::pdf(response.bytes().to_vec()))
    }

    /// GET /v4/orders/external/{id}: the order's `status` and `subStatus`; a failed attempt's reason is the note.
    async fn track(
        &self,
        tracking_number: &str,
        external_id: Option<&str>,
    ) -> Result<TrackingUpdate> {
        let path = format!(
            "v4/orders/external/{}",
            json::raw_url_encode(self.order_id(external_id, "track")?)
        );
        let response = self
            .ctx
            .http
            .send(self.request("track", Method::GET, &path)?)
            .await?;
        if response.failed()
            || !response
                .get("data")
                .is_some_and(|d| d.is_object() || d.is_array())
        {
            return Err(self.ctx.refused(&response, "track", errors(&response)));
        }
        let code = status_code(response.get("data.status"), response.get("data.subStatus"));
        let note = response
            .get("data.rejectionReason")
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty())
            .map(|r| json::cut(r, 200));
        let status = self.ctx.map_status(&code, STATUS_MAP, note.as_deref());
        Ok(TrackingUpdate {
            note,
            ..TrackingUpdate::new(tracking_number, code, status)
        })
    }

    /// POST /v4/orders/cancel: only while the order is pending at Fincart.
    async fn cancel(&self, _tracking_number: &str, external_id: Option<&str>) -> Result<()> {
        let request = self
            .request("cancel", Method::POST, "v4/orders/cancel")?
            .body(json!({"filters": {"ids": [self.order_id(external_id, "cancel")?]}}));
        let response = self.ctx.http.send(request).await?;
        let status = response.get("data.status");
        if response.failed() || status.is_some_and(|s| s.as_str() != Some("success")) {
            return Err(self.ctx.refused(&response, "cancel", errors(&response)));
        }
        Ok(())
    }

    /// Fincart signs nothing: it sends the Secret Token set on the dashboard's Webhook Details as the
    /// bare `Authorization` header. No secret configured means every call is refused.
    fn verify_webhook(&self, request: &WebhookRequest) -> bool {
        match self.ctx.optional("webhook_secret") {
            Some(secret) => {
                json::constant_time_eq(&secret, request.header("Authorization").unwrap_or(""))
            }
            None => false,
        }
    }

    /// One status per call (choose POST on the dashboard). The parcel is the courier's
    /// `trackingNumber`, else Fincart's `orderNumber`. No event id: the order, its status and
    /// `statusUpdatedDate` (epoch ms) identify one change.
    fn parse_webhook(&self, request: &WebhookRequest) -> Vec<TrackingUpdate> {
        let input = |key: &str| request.input(key);
        let tracking = input("trackingNumber")
            .filter(json::truthy)
            .or_else(|| input("orderNumber"))
            .map(|v| json::to_text(&v))
            .unwrap_or_default();
        let status = input("status")
            .map(|v| json::to_text(&v))
            .unwrap_or_default();
        if tracking.is_empty() || status.is_empty() {
            return Vec::new();
        }
        let code = status_code(input("status").as_ref(), input("subStatus").as_ref());
        let updated = input("statusUpdatedDate");
        let note = [input("rejectionReason"), input("supportNote")]
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().filter(|s| !s.is_empty()).map(String::from))
            .collect::<Vec<_>>()
            .join(" — ");
        let note = (!note.is_empty()).then(|| json::cut(&note, 200));
        let order = input("orderId")
            .filter(json::truthy)
            .map(|v| json::to_text(&v))
            .unwrap_or_else(|| tracking.clone());
        let occurred_at = updated
            .as_ref()
            .and_then(|v| json::to_text(v).parse::<f64>().ok())
            .and_then(|ms| from_millis(ms as i64));
        let ours = self.ctx.map_status(&code, STATUS_MAP, note.as_deref());
        vec![TrackingUpdate {
            occurred_at,
            event_key: Some(format!(
                "{order}:{code}:{}",
                updated.as_ref().map(json::to_text).unwrap_or_default()
            )),
            note,
            ..TrackingUpdate::new(tracking, code, ours)
        }]
    }

    fn status_map(&self) -> &'static [(&'static str, TrackingStatus)] {
        STATUS_MAP
    }
}
