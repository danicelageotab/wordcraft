/// Largest document kept in browser recent-document storage (32 MiB): keeps IndexedDB bounded
/// while covering ordinary documents.
pub const MAX_RECENT_DOCUMENT_BYTES: usize = 32 << 20;
/// Largest total footprint kept in browser recent-document storage (128 MiB): caps aggregate
/// IndexedDB usage across recent entries with least-recently-used eviction.
pub const MAX_RECENT_TOTAL_BYTES: usize = 128 << 20;

/// Outcome of an asynchronous recent-document operation from browser storage (IndexedDB).
#[derive(Debug)]
pub enum RecentOpenEvent {
    /// Stored bytes for request `id` and recent entry `path`.
    Loaded { id: u64, path: String, bytes: Vec<u8> },
    /// Request `id` for `path` had no stored copy in browser storage.
    Missing { id: u64, path: String },
    /// Request `id` for `path` could not be read from browser storage.
    Failed { id: u64, path: String, error: String },
    /// Keys currently available in browser recent storage, delivered once on start-up so entries
    /// that cannot be reopened (from an earlier build or cleared storage) are pruned from Recent.
    Inventory(Vec<String>),
}

/// A file sent by a hosting web page (`<app>:open`), carrying an optional stable source identifier
/// (such as a Google Drive file ID) separately from its display filename.
#[derive(Clone, Debug)]
pub struct HostOpen {
    pub name: String,
    pub source_id: Option<String>,
    pub bytes: std::sync::Arc<[u8]>,
}

/// A hosting page's answer (`<app>:saved`) to a hosted Save As that carried an id: the save with
/// that ticket ([`craft::host::PickId`]) is stored, and, when the page says, in which file. A page
/// that stored an untitled document as a new file the user named there (GeoSuite's New in Drive)
/// names it here, as `<app>:open` names a file the page sends.
#[derive(Clone, Debug)]
pub struct HostSaved {
    pub ticket: u64,
    pub name: Option<String>,
    pub source_id: Option<String>,
}

/// Platform services injected by the host. Files, the clipboard, animations and preferences
/// reach the app through the framework's host, not through here.
#[derive(Default)]
pub struct Services {
    /// Printing: the print job layer over the host's jobs (desktop printers, the browser's print
    /// dialog on the web).
    pub print: Option<craft::print::spool::Spool>,
    /// Web: told whether the document has unsaved changes after each pass, for the browser's
    /// leave-page guard (`beforeunload` runs between frames and can't ask the app).
    pub on_dirty: Option<Box<dyn Fn(bool)>>,
    /// Web: keep a font the user added (stored file name, original bytes) for the next visit
    /// (#582). Desktop fonts are stored by the font database itself, in the app's font folder.
    pub store_font: Option<Box<dyn Fn(&str, &[u8])>>,
    /// Web: forget a stored font (its stored file name) once the user removes it.
    pub forget_font: Option<Box<dyn Fn(&str)>>,
    /// Web: keep a recently opened or saved document (its name, file bytes) for reopening from
    /// File › Home and File › Open on later visits. Desktop reopens directly from disk.
    pub store_recent: Option<Box<dyn Fn(&str, &[u8])>>,
    /// Web: forget one stored recent document (removed from Recent, evicted, or oversized).
    pub forget_recent: Option<Box<dyn Fn(&str)>>,
    /// Web: move a stored recent document from `old` to `new` (`file.rename`).
    pub rename_recent: Option<Box<dyn Fn(&str, &str)>>,
    /// Web: forget every stored recent document (`ui.recentClear`).
    pub clear_recent: Option<Box<dyn Fn()>>,
    /// Web: start reading the stored recent document `path` for request `id`; the outcome arrives
    /// through [`Self::take_recent_events`]. `None` on desktop.
    pub open_recent: Option<Box<dyn Fn(u64, &str)>>,
    /// Web: drain pending [`RecentOpenEvent`]s from browser recent-document storage.
    pub take_recent_events: Option<Box<dyn Fn() -> Vec<RecentOpenEvent>>>,
    /// Web: read the latest persisted recent keys from storage before pruning start-up orphans so
    /// a sibling tab's newly cached document is never treated as orphaned.
    pub reload_recent_keys: Option<Box<dyn Fn() -> std::collections::HashSet<String>>>,
    /// Web: drain pending host-delivered opens (`<app>:open`) carrying optional source IDs.
    pub take_host_opens: Option<Box<dyn Fn() -> Vec<HostOpen>>>,
    /// Web: drain the hosting page's answers to hosted Save As saves (`<app>:saved`).
    pub take_host_saves: Option<Box<dyn Fn() -> Vec<HostSaved>>>,
    /// Web: request browser to query and load local installed fonts (`window.queryLocalFonts()`).
    pub load_system_fonts: Option<Box<dyn Fn()>>,
    /// Web: read the browser's async Clipboard API (`navigator.clipboard.read()` / `readText()`)
    /// when a Paste button or menu item runs outside a browser `paste` event. Once the flavors
    /// arrive via [`craft::platform::clipboard::LateOffers`], `WordApp::paste_arrived` runs the
    /// pending paste command. `None` on desktop, where the system clipboard reads synchronously.
    pub read_clipboard: Option<Box<dyn Fn()>>,
    /// Desktop: File › Options › General › Make WordCraft the default for Word documents (#295),
    /// only from that button (never a programmatic command). Windows opens the Settings app's
    /// Default apps page (apps can't set defaults themselves); Linux and BSD set it with
    /// `xdg-mime`. `None` (web, macOS) hides the button; macOS shows how to do it in Finder
    /// instead. An error means nothing changed.
    #[cfg(not(target_arch = "wasm32"))]
    pub make_default_app: Option<Box<dyn Fn() -> Result<craft::platform::default_app::DefaultApp, craft::platform::default_app::DefaultAppError>>>,
    /// Desktop: the app's own user templates folder (`Templates` in the settings folder, #2852),
    /// used while File › Options names none. File › New lists personal templates from it and Save
    /// as Word Template starts in it. `None` (web) hides personal templates.
    pub templates_dir: Option<std::path::PathBuf>,
    /// Files the system asked the app to open, and files dropped on a window, read once per frame.
    pub intake: Option<craft::platform::open::FileIntake>,
}
