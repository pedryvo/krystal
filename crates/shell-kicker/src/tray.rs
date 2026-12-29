use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::RwLock;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, fdo, interface, message::Header, proxy};

/// Well-known D-Bus name for the KDE StatusNotifierWatcher service.
pub const WATCHER_BUS_NAME: &str = "org.kde.StatusNotifierWatcher";
/// Well-known D-Bus object path for the KDE StatusNotifierWatcher service.
pub const WATCHER_OBJECT_PATH: &str = "/StatusNotifierWatcher";
/// Default object path for a StatusNotifierItem when only a bus name is provided.
pub const DEFAULT_SNI_OBJECT_PATH: &str = "/StatusNotifierItem";

/// Errors returned by tray registry and SNI D-Bus operations.
#[derive(Debug)]
pub enum TrayError {
    /// An item identifier or D-Bus service name was invalid.
    InvalidService(String),
    /// The requested tray item is not registered.
    ItemNotFound(String),
    /// Underlying D-Bus communication error.
    DBus(zbus::Error),
    /// D-Bus FDO error.
    Fdo(fdo::Error),
}

impl fmt::Display for TrayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidService(msg) => write!(f, "invalid SNI service: {msg}"),
            Self::ItemNotFound(id) => write!(f, "tray item not found: {id}"),
            Self::DBus(err) => write!(f, "D-Bus error: {err}"),
            Self::Fdo(err) => write!(f, "D-Bus FDO error: {err}"),
        }
    }
}

impl std::error::Error for TrayError {}

impl From<zbus::Error> for TrayError {
    fn from(err: zbus::Error) -> Self {
        Self::DBus(err)
    }
}

impl From<fdo::Error> for TrayError {
    fn from(err: fdo::Error) -> Self {
        Self::Fdo(err)
    }
}

// ---------------------------------------------------------------------------
// Classic KDE 3.5 Clock Formatter
// ---------------------------------------------------------------------------

/// Day of week for classic KDE 3.5 clock date tooltips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl Weekday {
    const fn name(self) -> &'static str {
        match self {
            Self::Monday => "Monday",
            Self::Tuesday => "Tuesday",
            Self::Wednesday => "Wednesday",
            Self::Thursday => "Thursday",
            Self::Friday => "Friday",
            Self::Saturday => "Saturday",
            Self::Sunday => "Sunday",
        }
    }

    const fn from_unix_days(days_since_epoch: i64) -> Self {
        // 1970-01-01 was a Thursday.
        match (days_since_epoch + 3).rem_euclid(7) {
            0 => Self::Monday,
            1 => Self::Tuesday,
            2 => Self::Wednesday,
            3 => Self::Thursday,
            4 => Self::Friday,
            5 => Self::Saturday,
            _ => Self::Sunday,
        }
    }
}

const fn month_name(month: u8) -> &'static str {
    match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "Unknown",
    }
}

/// Civil date and time representation used by [`ClockFormatter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockDateTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub weekday: Weekday,
}

impl ClockDateTime {
    /// Converts a Unix timestamp (seconds since 1970-01-01T00:00:00Z) plus a
    /// local timezone offset in seconds into a [`ClockDateTime`].
    #[must_use]
    pub fn from_unix_timestamp(unix_secs: i64, offset_secs: i32) -> Self {
        let local_secs = unix_secs + i64::from(offset_secs);
        let days = local_secs.div_euclid(86_400);
        let secs_of_day = local_secs.rem_euclid(86_400);

        let hour = (secs_of_day / 3_600) as u8;
        let minute = ((secs_of_day % 3_600) / 60) as u8;
        let second = (secs_of_day % 60) as u8;
        let weekday = Weekday::from_unix_days(days);

        // Howard Hinnant's civil_from_days algorithm (proleptic Gregorian).
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = (y + i64::from(m <= 2)) as i32;

        Self {
            year,
            month: m as u8,
            day: d as u8,
            hour,
            minute,
            second,
            weekday,
        }
    }

