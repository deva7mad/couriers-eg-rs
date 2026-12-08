<p align="center">
  <img src="art/banner.svg?v=1" alt="Couriers EG for Rust: every courier that delivers in Egypt, behind one interface" width="100%">
</p>

<p align="center">
  <a href="https://crates.io/crates/couriers-eg"><img src="https://img.shields.io/crates/v/couriers-eg?style=flat-square&label=crates.io&color=ff7a45" alt="Latest version"></a>
  <a href="https://docs.rs/couriers-eg"><img src="https://img.shields.io/docsrs/couriers-eg?style=flat-square&label=docs.rs&color=132f4c" alt="Documentation"></a>
  <img src="https://img.shields.io/badge/rust-1.85%2B-b7410e?style=flat-square" alt="Rust 1.85+">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-0b7a4b?style=flat-square" alt="License: MIT"></a>
</p>

<p align="center">
  <b>Book, label, track and cancel parcels with Egypt's couriers through one async API,</b><br>
  let the router pick the cheapest one that can deliver, and add any other courier from config alone.
</p>

<p align="center">
  <a href="#-quick-start">Quick start</a> ·
  <a href="#-smart-routing">Smart routing</a> ·
  <a href="#-config-only-carriers">Config-only carriers</a> ·
  <a href="#-status-learning">Status learning</a> ·
  <a href="#-carriers">Carriers</a> ·
  <a href="#-extending">Extending</a> ·
  <a href="#-questions-and-ideas">Questions</a>
</p>

---

## ✨ Highlights

<table>
  <tr>
    <td width="33%" valign="top">
      <h3>🧭 Smart routing</h3>
      Quotes every carrier, skips the ones that can't take the parcel, books the cheapest, and falls back to the next one when a booking fails. A carrier that just went down sits out a cooldown.
    </td>
    <td width="33%" valign="top">
      <h3>🧩 Config-only carriers</h3>
      A small courier with a few JSON endpoints? Describe its endpoints, auth, status words and webhook in config. It works like a built-in carrier, with no Rust.
    </td>
    <td width="33%" valign="top">
      <h3>🧠 Status learning</h3>
      Status codes nobody mapped are recorded with a suggested mapping read from the carrier's own words, in English or Arabic. You confirm it with one config line.
    </td>
  </tr>
  <tr>
    <td valign="top">
      <h3>💰 Real rate cards</h3>
      Quotes from your contract, priced in piastres down to every fee and VAT line. Zones by governorate <i>and</i> by town, however it was typed: "El Obour City" and "مدينة العبور" match.
    </td>
    <td valign="top">
      <h3>🔏 Signed webhooks</h3>
      Each carrier's signature or secret is checked before anything is parsed, then every update reaches your callback with an idempotency key. No web framework required.
    </td>
    <td valign="top">
      <h3>🛡️ Safe by default</h3>
      Production APIs are called only when your config says the app is in production. Every call is logged with keys, passwords, names, phones and addresses redacted. No per-request state.
    </td>
  </tr>
</table>

Every carrier status maps through an explicit table onto one `TrackingStatus` enum. Codes a carrier's docs don't list become `Unknown`; they're never guessed. Labels ship in English and Arabic.

## 🚀 Quick start

```bash
cargo add couriers-eg
```

TLS is rustls with the `ring` crypto provider by default. On a machine without a C compiler, use the pure-Rust provider instead (a pre-release crate):

```bash
cargo add couriers-eg --no-default-features --features rustcrypto
```

Each carrier has a `sandbox` and a `production` set of keys; `<CARRIER>_MODE` picks one, and only when the app says it runs in production.

```dotenv
COURIERS_EG_PRODUCTION=true
BOSTA_MODE=production
BOSTA_PRODUCTION_API_KEY=...
BOSTA_SANDBOX_API_KEY=...

# where couriers collect your parcels
COURIERS_EG_SENDER_NAME="My Shop"
COURIERS_EG_SENDER_PHONE=01000000000
```

Book a parcel:

