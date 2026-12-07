use async_trait::async_trait;
use chrono::{Datelike, NaiveDate, Utc};
use reqwest::Method;
use serde_json::{json, Map, Value};

use super::{base64_decode, from_millis, major, md5_hex, noted, plain_place_name, ALLOW_OPEN_NOTE};
use crate::data::{
    BookedShipment, Parcel, PickupRequest, PickupState, Quote, ShipmentRequest, ShippingLabel,
    TrackingUpdate,
};
use crate::error::{CarrierError, Result};
use crate::http::{CarrierRequest, CarrierResponse};
use crate::json;
use crate::provider::{CarrierContext, SchedulesPickups, ShippingProvider};
use crate::types::{PickupStatus, TrackingStatus};
use crate::webhook::WebhookRequest;

/// `type` 10 = Deliver (CD).
const TYPE_DELIVER: i64 = 10;
/// `type` 25 = CRP, customer return pickup (CD).
const TYPE_RETURN_PICKUP: i64 = 25;

/// A pickup request's `state` that means the courier came.
const PICKUP_DONE: &[&str] = &["Picked up", "Picked Up", "Received at warehouse"];
/// A pickup request's `state` that means it is off.
const PICKUP_OFF: &[&str] = &["Canceled", "Cancelled", "Exception", "Failed"];

/// Our governorate → Bosta's city `code` (GET /cities).
const CITY_CODES: &[(&str, &str)] = &[
    ("cairo", "EG-01"),
    ("alexandria", "EG-02"),
    ("beheira", "EG-04"),
    ("dakahlia", "EG-05"),
    ("qalyubia", "EG-06"),
    ("gharbia", "EG-07"),
    ("kafr_el_sheikh", "EG-08"),
    ("monufia", "EG-09"),
    ("sharqia", "EG-10"),
    ("ismailia", "EG-11"),
    ("suez", "EG-12"),
    ("port_said", "EG-13"),
    ("damietta", "EG-14"),
    ("faiyum", "EG-15"),
    ("beni_suef", "EG-16"),
    ("asyut", "EG-17"),
    ("sohag", "EG-18"),
    ("minya", "EG-19"),
    ("qena", "EG-20"),
    ("aswan", "EG-21"),
    ("luxor", "EG-22"),
    ("red_sea", "EG-23"),
    ("new_valley", "EG-24"),
    ("giza", "EG-25"),
    ("south_sinai", "EG-26"),
    ("north_sinai", "EG-27"),
    ("matrouh", "EG-28"),
];

/// Bosta's `state` codes, as listed in get-delivery-status-via-webhook.
const STATUS_MAP: &[(&str, TrackingStatus)] = &[
    ("10", TrackingStatus::Created),        // Pickup requested (New)
    ("11", TrackingStatus::Created),        // Waiting for route
    ("20", TrackingStatus::Created),        // Route assigned
    ("21", TrackingStatus::PickedUp),       // Picked up from business
    ("22", TrackingStatus::Returning),      // Picking up from consignee (return / exchange leg)
    ("23", TrackingStatus::Returning),      // Picked up from consignee
    ("24", TrackingStatus::InTransit),      // Received at warehouse
    ("25", TrackingStatus::InTransit),      // Fulfilled
    ("30", TrackingStatus::InTransit),      // In transit between hubs
    ("40", TrackingStatus::Unknown),        // Picking up (cash collection orders only: never ours)
    ("41", TrackingStatus::OutForDelivery), // Picked up (out for delivery / out for return)
    ("45", TrackingStatus::Delivered),
    ("46", TrackingStatus::Returned),       // Returned to business
    ("47", TrackingStatus::DeliveryFailed), // Exception (exceptionCode says why)
    ("48", TrackingStatus::Cancelled),      // Terminated
    ("49", TrackingStatus::Cancelled),      // Canceled
    ("60", TrackingStatus::Returned),       // Returned to stock
    ("100", TrackingStatus::Lost),
    ("101", TrackingStatus::Damaged),
    ("102", TrackingStatus::OnHold),  // Investigation
    ("103", TrackingStatus::OnHold),  // Awaiting your action
    ("104", TrackingStatus::Unknown), // Archived
    ("105", TrackingStatus::OnHold),  // On hold
];