    /// Returns the current UTC date and time.
    #[must_use]
    pub fn now_utc() -> Self {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Self::from_unix_timestamp(secs, 0)
    }
}

/// Output produced by [`ClockFormatter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedClock {
    /// Panel clock label (`HH:MM` or `HH:MM:SS`).
    pub time_text: String,
    /// Hover tooltip in classic KDE 3.5 format (`Weekday, Month Day, Year`).
    pub tooltip_text: String,
}

/// Classic KDE 3.5 Kicker clock formatter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClockFormatter {
    /// Whether to include seconds (`HH:MM:SS` vs `HH:MM`).
    pub show_seconds: bool,
}

impl ClockFormatter {
    /// Creates a new [`ClockFormatter`].
    #[must_use]
    pub const fn new(show_seconds: bool) -> Self {
        Self { show_seconds }
    }

    /// Formats a [`ClockDateTime`] into panel time text and a date tooltip.
    #[must_use]
    pub fn format(&self, dt: &ClockDateTime) -> FormattedClock {
        let time_text = if self.show_seconds {
            format!("{:02}:{:02}:{:02}", dt.hour, dt.minute, dt.second)
        } else {
            format!("{:02}:{:02}", dt.hour, dt.minute)
        };
        let tooltip_text = format!(
            "{}, {} {}, {}",
            dt.weekday.name(),
            month_name(dt.month),
            dt.day,
            dt.year
        );
        FormattedClock {
            time_text,
            tooltip_text,
        }
    }
}

// ---------------------------------------------------------------------------
// StatusNotifierItem (SNI) Domain Types & Registry
// ---------------------------------------------------------------------------

/// Visibility and attention state of a StatusNotifierItem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SniStatus {
    /// Item is inactive and hidden from the main tray strip.
    Passive,
    /// Item is active and shown normally in the tray.
    #[default]
    Active,
    /// Item requires user attention (uses attention icon when available).
    NeedsAttention,
}

impl SniStatus {
    /// Parses a StatusNotifierItem `Status` string (`Passive`, `Active`, `NeedsAttention`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "passive" => Some(Self::Passive),
            "active" => Some(Self::Active),
            "needsattention" | "needs_attention" => Some(Self::NeedsAttention),
            _ => None,
        }
    }

    /// Returns the canonical SNI D-Bus status string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Passive => "Passive",
            Self::Active => "Active",
            Self::NeedsAttention => "NeedsAttention",
        }
    }
}

