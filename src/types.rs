//! The closed sets every carrier is mapped onto: carriers, tracking and pickup statuses, parcel
//! sizes, shipment kinds and Egypt's governorates.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::locale::{courier_label, Locale};

/// A value wasn't one of the names a closed set allows.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown {kind}: {value}")]
pub struct UnknownValue {
    /// What was being read ("tracking status").
    pub kind: &'static str,
    /// What was given.
    pub value: String,
}

macro_rules! string_enum {
    ($name:ident, $kind:literal, { $($variant:ident => $value:literal),+ $(,)? }) => {
        impl $name {
            /// Every value, in order.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The stable key ("picked_up"): what configs, logs and webhooks use.
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $value),+ }
            }

            /// The value for a key, if it is one.
            pub fn parse(value: &str) -> Option<Self> {
                match value { $($value => Some($name::$variant),)+ _ => None }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = UnknownValue;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Self::parse(value).ok_or_else(|| UnknownValue { kind: $kind, value: value.to_string() })
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }
    };
}

/// The carriers this crate ships an adapter for. Anywhere a carrier is named, a plain string works
/// too ("bosta", or the name of a carrier you registered or described in config).
///
/// SideUp and Fincart are aggregators: one adapter books several couriers, so the courier is a
/// parameter ([`crate::ShipmentRequest::courier`]) rather than another adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Carrier {
    /// Bosta (with pickup scheduling).
    Bosta,
    /// J&T Express Egypt.
    Jnt,
    /// SideUp, an aggregator.
    #[serde(rename = "sideup")]
    SideUp,
    /// Fincart, an aggregator that picks the courier itself.
    Fincart,
}

string_enum!(Carrier, "carrier", { Bosta => "bosta", Jnt => "jnt", SideUp => "sideup", Fincart => "fincart" });

impl Carrier {
    /// The carrier's name.
    pub fn label(self, locale: Locale) -> &'static str {
        crate::locale::carrier_label(self.as_str(), locale).unwrap_or("")
    }

    /// The couriers behind an aggregator that books them by name; empty for a direct carrier.
    pub fn couriers(self) -> &'static [&'static str] {
        match self {
            Carrier::SideUp => &["pdc", "jnt", "fedex", "aramex", "mylerz", "smsa"],
            _ => &[],
        }
    }

    /// "SideUp · PDC", or just the carrier.
    pub fn label_with(self, courier: Option<&str>, locale: Locale) -> String {
        match courier {
            Some(courier) if self.couriers().contains(&courier) => format!(
                "{} · {}",
                self.label(locale),
                courier_label(courier, locale).unwrap_or(courier)
            ),
            _ => self.label(locale).to_string(),
        }
    }
}

/// Where a parcel is, in our words. Every carrier adapter maps its own codes onto these through an
/// explicit table, so your app only ever reasons about these.
///
/// ```text
/// happy path:   created ─▶ picked_up ─▶ in_transit ─▶ out_for_delivery ─▶ delivered
/// on the way:   delivery_failed · on_hold          (still with the courier)
/// for a person: returning · returned · damaged · cancelled · lost · unknown
/// ```
///
/// Apply updates forward only: once a parcel is at a terminal state nothing changes it, and a
/// happy-path update older than where the parcel already is (a replayed "in transit") is ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackingStatus {
    /// Booked, waiting for the courier.
    Created,
    /// With the courier.
    PickedUp,
    /// Between hubs.
    InTransit,
    /// On its way to the receiver.
    OutForDelivery,
    /// A delivery attempt failed.
    DeliveryFailed,
    /// Held at the carrier.
    OnHold,
    /// Delivered.
    Delivered,
    /// Coming back to the sender.
    Returning,
    /// Back with the sender.
    Returned,
    /// Reported damaged.
    Damaged,
    /// Called off at the carrier.
    Cancelled,
    /// Lost.
    Lost,
    /// A code the mapping doesn't list: kept raw on the update, flagged, never guessed at.
    Unknown,
}

string_enum!(TrackingStatus, "tracking status", {
    Created => "created", PickedUp => "picked_up", InTransit => "in_transit", OutForDelivery => "out_for_delivery",
    DeliveryFailed => "delivery_failed", OnHold => "on_hold", Delivered => "delivered", Returning => "returning",
    Returned => "returned", Damaged => "damaged", Cancelled => "cancelled", Lost => "lost", Unknown => "unknown",
});