/// Bosta, from its official OpenAPI spec (<https://docs.bosta.co/api/api.yaml>, v2.0.0) and how-to
/// pages. Auth: the API key itself in `Authorization` (Dashboard → Settings → API Integration;
/// cancelling needs a Full Access key). Settings: `base_url`, `api_key`, optional
/// `business_location_id`, `webhook_secret`.
///
/// Fragile: Bosta has no fragile flag on a delivery (`hasFragileItems` exists only on pickup
/// requests), so the fragile note travels in `notes` and the package description. Insurance is a
/// business-level plan at Bosta; per parcel the declared value goes in `goodsInfo.amount`.
///
/// Sandbox: Bosta staging (stg-app.bosta.co, from Bosta's own PHP SDK); ask Bosta for a staging key.
/// Allow-open-on-delivery is sent as `allowToOpenPackage`, which Bosta accepts only with
/// `deliveryImages` (1–10 photo URLs: the products' photos). The instruction also stays in `notes`.
///
/// Address: Bosta wants a district on every drop-off (`districtId`, or `districtName` with `cityId`).
/// Our governorate maps to Bosta's city by its code (GET /cities), and the town the shopper typed is
/// matched to that city's districts (GET /cities/{cityId}/districts, Arabic or English, cached a day);
/// unmatched, it goes as `districtName` with the `cityId`.
///
/// TODO(bosta): the JSON key holding the mass-AWB base64 PDF isn't in the spec; `get_label` reads
/// `data` and checks it decodes to a PDF — confirm against a real response.
pub struct BostaProvider {
    ctx: CarrierContext,
}

impl BostaProvider {
    /// The adapter, with its context.
    pub fn new(ctx: CarrierContext) -> Self {
        Self { ctx }
    }

