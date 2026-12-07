use std::time::Duration;

use async_trait::async_trait;
use reqwest::Method;
use serde_json::{json, Value};

use super::{local_phone, md5_hex, noted, plain_place_name, ALLOW_OPEN_NOTE};
use crate::data::{BookedShipment, Parcel, Quote, ShipmentRequest, ShippingLabel, TrackingUpdate};
use crate::error::{CarrierError, Result};
use crate::http::{CarrierRequest, CarrierResponse};
use crate::json;
use crate::locale::Locale;
use crate::pricing::SideUpRateCard;
use crate::provider::{CarrierContext, ShippingProvider};
use crate::types::{Governorate, TrackingStatus};
use crate::webhook::WebhookRequest;

/// Our governorate → SideUp's city id (GET /city). Cairo and Giza are one city at SideUp; North Sinai has none.
const CITY_IDS: &[(&str, i64)] = &[
    ("cairo", 30),
    ("giza", 30),
    ("alexandria", 1),
    ("aswan", 18),
    ("asyut", 14),
    ("beheira", 9),
    ("beni_suef", 11),
    ("dakahlia", 6),
    ("damietta", 10),
    ("sharqia", 8),
    ("faiyum", 12),
    ("gharbia", 29),
    ("ismailia", 2),
    ("kafr_el_sheikh", 7),
    ("luxor", 17),
    ("matrouh", 21),
    ("minya", 13),
    ("monufia", 5),
    ("new_valley", 22),
    ("port_said", 3),
    ("qalyubia", 55),
    ("qena", 16),
    ("red_sea", 60),
    ("sohag", 15),
    ("south_sinai", 64),
    ("suez", 4),
];

/// Our courier keys ([`crate::Carrier::couriers`]) → SideUp's courier names (GET /courier).
const COURIERS: &[(&str, &str)] = &[
    ("pdc", "PDC"),
    ("jnt", "Jt"),
    ("fedex", "Fedex"),
    ("aramex", "Aramex"),
    ("mylerz", "Mylerz"),
    ("smsa", "SMSA"),
];

/// `shipment_status` values as the guide names them (create, cancel, and the order list's filter statistics).
const STATUS_MAP: &[(&str, TrackingStatus)] = &[
    ("to_be_assigned", TrackingStatus::Created), // booked, no courier yet
    ("courier_pending", TrackingStatus::Created), // waiting on the courier
    ("to_be_picked", TrackingStatus::Created),   // assigned, waiting for the pickup
    ("ready_to_be_picked", TrackingStatus::Created),
    ("to_be_delivered", TrackingStatus::InTransit), // with the courier
    ("delivered", TrackingStatus::Delivered),
    ("returned", TrackingStatus::Returned),
    ("cancelled", TrackingStatus::Cancelled),
    ("needs_action", TrackingStatus::OnHold), // SideUp asks the merchant to act
];

/// SideUp (eg.sideup.co), an aggregator: one API books PDC, J&T, FedEx, Aramex, Mylerz and SMSA, so
/// the courier is a parameter ([`ShipmentRequest::courier`]) and not another adapter. Built from
/// SideUp's API guide (<https://eg.sideup.co/sideup-api-doc-guide/>, Merchant API) and checked against
/// the live account on 2026-11-24. Settings: `base_url`, `api_token`, optional `default_courier`.
///
/// Auth: the Merchant API token the portal generates, as `Authorization: Bearer`. Pricing: SideUp's
/// price list as our rate card ([`SideUpRateCard`]), one quote per courier.
///
/// Address: every order needs SideUp's `area_id`. Our governorate maps to SideUp's city, and the town
/// the shopper typed is matched to that city's areas (GET /city/{id}/areas, Arabic, cached a day);
/// unmatched, the area named after the governorate stands in (دمياط, القليوبية…), else the booking is
/// refused rather than sent to a guessed area.
///
/// Fragile: SideUp has no fragile flag, so the note leads `item_description` and is the `order_notes`.
/// Declared value / insurance: no per-order field in the guide, so nothing is sent.
///
/// Live, unlike the guide: create answers `data.order_id` with no tracking code (the shipment code
/// stands in as ours); the order list carries the status in words ("To Be Picked"), read here as the
/// guide's snake_case code. Booking with no `courier` on a new account is refused ("zone not Found"),
/// so name one (`default_courier`).
///
/// TODO(sideup): the guide documents no webhooks: poll SideUp parcels with `track`, pushes are refused.
/// TODO(sideup): no single-order read: `track` searches the order list by keyword (shipment code) and
/// picks ours by id; a cancelled order drops out of that list, so tracking one is refused.
pub struct SideUpProvider {
    ctx: CarrierContext,
}