impl TrackingStatus {
    /// For a person to read.
    pub fn label(self, locale: Locale) -> &'static str {
        use TrackingStatus::*;
        let (en, ar) = match self {
            Created => ("Waiting for the courier", "في انتظار المندوب"),
            PickedUp => ("With the courier", "مع المندوب"),
            InTransit => ("In transit", "في الطريق"),
            OutForDelivery => ("Out for delivery", "خرجت للتسليم"),
            DeliveryFailed => ("Delivery attempt failed", "فشلت محاولة التسليم"),
            OnHold => ("On hold at the carrier", "معلّقة لدى شركة الشحن"),
            Delivered => ("Delivered", "تم التسليم"),
            Returning => ("Coming back to us", "في طريق العودة إلينا"),
            Returned => ("Returned to us", "عادت إلينا"),
            Damaged => ("Reported damaged", "أُبلغ عن تلفها"),
            Cancelled => ("Cancelled at the carrier", "أُلغيت لدى شركة الشحن"),
            Lost => ("Lost", "مفقودة"),
            Unknown => (
                "Unrecognised carrier status",
                "حالة غير معروفة من شركة الشحن",
            ),
        };
        locale.pick(en, ar)
    }

    /// An admin should look: a failed attempt, a hold, the parcel going back, broken, called off,
    /// gone, or a code we don't map.
    pub fn needs_attention(self) -> bool {
        use TrackingStatus::*;
        !matches!(
            self,
            Created | PickedUp | InTransit | OutForDelivery | Delivered
        )
    }

    /// What the shopper may see under "Shipped": the courier's own progress only.
    pub fn is_shown_to_shopper(self) -> bool {
        use TrackingStatus::*;
        matches!(
            self,
            PickedUp | InTransit | OutForDelivery | DeliveryFailed | OnHold
        )
    }

    /// Nothing after this changes the shipment.
    pub fn is_terminal(self) -> bool {
        use TrackingStatus::*;
        matches!(self, Delivered | Returned | Cancelled | Lost)
    }

    /// Position on the happy path, `None` off it: only happy-path updates are compared for staleness.
    ///
    /// ```
    /// use couriers_eg::TrackingStatus;
    ///
    /// assert!(TrackingStatus::InTransit.rank() < TrackingStatus::Delivered.rank());
    /// assert_eq!(TrackingStatus::OnHold.rank(), None);
    /// ```
    pub fn rank(self) -> Option<u8> {
        use TrackingStatus::*;
        match self {
            Created => Some(0),
            PickedUp => Some(1),
            InTransit => Some(2),
            OutForDelivery => Some(3),
            Delivered => Some(4),
            _ => None,
        }
    }
}

/// Where a courier's visit to your location stands ([`crate::SchedulesPickups`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickupStatus {
    /// Asked for; the courier hasn't come yet (the carrier may have routed it).
    Requested,
    /// The courier came and took the parcels.
    PickedUp,
    /// Called off, at the carrier or by us.
    Cancelled,
    /// Its day passed and the courier never came.
    Missed,
}

string_enum!(PickupStatus, "pickup status", { Requested => "requested", PickedUp => "picked_up", Cancelled => "cancelled", Missed => "missed" });

impl PickupStatus {
    /// For a person to read.
    pub fn label(self, locale: Locale) -> &'static str {
        let (en, ar) = match self {
            PickupStatus::Requested => ("Booked", "محجوز"),
            PickupStatus::PickedUp => ("Picked up", "تم الاستلام"),
            PickupStatus::Cancelled => ("cancelled", "أُلغي"),
            PickupStatus::Missed => (
                "missed (the courier didn’t come)",
                "فات موعده (لم يحضر المندوب)",
            ),
        };
        locale.pick(en, ar)
    }

    /// Still to happen: parcels booked for its day ride on it.
    pub fn is_open(self) -> bool {
        self == PickupStatus::Requested
    }
}

/// A parcel's size class as carriers price it (Bosta's contract: small and medium free, then large,
/// XL, white bag and bulky with a fee each). An order's parcel takes its largest product's class.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ParcelSize {
    /// Small.
    Small,
    /// Medium.
    #[default]
    Medium,
    /// Large.
    Large,
    /// Extra large.
    Xl,
    /// White bag.
    WhiteBag,
    /// Bulky.
    Bulky,
}

string_enum!(ParcelSize, "parcel size", { Small => "small", Medium => "medium", Large => "large", Xl => "xl", WhiteBag => "white_bag", Bulky => "bulky" });

impl ParcelSize {
    /// For a person to read.
    pub fn label(self, locale: Locale) -> &'static str {
        let (en, ar) = match self {
            ParcelSize::Small => ("Small", "صغير"),
            ParcelSize::Medium => ("Medium", "متوسط"),
            ParcelSize::Large => ("Large", "كبير"),
            ParcelSize::Xl => ("Extra large", "كبير جدًا"),
            ParcelSize::WhiteBag => ("White bag", "كيس أبيض"),
            ParcelSize::Bulky => ("Bulky", "ضخم"),
        };
        locale.pick(en, ar)
    }

    /// Bigger is later in the list.
    pub fn rank(self) -> usize {
        self as usize
    }

    /// The biggest of the pieces' classes, ignoring pieces without one.
    ///
    /// ```
    /// use couriers_eg::ParcelSize;
    ///
    /// let sizes = [Some(ParcelSize::Small), None, Some(ParcelSize::Xl)];
    /// assert_eq!(ParcelSize::largest(sizes), Some(ParcelSize::Xl));
    /// ```
    pub fn largest(sizes: impl IntoIterator<Item = Option<ParcelSize>>) -> Option<ParcelSize> {
        sizes.into_iter().flatten().max()
    }
}