impl fmt::Display for SniStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Raw ARGB32 icon pixmap transferred over D-Bus (`a(iiay)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SniPixmap {
    pub width: i32,
    pub height: i32,
    pub argb32: Vec<u8>,
}

impl SniPixmap {
    /// Returns `true` when dimensions are positive and the byte buffer matches `4 * width * height`.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        if self.width <= 0 || self.height <= 0 {
            return false;
        }
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|px| px.checked_mul(4));
        expected == Some(self.argb32.len())
    }
}

/// Tooltip metadata for a StatusNotifierItem.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SniToolTip {
    pub icon_name: String,
    pub title: String,
    pub description: String,
}

/// Registered StatusNotifierItem metadata tracked by [`TrayRegistry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SniItem {
    /// Canonical registry key (`<service><object_path>`).
    pub id: String,
    /// D-Bus unique or well-known bus name.
    pub service: String,
    /// D-Bus object path (typically `/StatusNotifierItem`).
    pub object_path: String,
    /// Application-declared `Id` property.
    pub item_id: String,
    /// Human-readable title.
    pub title: String,
    /// Current SNI status.
    pub status: SniStatus,
    /// SNI category (`ApplicationStatus`, `Communications`, etc.).
    pub category: String,
    /// Theme icon name for normal state.
    pub icon_name: String,
    /// Theme icon name for `NeedsAttention` state.
    pub attention_icon_name: String,
    /// Embedded ARGB32 pixmaps for normal state.
    pub icon_pixmap: Vec<SniPixmap>,
    /// Embedded ARGB32 pixmaps for `NeedsAttention` state.
    pub attention_icon_pixmap: Vec<SniPixmap>,
    /// Optional tooltip metadata.
    pub tooltip: Option<SniToolTip>,
    /// Whether primary activation should open the context menu.
    pub item_is_menu: bool,
}

impl SniItem {
    /// Creates a minimal [`SniItem`] with sensible defaults for registration.
    #[must_use]
    pub fn new(service: impl Into<String>, object_path: impl Into<String>) -> Self {
        let service = service.into();
        let object_path = object_path.into();
        let id = format!("{service}{object_path}");
        Self {
            id,
            service,
            object_path,
            item_id: String::new(),
            title: String::new(),
            status: SniStatus::Active,
            category: String::from("ApplicationStatus"),
            icon_name: String::new(),
            attention_icon_name: String::new(),
            icon_pixmap: Vec::new(),
            attention_icon_pixmap: Vec::new(),
            tooltip: None,
            item_is_menu: false,
        }
    }

    /// Returns the effective icon name considering the current [`SniStatus`].
    #[must_use]
    pub fn effective_icon_name(&self) -> &str {
        if self.status == SniStatus::NeedsAttention && !self.attention_icon_name.is_empty() {
            &self.attention_icon_name
        } else {
            &self.icon_name
        }
    }

    /// Returns the effective pixmap slice considering the current [`SniStatus`].
    #[must_use]
    pub fn effective_pixmap(&self) -> &[SniPixmap] {
        if self.status == SniStatus::NeedsAttention && !self.attention_icon_pixmap.is_empty() {
            &self.attention_icon_pixmap
        } else {
            &self.icon_pixmap
        }
    }
}

/// Parses the argument to `RegisterStatusNotifierItem(service)` per the SNI spec.
///
/// If `service` starts with `'/'`, it is treated as an object path on the caller's
/// `sender` bus name; otherwise `service` is treated as the bus name with object
/// path [`DEFAULT_SNI_OBJECT_PATH`].
pub fn parse_sni_service_and_path(
    service: &str,
    sender: Option<&str>,
) -> Result<(String, String), TrayError> {
    let trimmed = service.trim();
    if trimmed.is_empty() {
        return Err(TrayError::InvalidService(
            "empty service/object path".to_string(),
        ));
    }

    if trimmed.starts_with('/') {
        let bus_name = sender
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                TrayError::InvalidService(
                    "object path provided without D-Bus sender bus name".to_string(),
                )
            })?
            .to_string();
        Ok((bus_name, trimmed.to_string()))
    } else {
        Ok((trimmed.to_string(), DEFAULT_SNI_OBJECT_PATH.to_string()))
    }
}

/// In-memory registry of active StatusNotifierItem entries.
#[derive(Debug, Default)]
pub struct TrayRegistry {
    items: BTreeMap<String, SniItem>,
}

impl TrayRegistry {
    /// Creates an empty [`TrayRegistry`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or replaces an [`SniItem`]. Returns `true` if the item was newly inserted.
    pub fn register_item(&mut self, item: SniItem) -> bool {
        self.items.insert(item.id.clone(), item).is_none()
    }

    /// Removes an item by canonical `id`.
    pub fn unregister_item(&mut self, id: &str) -> Option<SniItem> {
        self.items.remove(id)
    }

    /// Removes all items owned by a D-Bus `service` (useful on `NameOwnerChanged`).
    pub fn unregister_by_service(&mut self, service: &str) -> Vec<SniItem> {
        let keys: Vec<String> = self
            .items
            .iter()
            .filter(|(_, item)| item.service == service)
            .map(|(k, _)| k.clone())
            .collect();
        keys.into_iter()
            .filter_map(|k| self.items.remove(&k))
            .collect()
    }

