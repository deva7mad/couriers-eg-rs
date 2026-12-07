//! Status learning: carrier codes nobody mapped are remembered with a suggested mapping.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::json;
use crate::types::TrackingStatus;

/// Read in order: the first family whose words appear wins (English and Arabic).
const WORDS: &[(TrackingStatus, &[&str])] = &[
    (
        TrackingStatus::Returned,
        &[
            "returned to",
            "returned to shipper",
            "rto delivered",
            "return delivered",
            "تم الارتجاع",
            "تم إرجاع",
            "عاد للراسل",
            "رجع للراسل",
        ],
    ),
    (
        TrackingStatus::Returning,
        &["return", "rto", "مرتجع", "ارتجاع", "إرجاع", "راجع"],
    ),
    (
        TrackingStatus::Cancelled,
        &["cancel", "ملغي", "ملغى", "الغاء", "إلغاء"],
    ),
    (TrackingStatus::Lost, &["lost", "missing", "مفقود"]),
    (
        TrackingStatus::Damaged,
        &["damage", "broken", "تالف", "تلف", "مكسور"],
    ),
    (
        TrackingStatus::DeliveryFailed,
        &[
            "fail",
            "attempt",
            "refus",
            "reject",
            "not available",
            "unreachable",
            "no answer",
            "فشل",
            "رفض",
            "لم يرد",
            "تعذر",
            "محاولة",
        ],
    ),
    (
        TrackingStatus::OnHold,
        &[
            "hold",
            "held",
            "delay",
            "reschedul",
            "postpon",
            "معلق",
            "تأجيل",
            "مؤجل",
        ],
    ),
    (
        TrackingStatus::OutForDelivery,
        &[
            "out for delivery",
            "with courier for delivery",
            "on the way to customer",
            "خرج للتوصيل",
            "جاري التوصيل",
            "مع المندوب للتسليم",
        ],
    ),
    (
        TrackingStatus::Delivered,
        &[
            "deliver",
            "تم التسليم",
            "تم التوصيل",
            "سلمت",
            "استلم العميل",
        ],
    ),
    (
        TrackingStatus::PickedUp,
        &["picked", "pickup", "collected", "تم الاستلام من", "استلام"],
    ),
    (
        TrackingStatus::InTransit,
        &[
            "transit",
            "hub",
            "sort",
            "warehouse",
            "arrived",
            "depart",
            "facility",
            "في الطريق",
            "مخزن",
            "فرز",
            "وصل",
        ],
    ),
    (
        TrackingStatus::Created,
        &[
            "created",
            "new",
            "pending",
            "booked",
            "registered",
            "جديد",
            "قيد الانتظار",
            "تم الإنشاء",
        ],
    ),
];

/// A carrier code no table maps, as remembered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownStatus {
    /// The carrier's key.
    pub carrier: String,
    /// Its code, as mapped (config-only carriers' codes are lower-cased).
    pub code: String,
    /// How often it was seen.
    pub count: u64,
    /// When it was first seen.
    pub first_seen: DateTime<Utc>,
    /// When it was last seen.
    pub last_seen: DateTime<Utc>,
    /// The carrier's own words about it, when it sent any.
    pub note: Option<String>,
    /// Our reading of the code and words, for a person to confirm.
    pub suggestion: Option<TrackingStatus>,
}

/// Fired the first time a carrier sends a code no table maps: tell someone, and confirm the
/// suggestion with [`crate::Config::status_override`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownStatusSeen {
    /// The carrier's key.
    pub carrier: String,
    /// Its code.
    pub code: String,
    /// The carrier's words about it.
    pub note: Option<String>,
    /// Our reading of it.
    pub suggestion: Option<TrackingStatus>,
}

type Hook = Arc<dyn Fn(&UnknownStatusSeen) + Send + Sync>;