```rust
use couriers_eg::{Config, Couriers, Money, ShipmentRequest};

let couriers = Couriers::new(Config::from_env());
let bosta = couriers.carrier("bosta")?;

let booked = bosta.create_shipment(&ShipmentRequest {
    reference: "ORD-1001".into(),
    receiver_name: "Layla Hassan".into(),
    receiver_phone: "01012345678".into(),
    address_line: "12 Nile St".into(),
    building: Some("4".into()), floor: Some("2".into()), apartment: Some("8".into()),
    area: Some("Zamalek".into()),
    city: "Cairo".into(),
    governorate: Some("cairo".into()),
    description: "2 × Vase".into(),
    pieces: 1,
    cash_on_delivery: Money::egp(47_500),   // EGP 475.00: money is always in piastres
    declared_value: Money::egp(40_000),
    fragile: true,
    waybill_note: "FRAGILE - HANDLE WITH CARE".into(),
    ..Default::default()
}).await?;

let label  = bosta.get_label(&booked.tracking_number, booked.external_id.as_deref()).await?;   // PDF bytes or a link
let update = bosta.track(&booked.tracking_number, booked.external_id.as_deref()).await?;      // .status is a TrackingStatus
bosta.cancel(&booked.tracking_number, booked.external_id.as_deref()).await?;
```

> [!TIP]
> Every operation fails only with `CarrierError`. `e.transient` tells you whether retrying can help (the carrier was down, timed out or rate-limited you), and `e.label(Locale::Ar)` gives an admin-ready message in English or Arabic.
>
> ```rust
> match bosta.create_shipment(request).await {
>     Ok(booked) => println!("booked {}", booked.tracking_number),
>     Err(e) if e.transient => println!("retry later: {e}"),         // down, timed out, rate-limited
>     Err(e) => println!("{} ({e})", e.label(Locale::Ar)),           // an admin-ready message
> }
> ```

## 🧭 Smart routing

Let the router choose:

```rust
let booking = couriers.router().using(["bosta", "sideup", "jnt"]).book(parcel, request).await?;

let carrier = booking.carrier();     // "sideup"
let courier = booking.courier();     // Some("pdc"): aggregators compete courier by courier
let booked = &booking.booked;        // the BookedShipment
let failures = &booking.failures;    // who failed before it, and why
```

```mermaid
flowchart LR
    A[Parcel] --> B[Quote every carrier]
    B --> C{Can it take<br/>the parcel?}
    C -- not served · over weight<br/>no price · cooling down --> X[Ruled out]
    C -- yes --> D[Rank: cheapest first]
    D --> E[Book with the best]
    E -- CarrierError --> F[Next carrier]
    F --> E
    E -- booked --> G[RoutedBooking]
    F -- nobody left --> H[NoCarrierAvailable]
```

- **Ruled out:** a rate card that says `not_served`, `over_weight` or `no_price`, your own `only()` filter, or a carrier that failed transiently in the last 300 seconds (`Config::routing.cooldown_seconds`, kept in a pluggable `Cache`). If every carrier is cooling down, they're tried anyway.
- **Ranked:** `Strategy::Cheapest` (the default), `Strategy::Priority` (your order), or your own score.
- **Gave up:** an error with `ErrorCode::NoCarrierAvailable` whose `no_carrier()` lists each carrier's reason; it is `transient` when an outage was involved, so a queued job can retry later.

```rust
use couriers_eg::Candidate;

// no carrier without COD for cash on delivery; show the ranking on an admin screen without booking
let ranking = couriers.router().using(["acme", "bosta"])
    .only(|c: &Candidate, p: &Parcel| !(c.carrier == "bosta" && p.cash_on_delivery.minor > 0))
    .candidates(&parcel).await?;

// prefer Bosta unless another carrier is at least EGP 15 cheaper
let router = couriers.router().using(["acme", "bosta"])
    .score(|c, _| c.total_minor().map(|total| (total + if c.carrier == "bosta" { 0 } else { 1500 }) as f64));
```

## 🧩 Config-only carriers

Give a courier `"driver": "config"` and describe its API, in the same shape as the PHP package:

<details>
<summary><b>Full example: a courier with four endpoints and a signed webhook</b></summary>

```rust
let acme = json!({
    "driver": "config",
    "mode": "sandbox",
    "sandbox": {"base_url": "https://sandbox.acme.eg/api"},
    "production": {"base_url": "https://api.acme.eg/api"},
    "auth": {"type": "bearer", "token": "acme-token"},   // none | bearer | header | basic | query
    "endpoints": {
        "create": {
            "method": "POST", "path": "orders",
            "body": {
                "ref": "{reference}", "name": "{receiverName}", "phone": "{receiverPhone}",
                "address": "{addressLine}, {area}, {city}", "cod": "{cashOnDelivery}",
                "pickup_phone": "{sender.phone}"
            },
            "tracking_number": "data.awb", "external_id": "data.id"   // dot paths into the answer
        },
        "label":  {"method": "GET", "path": "orders/{externalId}/label", "type": "pdf"},   // pdf | url | base64
        "track":  {"method": "GET", "path": "track/{trackingNumber}", "status": "data.status", "occurred_at": "data.at"},
        "cancel": {"method": "POST", "path": "orders/{externalId}/cancel"}
    },
    "statuses": {"NEW": "created", "With Courier": "picked_up", "DELIVERED": "delivered"},
    "webhook": {
        "secret": "acme-webhook-secret", "header": "X-Signature",
        "scheme": "hmac_sha256",   // secret | hmac_sha256 | hmac_sha256_base64
        "items": "events", "tracking_number": "awb", "status": "state", "event_id": "id"
    }
});

let config = Config::default().carrier("acme", acme);
```