    /// Bosta's codes onto ours.
    pub const STATUS_MAP: &'static [(&'static str, TrackingStatus)] = STATUS_MAP;

    /// A code's status in Bosta's table, without overrides or learning.
    pub fn map_code(code: &str) -> TrackingStatus {
        crate::provider::lookup(STATUS_MAP, code).unwrap_or(TrackingStatus::Unknown)
    }

    fn request(&self, operation: &str, method: Method, path: &str) -> Result<CarrierRequest> {
        Ok(
            CarrierRequest::new(&self.ctx.name, operation, method, self.ctx.url(path)?)
                .header("Authorization", self.ctx.setting("api_key")?),
        )
    }

    async fn book(
        &self,
        request: &ShipmentRequest,
        kind: i64,
        operation: &str,
    ) -> Result<BookedShipment> {
        let name = request.receiver_name.trim();
        let (first, last) = match name.split_once(' ') {
            Some((first, last)) => (first.to_string(), Some(last.to_string())),
            None => (name.to_string(), None),
        };
        let returning = kind == TYPE_RETURN_PICKUP;
        let mut address = Map::new();
        address.insert("firstLine".into(), json!(request.address_line));
        address.insert("secondLine".into(), json!(request.area));
        address.insert("city".into(), json!(request.city));
        for (key, value) in self.district(request).await? {
            address.insert(key, value);
        }
        address.insert("buildingNumber".into(), json!(request.building));
        address.insert("floor".into(), json!(request.floor));
        address.insert("apartment".into(), json!(request.apartment));
        let receiver = json!({
            "firstName": first, "lastName": last, "phone": request.receiver_phone, "secondPhone": request.receiver_second_phone,
        });
        let receiver = json::filter_object(
            receiver.as_object().cloned().unwrap_or_default(),
            json::truthy,
        );
        let allow_open = request.allow_open && !returning;

        let body = json!({
            "type": kind,
            "cod": if returning { json!(0) } else { major(&request.cash_on_delivery) },
            "specs": {"packageType": "Parcel", "packageDetails": {
                "itemsCount": request.pieces,
                "description": json::cut(&noted(&request.waybill_note, &request.description, " — "), 500),
            }},
            "dropOffAddress": json::filter_object(address, json::filled),
            "receiver": receiver,
            "notes": noted(&request.waybill_note, if request.allow_open { ALLOW_OPEN_NOTE } else { "" }, " / "),
            "returnNotes": if returning && !request.waybill_note.is_empty() { json!(request.waybill_note) } else { Value::Null },
            "businessReference": request.reference,
            "goodsInfo": {"amount": major(&request.declared_value)},
            // printed on the AWB as "Open package"; Bosta refuses it without 1–10 photos of what is inside (errorCode 2150)
            "allowToOpenPackage": if allow_open { json!(true) } else { Value::Null },
            "deliveryImages": if allow_open && !request.photo_urls.is_empty() {
                json!([{"type": "ALLOW_TO_OPEN_THE_PACKAGE", "images": request.photo_urls.iter().take(10).collect::<Vec<_>>()}])
            } else { Value::Null },
            "businessLocationId": self.ctx.optional("business_location_id"),
        });
        let body = json::filter_object(
            body.as_object().cloned().unwrap_or_default(),
            json::not_null,
        );

        let response = self
            .ctx
            .http
            .send(
                self.request(operation, Method::POST, "deliveries?apiVersion=1")?
                    .body(body),
            )
            .await?;
        let tracking = response
            .get("data.trackingNumber")
            .filter(|v| json::truthy(v));
        if response.failed()
            || response.get("success") == Some(&Value::Bool(false))
            || tracking.is_none()
        {
            return Err(self.ctx.refused(&response, operation, None));
        }
        Ok(BookedShipment {
            external_id: Some(
                response
                    .get("data._id")
                    .map(json::to_text)
                    .unwrap_or_default(),
            ),
            tracking_number: tracking.map(json::to_text).unwrap_or_default(),
            label_url: None,
        })
    }

    /// The district part of a drop-off address: Bosta's `districtId` when the shopper's town (or area)
    /// matches one of the city's districts, else their town as `districtName` with the `cityId`.
    async fn district(&self, request: &ShipmentRequest) -> Result<Vec<(String, Value)>> {
        let Some(city_id) = self.city_id(request.governorate.as_deref()).await? else {
            return Ok(Vec::new());
        };
        let districts = self.districts(&city_id).await?;
        for typed in [&request.locality, &request.area]
            .into_iter()
            .flatten()
            .filter(|t| !t.is_empty())
        {
            if let Some(id) = match_district(&districts, typed) {
                return Ok(vec![("districtId".into(), json!(id))]);
            }
        }
        let name = [&request.locality, &request.area]
            .into_iter()
            .flatten()
            .find(|t| !t.is_empty())
            .cloned()
            .unwrap_or_else(|| request.city.clone());
        Ok(vec![
            ("districtName".into(), json!(name)),
            ("cityId".into(), json!(city_id)),
        ])
    }

    /// Bosta's id for our governorate, by its city code (GET /cities, cached a day).
    async fn city_id(&self, governorate: Option<&str>) -> Result<Option<String>> {
        let Some(code) = governorate
            .and_then(|g| CITY_CODES.iter().find(|(ours, _)| *ours == g))
            .map(|(_, code)| *code)
        else {
            return Ok(None);
        };
        let key = format!("bosta:cities:{}", md5_hex(&self.ctx.setting("base_url")?));
        let cities = self
            .lookup(&key, "cities", "cities", |json| {
                let list = json.get("data")?.get("list")?.as_array()?;
                let mut map = Map::new();
                for city in list {
                    if let (Some(code), Some(id)) = (city.get("code"), city.get("_id")) {
                        map.insert(json::to_text(code), id.clone());
                    }
                }
                Some(Value::Object(map))
            })
            .await?;
        Ok(cities.get(code).map(json::to_text))
    }

    /// One city's districts (GET /cities/{cityId}/districts, cached a day), those Bosta delivers to.
    async fn districts(&self, city_id: &str) -> Result<Vec<Value>> {
        let key = format!(
            "bosta:districts:{}",
            md5_hex(&format!("{}{city_id}", self.ctx.setting("base_url")?))
        );
        let list = self
            .lookup(
                &key,
                "districts",
                &format!("cities/{city_id}/districts"),
                |json| {
                    let list = json.get("data")?.as_array()?;
                    Some(Value::Array(
                        list.iter()
                            .filter(|d| {
                                d.is_object()
                                    && d.get("dropOffAvailability") != Some(&Value::Bool(false))
                                    && d.get("districtId").is_some_and(|id| !id.is_null())
                            })
                            .cloned()
                            .collect(),
                    ))
                },
            )
            .await?;
        Ok(list.as_array().cloned().unwrap_or_default())
    }

    /// A reference list from Bosta, kept a day. A failed or odd answer isn't kept and reads as empty:
    /// the booking then goes without the district and Bosta says what it misses.
    async fn lookup(
        &self,
        key: &str,
        operation: &str,
        path: &str,
        read: impl Fn(&Value) -> Option<Value>,
    ) -> Result<Value> {
        if let Some(cached) = self
            .ctx
            .cache
            .get(key)
            .await
            .filter(|v| v.is_object() || v.is_array())
        {
            return Ok(cached);
        }
        let response = self
            .ctx
            .http
            .send(self.request(operation, Method::GET, path)?)
            .await?;
        let list = if response.successful() {
            response.json().and_then(&read)
        } else {
            None
        };
        match list.filter(json::truthy) {
            Some(list) => {
                self.ctx
                    .cache
                    .put(
                        key,
                        list.clone(),
                        Some(std::time::Duration::from_secs(86_400)),
                    )
                    .await;
                Ok(list)
            }
            None => Ok(Value::Array(Vec::new())),
        }
    }

    fn checked(&self, response: CarrierResponse, operation: &str) -> Result<CarrierResponse> {
        if response.failed() || response.get("success") == Some(&Value::Bool(false)) {
            return Err(self.ctx.refused(&response, operation, None));
        }
        Ok(response)
    }

    fn read_pickup(&self, row: &Value) -> Option<PickupState> {
        let id = row.get("_id").map(json::to_text).unwrap_or_default();
        if id.is_empty() {
            return None;
        }
        let state = row.get("state").map(json::to_text).unwrap_or_default();
        let status = if PICKUP_DONE.contains(&state.as_str()) {
            PickupStatus::PickedUp
        } else if PICKUP_OFF.contains(&state.as_str()) {
            PickupStatus::Cancelled
        } else {
            PickupStatus::Requested // Requested, Route Assigned, Picking up…: still to come
        };
        let date = row
            .get("scheduledDate")
            .and_then(|d| self.pickup_date(d))
            .or_else(|| {
                row.get("initialScheduledDate")
                    .and_then(|d| self.pickup_date(d))
            });
        Some(PickupState {
            id,
            status,
            carrier_state: state,
            date,
            time_slot: row
                .get("scheduledTimeSlot")
                .filter(|v| !v.is_null())
                .map(json::to_text),
        })
    }

    /// A day as Bosta writes it: "2026-12-08", "2026-12-08T00:00:00.000Z", "12-08-2026, 03:00:00"
    /// (month first) or "Mon, 25 Oct." (the spec's example, the coming one).
    fn pickup_date(&self, value: &Value) -> Option<NaiveDate> {
        let text = json::to_text(value);
        let text = text.trim();
        let digits = |range: std::ops::Range<usize>| -> Option<u32> {
            let part = text.get(range)?;
            part.chars()
                .all(|c| c.is_ascii_digit())
                .then(|| part.parse().ok())?
        };
        let dash = |i: usize| text.as_bytes().get(i) == Some(&b'-');
        if dash(4) && dash(7) {
            return NaiveDate::from_ymd_opt(digits(0..4)? as i32, digits(5..7)?, digits(8..10)?);
        }
        if dash(2) && dash(5) {
            return NaiveDate::from_ymd_opt(digits(6..10)? as i32, digits(0..2)?, digits(3..5)?);
        }
        let (weekday, rest) = text.split_once(", ")?;
        if weekday.chars().count() != 3 {
            return None;
        }
        let mut words = rest.split(' ');
        let day: u32 = words.next()?.parse().ok()?;
        let month = words.next()?.get(0..3)?.to_lowercase();
        let month = [
            "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
        ]
        .iter()
        .position(|m| *m == month)? as u32
            + 1;
        let today = Utc::now().with_timezone(&self.ctx.utc_offset).date_naive();
        let date = NaiveDate::from_ymd_opt(today.year(), month, day)?;
        if date < today {
            NaiveDate::from_ymd_opt(today.year() + 1, month, day)
        } else {
            Some(date)
        }
    }

    /// The business location the courier collects from: `business_location_id` when set, else
    /// Bosta's default (GET /pickup-locations, cached a day).
    async fn business_location_id(&self) -> Result<String> {
        if let Some(id) = self.ctx.optional("business_location_id") {
            return Ok(id);
        }
        let key = format!(
            "bosta:pickup-locations:{}",
            md5_hex(&format!(
                "{}{}",
                self.ctx.setting("base_url")?,
                self.ctx.setting("api_key")?
            ))
        );
        let locations = self
            .lookup(&key, "pickup_locations", "pickup-locations", |json| {
                Some(Value::Array(
                    json.get("data")?.get("list")?.as_array()?.clone(),
                ))
            })
            .await?;
        let locations = locations.as_array().cloned().unwrap_or_default();
        let default = locations
            .iter()
            .find(|l| l.is_object() && l.get("isDefault").is_some_and(json::truthy))
            .or_else(|| locations.first());
        default
            .and_then(|l| l.get("_id"))
            .filter(|id| !id.is_null())
            .map(json::to_text)
            .ok_or_else(|| {
                CarrierError::refused(
                    "bosta pickup: no business location (Bosta → Settings → Locations)",
                )
            })
    }
}