/// Turns a carrier's status code into ours, and learns from the codes nobody mapped:
///
/// 1. your correction in [`crate::Config::status_overrides`] wins;
/// 2. then the adapter's table, built from the carrier's docs;
/// 3. anything else is [`TrackingStatus::Unknown`], and is remembered (how often, when, the
///    carrier's own words) with a suggestion read from those words. The hook set with
///    [`StatusLearner::on_unknown`] fires the first time a code is seen.
///
/// Suggestions are never applied by themselves: [`StatusLearner::report`] lists them with the
/// override lines to paste into your config once you've checked them.
///
/// ```
/// use couriers_eg::{StatusLearner, TrackingStatus};
///
/// let learner = StatusLearner::new(true);
/// let status = learner.map("acme", "RTO_IN_PROGRESS", None, Some("Returning to shipper"));
///
/// assert_eq!(status, TrackingStatus::Unknown);
/// assert_eq!(learner.unknown(Some("acme"))[0].suggestion, Some(TrackingStatus::Returning));
/// ```
pub struct StatusLearner {
    enabled: bool,
    overrides: HashMap<String, HashMap<String, TrackingStatus>>,
    seen: Mutex<Vec<UnknownStatus>>,
    hook: RwLock<Option<Hook>>,
}

impl std::fmt::Debug for StatusLearner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StatusLearner")
            .field("enabled", &self.enabled)
            .field("overrides", &self.overrides)
            .finish_non_exhaustive()
    }
}