</details>

- **Templates:** every booking field is a placeholder by its camelCase name (`{floor}`, `{weightGrams}`, `{cashOnDelivery.minor}`…), as are `{sender.*}`, `{trackingNumber}` and `{externalId}`. A value that is exactly one placeholder keeps its type, and null drops the key.
- **Same guarantees as built-in carriers:** logged and scrubbed calls, 4xx answers become refusals, and the sandbox rules apply.
- **Missing operations** fail with `ErrorCode::CarrierNotImplemented`.

## 💰 Rate cards

Bosta, J&T and SideUp have their own contract arithmetic. Any other carrier can use the common Egyptian contract shape:

```rust
let card = json!({
    "type": "zone",
    "rates": {"1": 60, "2": 80},      // or per kind: {"forward": {...}, "rto": {...}}
    "fees": {"free_kg": 1, "extra_kg_fee": 5, "cod_fixed": 5, "cod_free_up_to": 1000,
             "cod_percent": 1, "insurance_percent": 1, "vat_percent": 14},
    "zones": {"cairo": "1", "giza": "1", "damietta": "2", "north_sinai": ""},   // "" = not served
    "city_zones": [{"zone": "2", "names": ["Obour", "العبور"]}]                  // towns priced apart
});
let config = config.rate_card("acme", card);
```

```rust
let quote = couriers.carrier("acme")?.quote(&Parcel {
    governorate: Some(Governorate::Qalyubia),
    localities: vec!["مدينة العبور".into()],
    weight_grams: 1500, weight_known: true,
    size: ParcelSize::Medium, size_known: true,
    declared_value: Money::egp(40_000),
    cash_on_delivery: Money::egp(47_500),
    insure: true,
    ..Default::default()
}).await?.remove(0);

let total = quote.total().unwrap().format(Locale::En);   // "EGP 107.16"
let lines = &quote.lines;   // [("shipping", 8000), ("weight", 500), ("cod", 500), ("insurance", 400), ("vat", 1316)] (piastres)
```

A quote that can't be priced has `available == false` and a `reason`: `not_served`, `over_weight`, `no_price` or `cod_over_limit`. The full shape of the three contract cards is in [`tests/fixtures/rate_cards.json`](tests/fixtures/rate_cards.json) (made-up prices, the same numbers the PHP package's tests use).

## 🧠 Status learning

Real carriers send codes nobody documented. Instead of silently showing `Unknown` forever, the crate:

1. **remembers each unknown code**, with how often and when it was seen and the carrier's own words;
2. **calls your `on_unknown` hook** the first time, so you can alert someone;
3. **suggests a mapping** from those words: "Out For Delivery", "Lost In Hub", "مرتجع", "تم التسليم"…

```rust
couriers.learner().on_unknown(|seen| eprintln!("new {} status {:?}: {:?}", seen.carrier, seen.code, seen.suggestion));

print!("{}", couriers.learner().report(None));   // the table and the overrides to paste
```

```console
$ cargo run --example quickstart

+---------+-----------------+------+---------------------------+----------------------------------------------+------------+
| Carrier | Code            | Seen | Last seen                 | Carrier says                                 | Suggestion |
+---------+-----------------+------+---------------------------+----------------------------------------------+------------+
| acme    | rto_in_progress | 1    | 2026-12-07T23:34:46+00:00 | Returning to shipper after 3 failed attempts | returning  |
| acme    | lost in hub     | 1    | 2026-12-07T23:34:46+00:00 |                                              | lost       |
+---------+-----------------+------+---------------------------+----------------------------------------------+------------+

Check the suggestions, then add to your Config's "status_overrides":
    "acme": {
        "rto_in_progress": "returning",
        "lost in hub": "lost"
    }
```