impl SideUpProvider {
    /// The adapter, with its context.
    pub fn new(ctx: CarrierContext) -> Self {
        Self { ctx }
    }

    /// SideUp's codes onto ours.
    pub const STATUS_MAP: &'static [(&'static str, TrackingStatus)] = STATUS_MAP;

    /// A code's status in SideUp's table, without overrides or learning.
    pub fn map_code(code: &str) -> TrackingStatus {
        crate::provider::lookup(STATUS_MAP, code).unwrap_or(TrackingStatus::Unknown)
    }

    fn request(&self, operation: &str, method: Method, path: &str) -> Result<CarrierRequest> {
        Ok(
            CarrierRequest::new(&self.ctx.name, operation, method, self.ctx.url(path)?)
                .bearer(&self.ctx.setting("api_token")?),
        )
    }

    async fn book(
        &self,
        request: &ShipmentRequest,
        returning: bool,
        operation: &str,
    ) -> Result<BookedShipment> {
        let Some(area_id) = self.area_id(request).await? else {
            return Err(CarrierError::refused(format!(
                "sideup {operation}: no SideUp area matches the shopper's town in governorate '{}'",
                request.governorate.as_deref().unwrap_or("")
            )));
        };
        let courier_key = request
            .courier
            .clone()
            .or_else(|| self.ctx.optional("default_courier"))
            .unwrap_or_default();
        let courier = COURIERS
            .iter()
            .find(|(ours, _)| *ours == courier_key)
            .map(|(_, theirs)| *theirs);
        let cod = if returning {
            0
        } else {
            request.cash_on_delivery.minor
        };
        let address = [
            Some(&request.address_line),
            request.building.as_ref(),
            request.floor.as_ref(),
            request.apartment.as_ref(),
            request.locality.as_ref().or(request.area.as_ref()),
        ]
        .into_iter()
        .flatten()
        .filter(|part| json::truthy(&json!(part)))
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
        let body = json!({
            "shipment_code": request.reference,
            "name": request.receiver_name,
            "phone": local_phone(&request.receiver_phone),
            "receiver_extra_phone": request.receiver_second_phone.as_deref().filter(|p| !p.is_empty()).map(local_phone),
            "address": address,
            "area_id": area_id,
            "courier": courier,
            "weight": request.weight_grams.filter(|g| *g > 0).map(|g| json::round2(f64::from(g) / 1000.0)),
            "total_cash_collection": json::round2(cod as f64 / 100.0),
            "zero_cash_collection": cod == 0,
            "item_description": json::cut(&noted(&request.waybill_note, &request.description, " — "), 255),
            "order_notes": noted(&request.waybill_note, if request.allow_open { ALLOW_OPEN_NOTE } else { "" }, " / "),
            "reverse_order": if returning { json!(1) } else { Value::Null },
        });
        let body = json::filter_object(body.as_object().cloned().unwrap_or_default(), json::filled);

        let response = self
            .ctx
            .http
            .send(
                self.request(operation, Method::POST, "order/store")?
                    .body(body),
            )
            .await?;
        // the live API answers `data.order_id` (and no tracking_code until a courier has one); the guide shows `data.id`
        let id = response
            .get("data.order_id")
            .or_else(|| response.get("data.id"))
            .filter(|v| json::truthy(v));
        let Some(id) = id.map(json::to_text) else {
            return Err(self.ctx.refused(&response, operation, errors(&response)));
        };
        if response.failed() {
            return Err(self.ctx.refused(&response, operation, errors(&response)));
        }
        let tracking = response
            .text_at("data.tracking_code")
            .filter(|t| t != "0")
            .or_else(|| response.text_at("data.shipment_code").filter(|t| t != "0"))
            .unwrap_or_else(|| request.reference.clone());
        Ok(BookedShipment {
            external_id: Some(id),
            tracking_number: tracking,
            label_url: None,
        })
    }

    /// SideUp's area for the parcel: the shopper's town (or area) by name among the city's areas, else
    /// the area named after the governorate. `None` when the governorate has no SideUp city or nothing matches.
    async fn area_id(&self, request: &ShipmentRequest) -> Result<Option<i64>> {
        let governorate = request.governorate.as_deref().unwrap_or("");
        let Some(city_id) = CITY_IDS
            .iter()
            .find(|(ours, _)| *ours == governorate)
            .map(|(_, id)| *id)
        else {
            return Ok(None);
        };
        let areas = self.areas(city_id).await?;
        let fallback = Governorate::parse(governorate).map(|g| g.label(Locale::Ar).to_string());
        let typed = [request.locality.clone(), request.area.clone(), fallback];
        for typed in typed.iter().flatten().filter(|t| !t.is_empty()) {
            let needle = plain_place_name(typed);
            if needle.is_empty() {
                continue;
            }
            if let Some((id, _)) = areas
                .iter()
                .find(|(_, name)| plain_place_name(name) == needle)
            {
                return Ok(Some(*id));
            }
        }
        Ok(None)
    }

    /// One city's areas, id → name (GET /city/{id}/areas, cached a day). A failed or empty answer isn't kept.
    async fn areas(&self, city_id: i64) -> Result<Vec<(i64, String)>> {
        let key = format!(
            "sideup:areas:{}",
            md5_hex(&format!("{}{city_id}", self.ctx.setting("base_url")?))
        );
        let read = |list: &Value| -> Vec<(i64, String)> {
            list.as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|area| {
                            let id = area.get("id")?;
                            let id = id.as_i64().or_else(|| json::to_text(id).parse().ok())?;
                            let name = area.get("name").filter(|n| !n.is_null())?;
                            Some((id, json::to_text(name)))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        if let Some(cached) = self.ctx.cache.get(&key).await {
            return Ok(read(&cached));
        }
        let response = self
            .ctx
            .http
            .send(self.request("areas", Method::GET, &format!("city/{city_id}/areas"))?)
            .await?;
        let list = if response.successful() {
            response.get("data").cloned().unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        let areas = read(&list);
        if !areas.is_empty() {
            let keep = Value::Array(
                areas
                    .iter()
                    .map(|(id, name)| json!({"id": id, "name": name}))
                    .collect(),
            );
            self.ctx
                .cache
                .put(&key, keep, Some(Duration::from_secs(86_400)))
                .await;
        }
        Ok(areas)
    }

    fn order_id<'a>(&self, external_id: Option<&'a str>, operation: &str) -> Result<&'a str> {
        external_id.filter(|id| !id.is_empty()).ok_or_else(|| {
            CarrierError::refused(format!("sideup {operation}: needs the SideUp order id"))
        })
    }
}