#[async_trait]
impl ShippingProvider for BostaProvider {
    fn name(&self) -> &str {
        &self.ctx.name
    }

    async fn quote(&self, parcel: &Parcel) -> Result<Vec<Quote>> {
        self.ctx.quote_from_rate_card(parcel)
    }

    async fn create_shipment(&self, request: &ShipmentRequest) -> Result<BookedShipment> {
        self.book(request, TYPE_DELIVER, "create").await
    }

    /// A customer return pickup (CRP, `type` 25): the courier collects the returned parcel from the
    /// shopper and brings it back. No money changes hands at the door (`cod` 0: refund the shopper
    /// yourself); the waybill note goes in `returnNotes`.
    ///
    /// TODO(bosta): confirm in sandbox that a CRP takes the shopper's address in `dropOffAddress`
    /// and returns to `businessLocationId` / `returnAddress`.
    async fn create_return_pickup(&self, request: &ShipmentRequest) -> Result<BookedShipment> {
        self.book(request, TYPE_RETURN_PICKUP, "create_return")
            .await
    }

    fn books_return_pickups(&self) -> bool {
        true
    }

    async fn get_label(
        &self,
        tracking_number: &str,
        _external_id: Option<&str>,
    ) -> Result<ShippingLabel> {
        let body =
            json!({"trackingNumbers": tracking_number, "requestedAwbType": "A6", "lang": "en"});
        let response = self
            .ctx
            .http
            .send(
                self.request("label", Method::POST, "deliveries/mass-awb")?
                    .body(body),
            )
            .await?;
        if response.failed() {
            return Err(self.ctx.refused(&response, "label", None));
        }
        let pdf = response
            .get("data")
            .and_then(Value::as_str)
            .and_then(base64_decode);
        match pdf {
            Some(pdf) if pdf.starts_with(b"%PDF") => Ok(ShippingLabel::pdf(pdf)),
            _ => Err(CarrierError::refused(
                "bosta label: response did not carry a base64 PDF in `data` (see BostaProvider TODO)",
            )),
        }
    }