Overrides (`Config::status_override("acme", "lost in hub", TrackingStatus::Lost)`) are checked before any adapter's own table, so they can also correct a mapping. Suggestions are never applied automatically. What was learned lives in memory; keep it with `unknown()` and `restore()`.

## 📦 Tracking and webhooks

A parcel's typical journey through `TrackingStatus`:

```mermaid
stateDiagram-v2
    direction LR
    [*] --> created
    created --> picked_up
    picked_up --> in_transit
    in_transit --> out_for_delivery
    out_for_delivery --> delivered
    out_for_delivery --> delivery_failed
    delivery_failed --> out_for_delivery
    in_transit --> on_hold
    delivery_failed --> returning
    returning --> returned
    delivered --> [*]
    returned --> [*]
```

Also `Damaged`, `Cancelled`, `Lost` and `Unknown`. Helpers: `is_terminal()`, `needs_attention()`, `rank()` (to ignore stale replays), `is_shown_to_shopper()`, `label(locale)`.

Point the carrier at a `POST` route of yours (`https://your-app.com/webhooks/couriers/{carrier}`) and hand the request over, whatever the web framework:

```rust
// in your POST /webhooks/couriers/{carrier} route, whatever the framework:
let request = WebhookRequest::new("POST", headers, body);   // method, headers, raw body

let response = couriers.handle_webhook("bosta", &request, |event| {
    // event.carrier, event.update.tracking_number, .status, .occurred_at
    // carriers retry pushes: apply each event.update.event_key once
    println!("{} {} is {}", event.carrier, event.update.tracking_number, event.update.status);
});
// answer with response.status (200, 401, 404) and response.body (JSON)
```

A push with a wrong signature or secret gets a `401` before anything is parsed. Carriers without webhooks are polled with `track()`, for example from a scheduled task.

## 🚚 Carriers

<table>
<thead>
<tr><th align="left">Carrier</th><th>Book</th><th>Label</th><th>Track</th><th>Cancel</th><th>Webhook</th><th>Return pickup</th><th>Quote</th></tr>
</thead>
<tbody>
<tr><td colspan="8"><b>Egypt &amp; region</b></td></tr>
<tr><td>Bosta <sup>pickups</sup></td><td align="center">✅</td><td align="center">✅</td><td align="center">✅</td><td align="center">✅</td><td align="center">✅</td><td align="center">✅</td><td align="center">contract</td></tr>
<tr><td>J&amp;T Express</td><td align="center">✅</td><td align="center">✅</td><td align="center">✅</td><td align="center">✅</td><td align="center">✅</td><td align="center">➖</td><td align="center">contract</td></tr>
<tr><td>SideUp <sup>aggregator</sup></td><td align="center">✅</td><td align="center">✅ HTML</td><td align="center">✅</td><td align="center">✅</td><td align="center">➖</td><td align="center">✅</td><td align="center">contract</td></tr>
<tr><td>Fincart <sup>aggregator</sup></td><td align="center">✅</td><td align="center">✅</td><td align="center">✅</td><td align="center">✅</td><td align="center">✅</td><td align="center">✅</td><td align="center">zone</td></tr>
<tr><td colspan="8"><b>Coming soon</b>: Speedaf, Mylerz, iMile, Naqel, ShipBlu, DHL Express, FedEx, UPS and Aramex. They are in the PHP package, <a href="https://github.com/deva7mad/laravel-couriers-eg">deva7mad/laravel-couriers-eg</a>, and will be ported next. Until then, book them by hand (<code>"by_hand": true</code>, still quoted from a rate card) or add them as config-only carriers.</td></tr>
<tr><td colspan="8"><b>Waiting for public API docs</b>: Turbo, SMSA, R2S, Egypt Post, Khazenly. Book them by hand, or add them as config-only carriers once you have their docs.</td></tr>
</tbody>
</table>

Bosta's pickup scheduling (`pickup_dates`, `find_pickup`, `request_pickup`, `pickup_state`, `cancel_pickup`) is reached through `bosta.pickups()`.

> [!NOTE]
> Every adapter is built only from its carrier's official documentation. Where the docs leave something open, the adapter carries a `TODO(<carrier>)` note. Try each carrier in its sandbox before relying on it.

## 🔌 Extending

```rust
let couriers = Couriers::builder(Config::from_env())
    .settings(MySettings)                                  // credentials from your database
    .logger(|call: &CarrierCall| println!("{}", serde_json::to_string(call).unwrap()))   // already scrubbed
    .build();

couriers.extend("acme", |ctx| Arc::new(AcmeProvider { ctx }) as Arc<dyn ShippingProvider>);

// tie every log entry of one booking to your record
let tagged = couriers.with_reference("shipment-42");
```