    /// Updates an item's [`SniStatus`]. Returns `true` if the item exists.
    pub fn update_status(&mut self, id: &str, status: SniStatus) -> bool {
        if let Some(item) = self.items.get_mut(id) {
            item.status = status;
            true
        } else {
            false
        }
    }

    /// Updates an item's normal icon name and pixmaps. Returns `true` if the item exists.
    pub fn update_icon(
        &mut self,
        id: &str,
        icon_name: String,
        icon_pixmap: Vec<SniPixmap>,
    ) -> bool {
        if let Some(item) = self.items.get_mut(id) {
            item.icon_name = icon_name;
            item.icon_pixmap = icon_pixmap;
            true
        } else {
            false
        }
    }

    /// Updates an item's attention icon name and pixmaps. Returns `true` if the item exists.
    pub fn update_attention_icon(
        &mut self,
        id: &str,
        attention_icon_name: String,
        attention_icon_pixmap: Vec<SniPixmap>,
    ) -> bool {
        if let Some(item) = self.items.get_mut(id) {
            item.attention_icon_name = attention_icon_name;
            item.attention_icon_pixmap = attention_icon_pixmap;
            true
        } else {
            false
        }
    }

    /// Updates an item's title. Returns `true` if the item exists.
    pub fn update_title(&mut self, id: &str, title: String) -> bool {
        if let Some(item) = self.items.get_mut(id) {
            item.title = title;
            true
        } else {
            false
        }
    }

    /// Updates an item's tooltip. Returns `true` if the item exists.
    pub fn update_tooltip(&mut self, id: &str, tooltip: Option<SniToolTip>) -> bool {
        if let Some(item) = self.items.get_mut(id) {
            item.tooltip = tooltip;
            true
        } else {
            false
        }
    }

    /// Looks up an item by canonical `id`.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&SniItem> {
        self.items.get(id)
    }

    /// Returns all registered items in deterministic `id` order.
    #[must_use]
    pub fn items(&self) -> Vec<&SniItem> {
        self.items.values().collect()
    }

    /// Returns visible items (`Active` and `NeedsAttention`) in deterministic `id` order.
    #[must_use]
    pub fn visible_items(&self) -> Vec<&SniItem> {
        self.items
            .values()
            .filter(|item| item.status != SniStatus::Passive)
            .collect()
    }

    /// Total number of registered items (including `Passive`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` when no items are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Tray Area Layout & Hit-Testing
// ---------------------------------------------------------------------------

/// Axis-aligned bounding box in logical panel coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrayBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl TrayBounds {
    /// Returns `true` when `(px, py)` lies inside `[x, x + width) x [y, y + height)`.
    #[must_use]
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.width && py >= self.y && py < self.y + self.height
    }
}

/// Dimension parameters for laying out tray icons and the clock.
///
/// Values are supplied from `theme-engine` scaled metrics rather than hardcoded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrayLayoutConfig {
    pub icon_size: f32,
    pub spacing: f32,
    pub padding_x: f32,
    pub clock_width: f32,
}

/// A hit-testable interactive slot inside the system tray area.
#[derive(Debug, Clone, PartialEq)]
pub enum TraySlotHit {
    Item { id: String, bounds: TrayBounds },
    Clock { bounds: TrayBounds },
}

impl TraySlotHit {
    /// Returns the bounding box of this slot.
    #[must_use]
    pub const fn bounds(&self) -> TrayBounds {
        match self {
            Self::Item { bounds, .. } | Self::Clock { bounds } => *bounds,
        }
    }
}