/// SideUp's reason for a refusal: its validation bag (`errors`: {field: [messages]}) flattened, else
/// the `error` / `status.message` it puts a refusal in, else the messages listed in `data`; `None`
/// leaves it to `message`.
fn errors(response: &CarrierResponse) -> Option<String> {
    if let Some(errors) = response.get("errors").filter(|e| json::truthy(e)) {
        if errors.is_object() || errors.is_array() {
            return Some(flatten(errors).join(" "));
        }
    }
    let error = response
        .get("error")
        .or_else(|| response.get("status.message"));
    if let Some(Value::String(error)) = error {
        if !error.is_empty() {
            return Some(error.clone());
        }
    }
    // a 400 can carry its reason as a list in `data` ("zone not Found , 3 from area: … to area: …": no route)
    match response.get("data") {
        Some(Value::Array(items)) if !items.is_empty() && items.iter().all(Value::is_string) => {
            Some(
                items
                    .iter()
                    .map(json::to_text)
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        }
        _ => None,
    }
}

/// Every leaf of nested lists and objects, as text.
pub(crate) fn flatten(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items.iter().flat_map(flatten).collect(),
        Value::Object(map) => map.values().flat_map(flatten).collect(),
        other => vec![json::to_text(other)],
    }
}

/// "To Be Picked" (the live order list) and "to_be_picked" (the guide) are one code.
fn status_code(status: &str) -> String {
    let lower = status.trim().to_lowercase();
    let mut out = String::new();
    let mut gap = false;
    for c in lower.chars() {
        if c.is_whitespace() || c == '-' {
            gap = true;
        } else {
            if gap {
                out.push('_');
            }
            gap = false;
            out.push(c);
        }
    }
    if gap {
        out.push('_');
    }
    out
}