    async fn track(
        &self,
        tracking_number: &str,
        _external_id: Option<&str>,
    ) -> Result<TrackingUpdate> {
        let path = format!(
            "deliveries/business/{}",
            json::raw_url_encode(tracking_number)
        );
        let response = self
            .ctx
            .http
            .send(self.request("track", Method::GET, &path)?)
            .await?;
        if response.failed() {
            return Err(self.ctx.refused(&response, "track", None));
        }
        let code = response
            .get("data.state.code")
            .or_else(|| response.get("state.code"))
            .map(json::to_text)
            .unwrap_or_default();
        let status = self.ctx.map_status(&code, STATUS_MAP, None);
        Ok(TrackingUpdate::new(tracking_number, code, status))
    }

    async fn cancel(&self, tracking_number: &str, _external_id: Option<&str>) -> Result<()> {
        let path = format!(
            "deliveries/business/{}/terminate",
            json::raw_url_encode(tracking_number)
        );
        let response = self
            .ctx
            .http
            .send(self.request("cancel", Method::DELETE, &path)?)
            .await?;
        self.checked(response, "cancel").map(|_| ())
    }

    /// Bosta signs nothing: it sends back the Authorization value set on the dashboard's webhook.
    /// No secret configured means every call is refused.
    fn verify_webhook(&self, request: &WebhookRequest) -> bool {
        match self.ctx.optional("webhook_secret") {
            Some(secret) => {
                json::constant_time_eq(&secret, request.header("Authorization").unwrap_or(""))
            }
            None => false,
        }
    }