/// Computes horizontal tray slots for visible SNI items followed by the Kicker clock.
#[must_use]
pub fn compute_tray_slots(
    visible_items: &[&SniItem],
    origin_x: f32,
    origin_y: f32,
    panel_height: f32,
    config: &TrayLayoutConfig,
) -> Vec<TraySlotHit> {
    let mut slots = Vec::with_capacity(visible_items.len() + 1);
    let mut cursor_x = origin_x + config.padding_x;
    let icon_y = origin_y + ((panel_height - config.icon_size) * 0.5).max(0.0);

    for item in visible_items {
        slots.push(TraySlotHit::Item {
            id: item.id.clone(),
            bounds: TrayBounds {
                x: cursor_x,
                y: icon_y,
                width: config.icon_size,
                height: config.icon_size,
            },
        });
        cursor_x += config.icon_size + config.spacing;
    }

    slots.push(TraySlotHit::Clock {
        bounds: TrayBounds {
            x: cursor_x,
            y: origin_y,
            width: config.clock_width,
            height: panel_height,
        },
    });

    slots
}

/// Finds the tray slot at pointer coordinates `(px, py)`.
#[must_use]
pub fn hit_test(slots: &[TraySlotHit], px: f32, py: f32) -> Option<&TraySlotHit> {
    slots.iter().find(|slot| slot.bounds().contains(px, py))
}

// ---------------------------------------------------------------------------
// D-Bus Proxies & StatusNotifierWatcher Service (zbus)
// ---------------------------------------------------------------------------

/// D-Bus client proxy for `org.kde.StatusNotifierItem`.
#[proxy(interface = "org.kde.StatusNotifierItem", assume_defaults = false)]
pub trait StatusNotifierItem {
    /// Primary activation (left-click) at screen coordinates `(x, y)`.
    fn activate(&self, x: i32, y: i32) -> zbus::Result<()>;

    /// Context menu activation (right-click) at screen coordinates `(x, y)`.
    fn context_menu(&self, x: i32, y: i32) -> zbus::Result<()>;

    /// Secondary activation (middle-click) at screen coordinates `(x, y)`.
    fn secondary_activate(&self, x: i32, y: i32) -> zbus::Result<()>;

    /// Scroll event with `delta` along `orientation` (`"horizontal"` or `"vertical"`).
    fn scroll(&self, delta: i32, orientation: &str) -> zbus::Result<()>;