#[async_trait]
impl ShippingProvider for SideUpProvider {
    fn name(&self) -> &str {
        &self.ctx.name
    }

    /// One quote per courier from the price list ([`SideUpRateCard`]).
    async fn quote(&self, parcel: &Parcel) -> Result<Vec<Quote>> {
        match self.ctx.settings.get("rate_card") {
            Some(card) => Ok(SideUpRateCard::new(card.clone()).quotes(parcel)),
            None => Err(CarrierError::not_implemented("sideup", "quote")),
        }
    }

    async fn create_shipment(&self, request: &ShipmentRequest) -> Result<BookedShipment> {
        self.book(request, false, "create").await
    }

    /// `reverse_order: 1` on the same create call: the courier collects the parcel from the shopper
    /// and brings it back.
    async fn create_return_pickup(&self, request: &ShipmentRequest) -> Result<BookedShipment> {
        self.book(request, true, "create_return").await
    }

    fn books_return_pickups(&self) -> bool {
        true
    }

    /// SideUp's airway bill is an HTML page made to be printed (GET orders/{id}/printSingleBillIframe).
    async fn get_label(
        &self,
        _tracking_number: &str,
        external_id: Option<&str>,
    ) -> Result<ShippingLabel> {
        let path = format!(
            "orders/{}/printSingleBillIframe",
            json::raw_url_encode(self.order_id(external_id, "label")?)
        );
        let response = self
            .ctx
            .http
            .send(self.request("label", Method::GET, &path)?)
            .await?;
        if response.failed() || !response.text().to_lowercase().contains("<html") {
            return Err(self.ctx.refused(&response, "label", None));
        }
        Ok(ShippingLabel::file(response.bytes().to_vec(), "text/html"))
    }

    async fn track(
        &self,
        tracking_number: &str,
        external_id: Option<&str>,
    ) -> Result<TrackingUpdate> {
        let id = self.order_id(external_id, "track")?;
        let request = self
            .request("track", Method::GET, "order")?
            .body(json!({"keyword": tracking_number, "per_page": 10}));
        let response = self.ctx.http.send(request).await?;
        if response.failed() {
            return Err(self.ctx.refused(&response, "track", None));
        }
        let items = response
            .get("data.items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let Some(order) = items.iter().find(|item| {
            item.is_object() && item.get("id").map(json::to_text).as_deref() == Some(id)
        }) else {
            return Err(CarrierError::refused(format!(
                "sideup track: order {id} is not in SideUp's order list"
            )));
        };
        let status = order
            .get("status")
            .or_else(|| order.get("shipment_status"))
            .filter(|v| !v.is_null())
            .map(json::to_text)
            .unwrap_or_default();
        let ours = self.ctx.map_status(&status_code(&status), STATUS_MAP, None);
        Ok(TrackingUpdate::new(tracking_number, status, ours))
    }

    /// Only while the order is to_be_assigned or to_be_picked: once collected, SideUp refuses and a
    /// reverse order is the way back.
    async fn cancel(&self, _tracking_number: &str, external_id: Option<&str>) -> Result<()> {
        let path = format!(
            "orders/{}/cancelNormalOrder",
            json::raw_url_encode(self.order_id(external_id, "cancel")?)
        );
        let response = self
            .ctx
            .http
            .send(self.request("cancel", Method::POST, &path)?)
            .await?;
        if response.failed() {
            return Err(self.ctx.refused(&response, "cancel", errors(&response)));
        }
        Ok(())
    }

    /// The guide documents no webhooks: nothing is accepted.
    fn verify_webhook(&self, _request: &WebhookRequest) -> bool {
        false
    }

    fn parse_webhook(&self, _request: &WebhookRequest) -> Vec<TrackingUpdate> {
        Vec::new()
    }

    fn status_map(&self) -> &'static [(&'static str, TrackingStatus)] {
        STATUS_MAP
    }
}

#[cfg(test)]
mod tests {
    use super::status_code;

    #[test]
    fn status_words_become_the_guides_codes() {
        assert_eq!(status_code("To Be Picked"), "to_be_picked");
        assert_eq!(status_code(" needs-action "), "needs_action");
    }
}