    /// Fired on status changes only (not on creation). No event id: the key is the delivery, its
    /// state and Bosta's `timeStamp` (epoch ms), which together identify one change.
    fn parse_webhook(&self, request: &WebhookRequest) -> Vec<TrackingUpdate> {
        let input = |key: &str| request.input(key);
        let tracking = input("trackingNumber")
            .map(|v| json::to_text(&v))
            .unwrap_or_default();
        let state = input("state")
            .map(|v| json::to_text(&v))
            .unwrap_or_default();
        if tracking.is_empty() || state.is_empty() {
            return Vec::new();
        }
        let timestamp = input("timeStamp");
        let occurred_at = timestamp
            .as_ref()
            .and_then(|v| json::to_text(v).parse::<f64>().ok())
            .and_then(|ms| from_millis(ms as i64));
        let id = input("_id")
            .filter(json::truthy)
            .map(|v| json::to_text(&v))
            .unwrap_or_else(|| tracking.clone());
        let reason = input("exceptionReason")
            .filter(json::truthy)
            .map(|v| json::cut(&json::to_text(&v), 200));
        let status = self.ctx.map_status(&state, STATUS_MAP, None);
        vec![TrackingUpdate {
            event_key: Some(format!(
                "{id}:{state}:{}",
                timestamp.as_ref().map(json::to_text).unwrap_or_default()
            )),
            occurred_at,
            note: reason,
            ..TrackingUpdate::new(tracking, state, status)
        }]
    }

    fn status_map(&self) -> &'static [(&'static str, TrackingStatus)] {
        STATUS_MAP
    }

    fn pickups(&self) -> Option<&dyn SchedulesPickups> {
        Some(self)
    }
}

#[async_trait]
impl SchedulesPickups for BostaProvider {
    /// GET /pickups/available-dates: the days Bosta's courier can come. Bosta drops today once its
    /// cut-off has passed.
    async fn pickup_dates(&self) -> Result<Vec<NaiveDate>> {
        let response = self
            .ctx
            .http
            .send(self.request(
                "pickup_dates",
                Method::GET,
                "pickups/available-dates?days=5",
            )?)
            .await?;
        let response = self.checked(response, "pickup_dates")?;
        let days = response
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(days
            .iter()
            .filter_map(|day| self.pickup_date(day))
            .collect())
    }