/// What a carrier is being paid to do, because each contract prices them differently.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShipmentKind {
    /// A delivery.
    #[default]
    Forward,
    /// A parcel coming back undelivered.
    Rto,
    /// An exchange.
    Exchange,
    /// Collecting a return from the customer.
    ReturnPickup,
}

string_enum!(ShipmentKind, "shipment kind", { Forward => "forward", Rto => "rto", Exchange => "exchange", ReturnPickup => "return_pickup" });

impl ShipmentKind {
    /// For a person to read.
    pub fn label(self, locale: Locale) -> &'static str {
        let (en, ar) = match self {
            ShipmentKind::Forward => ("Delivery", "توصيل"),
            ShipmentKind::Rto => ("Returned undelivered (RTO)", "مرتجع لم يُسلَّم (RTO)"),
            ShipmentKind::Exchange => ("Exchange", "استبدال"),
            ShipmentKind::ReturnPickup => ("Customer return pickup", "استلام مرتجع من العميل"),
        };
        locale.pick(en, ar)
    }
}

/// Egypt's 27 governorates: what rate cards zone by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum Governorate {
    Cairo,
    Giza,
    Alexandria,
    Qalyubia,
    Sharqia,
    Dakahlia,
    Gharbia,
    Monufia,
    Beheira,
    KafrElSheikh,
    Damietta,
    PortSaid,
    Ismailia,
    Suez,
    NorthSinai,
    SouthSinai,
    RedSea,
    Matrouh,
    Faiyum,
    BeniSuef,
    Minya,
    Asyut,
    Sohag,
    Qena,
    Luxor,
    Aswan,
    NewValley,
}

string_enum!(Governorate, "governorate", {
    Cairo => "cairo", Giza => "giza", Alexandria => "alexandria", Qalyubia => "qalyubia", Sharqia => "sharqia",
    Dakahlia => "dakahlia", Gharbia => "gharbia", Monufia => "monufia", Beheira => "beheira",
    KafrElSheikh => "kafr_el_sheikh", Damietta => "damietta", PortSaid => "port_said", Ismailia => "ismailia",
    Suez => "suez", NorthSinai => "north_sinai", SouthSinai => "south_sinai", RedSea => "red_sea",
    Matrouh => "matrouh", Faiyum => "faiyum", BeniSuef => "beni_suef", Minya => "minya", Asyut => "asyut",
    Sohag => "sohag", Qena => "qena", Luxor => "luxor", Aswan => "aswan", NewValley => "new_valley",
});

impl Governorate {
    /// Its name in English or Arabic.
    pub fn label(self, locale: Locale) -> &'static str {
        use Governorate::*;
        let (en, ar) = match self {
            Cairo => ("Cairo", "القاهرة"),
            Giza => ("Giza", "الجيزة"),
            Alexandria => ("Alexandria", "الإسكندرية"),
            Qalyubia => ("Qalyubia", "القليوبية"),
            Sharqia => ("Sharqia", "الشرقية"),
            Dakahlia => ("Dakahlia", "الدقهلية"),
            Gharbia => ("Gharbia", "الغربية"),
            Monufia => ("Monufia", "المنوفية"),
            Beheira => ("Beheira", "البحيرة"),
            KafrElSheikh => ("Kafr El Sheikh", "كفر الشيخ"),
            Damietta => ("Damietta", "دمياط"),
            PortSaid => ("Port Said", "بورسعيد"),
            Ismailia => ("Ismailia", "الإسماعيلية"),
            Suez => ("Suez", "السويس"),
            NorthSinai => ("North Sinai", "شمال سيناء"),
            SouthSinai => ("South Sinai", "جنوب سيناء"),
            RedSea => ("Red Sea", "البحر الأحمر"),
            Matrouh => ("Matrouh", "مطروح"),
            Faiyum => ("Faiyum", "الفيوم"),
            BeniSuef => ("Beni Suef", "بني سويف"),
            Minya => ("Minya", "المنيا"),
            Asyut => ("Asyut", "أسيوط"),
            Sohag => ("Sohag", "سوهاج"),
            Qena => ("Qena", "قنا"),
            Luxor => ("Luxor", "الأقصر"),
            Aswan => ("Aswan", "أسوان"),
            NewValley => ("New Valley", "الوادي الجديد"),
        };
        locale.pick(en, ar)
    }

    /// The governorate a free-text city names in either language ("Cairo", "القاهرة"), if any.
    ///
    /// ```
    /// use couriers_eg::Governorate;
    ///
    /// assert_eq!(Governorate::from_city(" cairo "), Some(Governorate::Cairo));
    /// assert_eq!(Governorate::from_city("الجيزة"), Some(Governorate::Giza));
    /// assert_eq!(Governorate::from_city("Atlantis"), None);
    /// ```
    pub fn from_city(city: &str) -> Option<Self> {
        let city = city.trim().to_lowercase();
        if city.is_empty() {
            return None;
        }
        Self::ALL
            .iter()
            .copied()
            .find(|g| g.label(Locale::En).to_lowercase() == city || g.label(Locale::Ar) == city)
    }
}