<details>
<summary><b>Keep credentials in your database</b></summary>

```rust
struct MySettings;

impl CarrierSettings for MySettings {
    fn settings(&self, carrier: &str) -> Settings {
        // read an encrypted row edited from your admin page
        Settings::new(
            json!({"base_url": "https://app.bosta.co/api/v2", "api_key": format!("{carrier}-key")}),
        )
    }

    fn environment(&self, _carrier: &str) -> Environment {
        Environment::Sandbox
    }

    fn books_by_hand(&self, _carrier: &str) -> bool {
        false
    }

    fn carriers(&self) -> Vec<String> {
        vec!["bosta".into()]
    }
}
```

</details>

<details>
<summary><b>Add a carrier in Rust</b></summary>

Implement `ShippingProvider`. The `CarrierContext` your factory receives gives you settings, logged HTTP calls (`ctx.http.send(...)`), refusals (`ctx.refused(...)`), status mapping with learning and the cache for free.

```rust
struct AcmeProvider {
    ctx: CarrierContext, // settings, the logging HTTP client, the status learner, the cache
}

#[async_trait]
impl ShippingProvider for AcmeProvider {
    fn name(&self) -> &str {
        &self.ctx.name
    }

    async fn quote(&self, parcel: &Parcel) -> Result<Vec<Quote>> {
        self.ctx.quote_from_rate_card(parcel)
    }

    async fn create_shipment(&self, _request: &ShipmentRequest) -> Result<BookedShipment> {
        Err(CarrierError::not_implemented(&self.ctx.name, "createShipment"))
    }

    async fn get_label(&self, _tracking: &str, _external_id: Option<&str>) -> Result<ShippingLabel> {
        Err(CarrierError::not_implemented(&self.ctx.name, "getLabel"))
    }

    async fn track(&self, tracking: &str, _external_id: Option<&str>) -> Result<TrackingUpdate> {
        let status = self.ctx.map_status("NEW", &[("NEW", TrackingStatus::Created)], None);
        Ok(TrackingUpdate::new(tracking, "NEW", status))
    }

    async fn cancel(&self, _tracking: &str, _external_id: Option<&str>) -> Result<()> {
        Ok(())
    }

    fn verify_webhook(&self, _request: &WebhookRequest) -> bool {
        false
    }

    fn parse_webhook(&self, _request: &WebhookRequest) -> Vec<TrackingUpdate> {
        Vec::new()
    }
}
```

</details>

<details>
<summary><b>Bring your own HTTP client or cache</b></summary>

The default client is `reqwest` on rustls with the `ring` provider (or the pure-Rust one with the `rustcrypto` feature). Pass your own `reqwest::Client` with `.http_client(...)` to use another TLS backend or a proxy, and your own `Cache` (Redis, a table) with `.cache(...)` to share lookups and cooldowns between servers.

</details>

## 🌍 Translations

Carriers, couriers, statuses, sizes, kinds, governorates, errors and quote reasons are labelled in English and Arabic:

```rust
TrackingStatus::Delivered.label(Locale::Ar);        // "تم التسليم"
Governorate::Qalyubia.label(Locale::Ar);            // "القليوبية"
error.label(Locale::Ar);                            // "رفضت شركة الشحن الحجز."
quote_reason_label("not_served", Locale::En);       // Some("Doesn’t deliver there")
```

## 🧪 Testing

```bash
cargo test
```

108 tests (doc-tests included) cover the carrier adapters against their carriers' documented payloads on mock servers, the rate-card arithmetic (the PHP package's fixture and expected piastres), routing, config-only carriers, webhooks and status learning. No test touches the network.

## 💬 Questions and ideas

Have a question, an idea, or a courier you'd like added? Start a thread in [GitHub Discussions](https://github.com/deva7mad/couriers-eg-rs/discussions):

- [**Q&A**](https://github.com/deva7mad/couriers-eg-rs/discussions/categories/q-a) for how-to questions
- [**Ideas**](https://github.com/deva7mad/couriers-eg-rs/discussions/categories/ideas) for new carriers or features
- [**Show and tell**](https://github.com/deva7mad/couriers-eg-rs/discussions/categories/show-and-tell) if you've shipped something with it

Found a bug? [Open an issue](https://github.com/deva7mad/couriers-eg-rs/issues/new).

## 📄 License

MIT © [Ahmad Elkenany](https://github.com/deva7mad)