    /// The business's open pickup requests (GET /pickups, newest first), one of them for that day;
    /// made by us or in Bosta's app.
    async fn find_pickup(&self, date: NaiveDate) -> Result<Option<PickupState>> {
        let response = self
            .ctx
            .http
            .send(self.request(
                "pickups",
                Method::GET,
                "pickups?page=1&limit=50&sortBy=-updatedAt",
            )?)
            .await?;
        let response = self.checked(response, "pickups")?;
        let rows = response
            .get("data.list")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(rows
            .iter()
            .filter(|row| row.is_object())
            .filter_map(|row| self.read_pickup(row))
            .find(|state| state.status == PickupStatus::Requested && state.date == Some(date)))
    }

    /// POST /pickups: the courier comes to the business location on that day.
    async fn request_pickup(&self, request: &PickupRequest) -> Result<PickupState> {
        let contact = json::filter_object(
            json!({"name": request.contact_name, "phone": request.contact_phone})
                .as_object()
                .cloned()
                .unwrap_or_default(),
            json::truthy,
        );
        let body = json!({
            "businessLocationId": self.business_location_id().await?,
            "scheduledDate": request.date.format("%Y-%m-%d").to_string(),
            "contactPerson": contact,
            "numberOfParcels": request.parcels.max(1),
            "packageType": "Normal",
            "hasFragileItems": request.fragile,
            "notes": json::cut(&request.note, 200),
            "trackingNumbers": if request.tracking_numbers.is_empty() { Value::Null } else { json!(request.tracking_numbers) },
        });
        let body = json::filter_object(body.as_object().cloned().unwrap_or_default(), |v| {
            json::filled(v)
                && v.as_array().map_or(true, |a| !a.is_empty())
                && v.as_object().map_or(true, |o| !o.is_empty())
        });
        let response = self
            .ctx
            .http
            .send(
                self.request("pickup_create", Method::POST, "pickups")?
                    .body(body),
            )
            .await?;
        let state = response
            .get("data")
            .filter(|d| d.is_object())
            .and_then(|d| self.read_pickup(d));
        match state {
            Some(state)
                if !response.failed() && response.get("success") != Some(&Value::Bool(false)) =>
            {
                Ok(state)
            }
            _ => Err(self.ctx.refused(&response, "pickup_create", None)),
        }
    }

    async fn pickup_state(&self, id: &str) -> Result<PickupState> {
        let path = format!("pickups/{}", json::raw_url_encode(id));
        let response = self
            .ctx
            .http
            .send(self.request("pickup_view", Method::GET, &path)?)
            .await?;
        // a pickup called off is deleted, not marked: Bosta then answers 400 "Pickup request with id: … is not found."
        if response.status == 400
            && response
                .get("message")
                .map(json::to_text)
                .unwrap_or_default()
                .to_lowercase()
                .contains("not found")
        {
            return Ok(PickupState {
                id: id.into(),
                status: PickupStatus::Cancelled,
                carrier_state: "Deleted".into(),
                date: None,
                time_slot: None,
            });
        }
        let state = response
            .get("data")
            .filter(|d| d.is_object())
            .and_then(|d| self.read_pickup(d));
        match state {
            Some(state) if !response.failed() => Ok(state),
            _ => Err(self.ctx.refused(&response, "pickup_view", None)),
        }
    }

    async fn cancel_pickup(&self, id: &str) -> Result<()> {
        let path = format!("pickups/{}", json::raw_url_encode(id));
        let response = self
            .ctx
            .http
            .send(self.request("pickup_cancel", Method::DELETE, &path)?)
            .await?;
        self.checked(response, "pickup_cancel").map(|_| ())
    }
}

/// The district a typed town names: the same name as a district (Arabic or English, spelling evened
/// out, Bosta's bracketed aside ignored), else as a zone (a district in it). Never a partial match.
fn match_district(districts: &[Value], typed: &str) -> Option<String> {
    let needle = plain_place_name(typed);
    if needle.is_empty() {
        return None;
    }
    for keys in [
        ["districtName", "districtOtherName"],
        ["zoneName", "zoneOtherName"],
    ] {
        for district in districts {
            let matches = keys.iter().any(|key| {
                plain_place_name(&district.get(*key).map(json::to_text).unwrap_or_default())
                    == needle
            });
            if matches {
                return district.get("districtId").map(json::to_text);
            }
        }
    }
    None
}