impl StatusLearner {
    /// A learner without overrides; `enabled` false maps without remembering anything.
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            overrides: HashMap::new(),
            seen: Mutex::new(Vec::new()),
            hook: RwLock::new(None),
        }
    }

    /// A learner with your overrides (`carrier → code → status`, as in
    /// [`crate::Config::status_overrides`]). An override naming no status of ours maps to `Unknown`.
    pub fn with_overrides(enabled: bool, overrides: &Map<String, Value>) -> Self {
        let mut learner = Self::new(enabled);
        for (carrier, codes) in overrides {
            let Some(codes) = codes.as_object() else {
                continue;
            };
            let table = codes
                .iter()
                .map(|(code, status)| {
                    let status = status
                        .as_str()
                        .and_then(TrackingStatus::parse)
                        .unwrap_or(TrackingStatus::Unknown);
                    (code.clone(), status)
                })
                .collect();
            learner.overrides.insert(carrier.clone(), table);
        }
        learner
    }

    /// Calls `hook` the first time each unknown code is seen.
    pub fn on_unknown(&self, hook: impl Fn(&UnknownStatusSeen) + Send + Sync + 'static) {
        *self.hook.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(hook));
    }

    /// Ours for a carrier code: your override, else `table` (what the adapter's table says, if it
    /// lists the code), else `Unknown`, remembered with `note` (the carrier's words).
    pub fn map(
        &self,
        carrier: &str,
        code: &str,
        table: Option<TrackingStatus>,
        note: Option<&str>,
    ) -> TrackingStatus {
        if let Some(status) = self
            .overrides
            .get(carrier)
            .and_then(|codes| codes.get(code))
        {
            return *status;
        }
        if let Some(status) = table {
            return status;
        }
        if !code.is_empty() && self.enabled {
            self.remember(carrier, code, note);
        }
        TrackingStatus::Unknown
    }

    /// What has been seen and not mapped, most frequent first.
    pub fn unknown(&self, carrier: Option<&str>) -> Vec<UnknownStatus> {
        let mut rows: Vec<UnknownStatus> = self
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|row| carrier.map_or(true, |c| c == row.carrier))
            .cloned()
            .map(|mut row| {
                row.suggestion = Self::suggest(&row.code, row.note.as_deref());
                row
            })
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.count));
        rows
    }

    /// Forgets what was learned (for one carrier, or all).
    pub fn forget(&self, carrier: Option<&str>) {
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|row| carrier.is_some_and(|c| c != row.carrier));
    }

    /// Replaces what is remembered, from [`StatusLearner::unknown`] rows you kept (a database, a file).
    pub fn restore(&self, rows: Vec<UnknownStatus>) {
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = rows;
    }

    /// Our best reading of a carrier's words, for a person to confirm; `None` when nothing matches.
    ///
    /// ```
    /// use couriers_eg::{StatusLearner, TrackingStatus};
    ///
    /// assert_eq!(StatusLearner::suggest("Out For Delivery", None), Some(TrackingStatus::OutForDelivery));
    /// assert_eq!(StatusLearner::suggest("تم التسليم للعميل", None), Some(TrackingStatus::Delivered));
    /// assert_eq!(StatusLearner::suggest("ZX-17", None), None);
    /// ```
    pub fn suggest(code: &str, note: Option<&str>) -> Option<TrackingStatus> {
        let text = format!("{code} {}", note.unwrap_or(""))
            .replace(['_', '-'], " ")
            .to_lowercase();
        WORDS
            .iter()
            .find(|(_, words)| words.iter().any(|word| text.contains(word)))
            .map(|(status, _)| *status)
    }

    /// The unknown codes as a table, then the override lines to paste into your config's
    /// `status_overrides` once you've checked them (what `php artisan couriers:statuses` prints).
    pub fn report(&self, carrier: Option<&str>) -> String {
        let rows = self.unknown(carrier);
        if rows.is_empty() {
            return "No unknown carrier statuses seen.\n".into();
        }
        let header = [
            "Carrier",
            "Code",
            "Seen",
            "Last seen",
            "Carrier says",
            "Suggestion",
        ];
        let cells: Vec<[String; 6]> = rows
            .iter()
            .map(|row| {
                [
                    row.carrier.clone(),
                    row.code.clone(),
                    row.count.to_string(),
                    row.last_seen.to_rfc3339_opts(SecondsFormat::Secs, false),
                    row.note.clone().unwrap_or_default(),
                    row.suggestion.map_or("?".into(), |s| s.as_str().into()),
                ]
            })
            .collect();
        let widths: Vec<usize> = (0..6)
            .map(|i| {
                cells
                    .iter()
                    .map(|row| row[i].chars().count())
                    .chain([header[i].len()])
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        let rule: String = format!(
            "+{}+\n",
            widths
                .iter()
                .map(|w| "-".repeat(w + 2))
                .collect::<Vec<_>>()
                .join("+")
        );
        let line = |values: &[&str]| -> String {
            let cells: Vec<String> = values
                .iter()
                .zip(&widths)
                .map(|(value, width)| {
                    format!(" {value}{} ", " ".repeat(width - value.chars().count()))
                })
                .collect();
            format!("|{}|\n", cells.join("|"))
        };

        let mut out = String::new();
        out.push_str(&rule);
        out.push_str(&line(&header));
        out.push_str(&rule);
        for row in &cells {
            out.push_str(&line(&row.iter().map(String::as_str).collect::<Vec<_>>()));
        }
        out.push_str(&rule);
        out.push_str("\nCheck the suggestions, then add to your Config's \"status_overrides\":\n");
        out.push_str(&self.override_snippet(carrier));
        out
    }

    /// The `status_overrides` entries for the unknown codes, as JSON lines grouped by carrier.
    pub fn override_snippet(&self, carrier: Option<&str>) -> String {
        let rows = self.unknown(carrier);
        let mut carriers: Vec<&str> = Vec::new();
        for row in &rows {
            if !carriers.contains(&row.carrier.as_str()) {
                carriers.push(&row.carrier);
            }
        }
        let quote = |text: &str| Value::String(text.into()).to_string();
        let mut out = String::new();
        for (i, name) in carriers.iter().enumerate() {
            out.push_str(&format!("    {}: {{\n", quote(name)));
            let codes: Vec<String> = rows
                .iter()
                .filter(|row| row.carrier == *name)
                .map(|row| {
                    format!(
                        "        {}: {}",
                        quote(&row.code),
                        quote(row.suggestion.map_or("unknown", TrackingStatus::as_str))
                    )
                })
                .collect();
            out.push_str(&codes.join(",\n"));
            out.push_str(if i + 1 < carriers.len() {
                "\n    },\n"
            } else {
                "\n    }\n"
            });
        }
        out
    }

    fn remember(&self, carrier: &str, code: &str, note: Option<&str>) {
        let now = Utc::now();
        let note = note.filter(|n| !n.is_empty()).map(|n| json::cut(n, 200));
        let first = {
            let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
            match seen
                .iter_mut()
                .find(|row| row.carrier == carrier && row.code == code)
            {
                Some(row) => {
                    row.count += 1;
                    row.last_seen = now;
                    if note.is_some() {
                        row.note = note;
                    }
                    None
                }
                None => {
                    let row = UnknownStatus {
                        carrier: carrier.into(),
                        code: code.into(),
                        count: 1,
                        first_seen: now,
                        last_seen: now,
                        note,
                        suggestion: None,
                    };
                    let seen_event = UnknownStatusSeen {
                        carrier: row.carrier.clone(),
                        code: row.code.clone(),
                        note: row.note.clone(),
                        suggestion: Self::suggest(&row.code, row.note.as_deref()),
                    };
                    seen.push(row);
                    Some(seen_event)
                }
            }
        };
        if let Some(event) = first {
            let hook = self.hook.read().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(hook) = hook {
                hook(&event);
            }
        }
    }
}