    #[zbus(property)]
    fn id(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn title(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn status(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn category(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn icon_name(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn attention_icon_name(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn icon_pixmap(&self) -> zbus::Result<Vec<(i32, i32, Vec<u8>)>>;

    #[zbus(property)]
    fn attention_icon_pixmap(&self) -> zbus::Result<Vec<(i32, i32, Vec<u8>)>>;

    #[zbus(property)]
    fn item_is_menu(&self) -> zbus::Result<bool>;

    #[zbus(signal)]
    fn new_title(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn new_icon(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn new_attention_icon(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn new_status(&self, status: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn new_tool_tip(&self) -> zbus::Result<()>;
}

/// D-Bus `org.kde.StatusNotifierWatcher` implementation backed by [`TrayRegistry`].
pub struct StatusNotifierWatcher {
    registry: Arc<RwLock<TrayRegistry>>,
    host_registered: bool,
}

impl StatusNotifierWatcher {
    /// Creates a new [`StatusNotifierWatcher`] sharing `registry`.
    #[must_use]
    pub fn new(registry: Arc<RwLock<TrayRegistry>>) -> Self {
        Self {
            registry,
            host_registered: true,
        }
    }
}

#[interface(name = "org.kde.StatusNotifierWatcher")]
impl StatusNotifierWatcher {
    async fn register_status_notifier_item(
        &mut self,
        service: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let sender = header.sender().map(|s| s.as_str());
        let (bus_name, object_path) = parse_sni_service_and_path(service, sender)
            .map_err(|err| fdo::Error::InvalidArgs(err.to_string()))?;

        let item = SniItem::new(bus_name, object_path);
        let canonical_id = item.id.clone();
        {
            let mut reg = self.registry.write().await;
            reg.register_item(item);
        }
        Self::status_notifier_item_registered(&emitter, &canonical_id).await?;
        Ok(())
    }

    async fn register_status_notifier_host(
        &mut self,
        _service: &str,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        self.host_registered = true;
        Self::status_notifier_host_registered(&emitter).await?;
        Ok(())
    }

    #[zbus(property)]
    async fn registered_status_notifier_items(&self) -> Vec<String> {
        let reg = self.registry.read().await;
        reg.items().into_iter().map(|i| i.id.clone()).collect()
    }

    #[zbus(property)]
    async fn is_status_notifier_host_registered(&self) -> bool {
        self.host_registered
    }

    #[zbus(property)]
    async fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// High-level SNI D-Bus client for fetching item metadata and dispatching actions.
#[derive(Clone)]
pub struct SniClient {
    connection: Connection,
    registry: Arc<RwLock<TrayRegistry>>,
}

impl SniClient {
    /// Creates a new [`SniClient`] on the given D-Bus `connection`.
    #[must_use]
    pub fn new(connection: Connection, registry: Arc<RwLock<TrayRegistry>>) -> Self {
        Self {
            connection,
            registry,
        }
    }

    /// Returns a shared handle to the underlying [`TrayRegistry`].
    #[must_use]
    pub fn registry(&self) -> &Arc<RwLock<TrayRegistry>> {
        &self.registry
    }

    /// Serves `org.kde.StatusNotifierWatcher` on the session bus and requests the well-known name.
    pub async fn start_watcher(&self) -> Result<(), TrayError> {
        let watcher = StatusNotifierWatcher::new(Arc::clone(&self.registry));
        self.connection
            .object_server()
            .at(WATCHER_OBJECT_PATH, watcher)
            .await?;
        self.connection.request_name(WATCHER_BUS_NAME).await?;
        Ok(())
    }

    /// Queries an SNI item's properties over D-Bus and stores them in [`TrayRegistry`].
    pub async fn sync_item(
        &self,
        service: &str,
        object_path: &str,
    ) -> Result<SniItem, TrayError> {
        let proxy = StatusNotifierItemProxy::builder(&self.connection)
            .destination(service.to_string())?
            .path(object_path.to_string())?
            .build()
            .await?;

        let mut item = SniItem::new(service, object_path);
        if let Ok(id) = proxy.id().await {
            item.item_id = id;
        }
        if let Ok(title) = proxy.title().await {
            item.title = title;
        }
        if let Ok(raw_status) = proxy.status().await
            && let Some(parsed) = SniStatus::parse(&raw_status)
        {
            item.status = parsed;
        }
        if let Ok(category) = proxy.category().await {
            item.category = category;
        }
        if let Ok(icon_name) = proxy.icon_name().await {
            item.icon_name = icon_name;
        }
        if let Ok(att_name) = proxy.attention_icon_name().await {
            item.attention_icon_name = att_name;
        }
        if let Ok(pixmaps) = proxy.icon_pixmap().await {
            item.icon_pixmap = convert_pixmaps(pixmaps);
        }
        if let Ok(att_pixmaps) = proxy.attention_icon_pixmap().await {
            item.attention_icon_pixmap = convert_pixmaps(att_pixmaps);
        }
        if let Ok(is_menu) = proxy.item_is_menu().await {
            item.item_is_menu = is_menu;
        }

        let mut reg = self.registry.write().await;
        reg.register_item(item.clone());
        Ok(item)
    }

    /// Sends `Activate(x, y)` to a registered SNI item.
    pub async fn activate_item(&self, id: &str, x: i32, y: i32) -> Result<(), TrayError> {
        let (service, object_path) = self.lookup_target(id).await?;
        let proxy = StatusNotifierItemProxy::builder(&self.connection)
            .destination(service)?
            .path(object_path)?
            .build()
            .await?;
        proxy.activate(x, y).await?;
        Ok(())
    }

    /// Sends `ContextMenu(x, y)` to a registered SNI item.
    pub async fn context_menu_item(&self, id: &str, x: i32, y: i32) -> Result<(), TrayError> {
        let (service, object_path) = self.lookup_target(id).await?;
        let proxy = StatusNotifierItemProxy::builder(&self.connection)
            .destination(service)?
            .path(object_path)?
            .build()
            .await?;
        proxy.context_menu(x, y).await?;
        Ok(())
    }

    async fn lookup_target(&self, id: &str) -> Result<(String, String), TrayError> {
        let reg = self.registry.read().await;
        let item = reg
            .get(id)
            .ok_or_else(|| TrayError::ItemNotFound(id.to_string()))?;
        Ok((item.service.clone(), item.object_path.clone()))
    }
}

fn convert_pixmaps(raw: Vec<(i32, i32, Vec<u8>)>) -> Vec<SniPixmap> {
    raw.into_iter()
        .map(|(width, height, argb32)| SniPixmap {
            width,
            height,
            argb32,
        })
        .filter(SniPixmap::is_valid)
        .collect()
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_formats_hh_mm_and_hh_mm_ss_with_date_tooltip() {
        // 2026-12-29 14:05:09 UTC (Tuesday)
        let dt = ClockDateTime::from_unix_timestamp(1_798_553_109, 0);
        assert_eq!(dt.year, 2026);
        assert_eq!(dt.month, 12);
        assert_eq!(dt.day, 29);
        assert_eq!(dt.hour, 14);
        assert_eq!(dt.minute, 5);
        assert_eq!(dt.second, 9);
        assert_eq!(dt.weekday, Weekday::Tuesday);

        let short = ClockFormatter::new(false).format(&dt);
        assert_eq!(short.time_text, "14:05");
        assert_eq!(short.tooltip_text, "Tuesday, December 29, 2026");

        let with_seconds = ClockFormatter::new(true).format(&dt);
        assert_eq!(with_seconds.time_text, "14:05:09");
        assert_eq!(with_seconds.tooltip_text, "Tuesday, December 29, 2026");
    }

    #[test]
    fn clock_handles_leap_day_and_timezone_offset() {
        // 2024-02-29 23:30:00 UTC + 1h -> 2024-03-01 00:30:00 (Friday)
        let utc = ClockDateTime::from_unix_timestamp(1_709_249_400, 0);
        assert_eq!((utc.year, utc.month, utc.day), (2024, 2, 29));
        assert_eq!(utc.weekday, Weekday::Thursday);

        let plus_one = ClockDateTime::from_unix_timestamp(1_709_249_400, 3_600);
        assert_eq!((plus_one.year, plus_one.month, plus_one.day), (2024, 3, 1));
        assert_eq!((plus_one.hour, plus_one.minute), (0, 30));
        assert_eq!(plus_one.weekday, Weekday::Friday);
    }

    #[test]
    fn sni_service_and_path_parsing() {
        let (bus, path) =
            parse_sni_service_and_path("/org/ayatana/NotificationItem/nm", Some(":1.42"))
                .expect("object path with sender should parse");
        assert_eq!(bus, ":1.42");
        assert_eq!(path, "/org/ayatana/NotificationItem/nm");

        let (bus, path) =
            parse_sni_service_and_path("org.kde.StatusNotifierItem-99-1", None)
                .expect("well-known bus name should parse");
        assert_eq!(bus, "org.kde.StatusNotifierItem-99-1");
        assert_eq!(path, DEFAULT_SNI_OBJECT_PATH);

        assert!(parse_sni_service_and_path("/StatusNotifierItem", None).is_err());
        assert!(parse_sni_service_and_path("   ", Some(":1.1")).is_err());
    }

    #[test]
    fn sni_registry_register_update_and_unregister() {
        let mut registry = TrayRegistry::new();
        assert!(registry.is_empty());

        let mut nm = SniItem::new(":1.10", "/StatusNotifierItem");
        nm.item_id = "nm-applet".to_string();
        nm.icon_name = "network-wireless".to_string();
        nm.attention_icon_name = "network-offline".to_string();

        let id = nm.id.clone();
        assert!(registry.register_item(nm));
        assert_eq!(registry.len(), 1);
        assert_eq!(registry.visible_items().len(), 1);

        // Status transitions: Active -> Passive -> NeedsAttention
        assert!(registry.update_status(&id, SniStatus::Passive));
        assert_eq!(registry.visible_items().len(), 0);
        assert_eq!(registry.len(), 1);

        assert!(registry.update_status(&id, SniStatus::NeedsAttention));
        let item = registry.get(&id).expect("item should still be registered");
        assert_eq!(item.status, SniStatus::NeedsAttention);
        assert_eq!(item.effective_icon_name(), "network-offline");
        assert_eq!(registry.visible_items().len(), 1);

        // Unregister
        let removed = registry.unregister_item(&id);
        assert!(removed.is_some());
        assert!(registry.is_empty());
    }

    #[test]
    fn sni_pixmap_validation_and_icon_updates() {
        let valid = SniPixmap {
            width: 2,
            height: 2,
            argb32: vec![0xFF; 16],
        };
        let invalid = SniPixmap {
            width: 2,
            height: 2,
            argb32: vec![0xFF; 8],
        };
        assert!(valid.is_valid());
        assert!(!invalid.is_valid());

        let converted = convert_pixmaps(vec![(2, 2, vec![0xFF; 16]), (2, 2, vec![0xFF; 8])]);
        assert_eq!(converted.len(), 1);

        let mut registry = TrayRegistry::new();
        let item = SniItem::new(":1.20", "/StatusNotifierItem");
        let id = item.id.clone();
        registry.register_item(item);

        assert!(registry.update_icon(&id, "audio-volume-high".to_string(), converted));
        let stored = registry.get(&id).expect("item should exist");
        assert_eq!(stored.effective_icon_name(), "audio-volume-high");
        assert_eq!(stored.effective_pixmap().len(), 1);
    }

    #[test]
    fn tray_hit_testing_matches_items_and_clock() {
        let mut registry = TrayRegistry::new();
        let item_a = SniItem::new(":1.1", "/StatusNotifierItem");
        let mut item_b = SniItem::new(":1.2", "/StatusNotifierItem");
        item_b.status = SniStatus::Passive;
        let item_c = SniItem::new(":1.3", "/StatusNotifierItem");

        let id_a = item_a.id.clone();
        let id_c = item_c.id.clone();
        registry.register_item(item_a);
        registry.register_item(item_b);
        registry.register_item(item_c);

        let visible = registry.visible_items();
        assert_eq!(visible.len(), 2);

        let config = TrayLayoutConfig {
            icon_size: 22.0,
            spacing: 4.0,
            padding_x: 6.0,
            clock_width: 64.0,
        };
        // Origin (1000, 0), panel_height 32 -> icon_y = (32 - 22) / 2 = 5.0
        // item_a: x = 1006..1028, y = 5..27
        // item_c: x = 1032..1054, y = 5..27
        // clock:  x = 1058..1122, y = 0..32
        let slots = compute_tray_slots(&visible, 1000.0, 0.0, 32.0, &config);
        assert_eq!(slots.len(), 3);

        match hit_test(&slots, 1010.0, 16.0) {
            Some(TraySlotHit::Item { id, .. }) => assert_eq!(id, &id_a),
            other => panic!("expected item_a hit, got {other:?}"),
        }

        // Gap between item_a (ends at 1028) and item_c (starts at 1032)
        assert!(hit_test(&slots, 1030.0, 16.0).is_none());

        match hit_test(&slots, 1040.0, 16.0) {
            Some(TraySlotHit::Item { id, .. }) => assert_eq!(id, &id_c),
            other => panic!("expected item_c hit, got {other:?}"),
        }

        match hit_test(&slots, 1080.0, 2.0) {
            Some(TraySlotHit::Clock { .. }) => {}
            other => panic!("expected clock hit, got {other:?}"),
        }

        // Outside tray area
        assert!(hit_test(&slots, 999.0, 16.0).is_none());
        assert!(hit_test(&slots, 1122.0, 16.0).is_none());
    }
}
