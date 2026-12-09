//! Platform-independent recovery state machine, snapshot codec and driver contract.
//! Desktop runs a filesystem worker thread (`desktop`); the browser runs an IndexedDB + Web Locks
//! driver (`wordcraft-web`).

use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use web_time::Instant;
use wordcraft_doc::Document;

use super::RecoveryInfo;

pub const INTERVAL: Duration = Duration::from_secs(10);
pub const MAX_BYTES: u64 = 256 << 20;
pub const MAX_RECORDS: usize = 128;
pub const SNAPSHOT_VERSION: u32 = 1;

/// Version 1 recovery snapshot wrapping the native JSON document model.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoverySnapshot {
    pub version: u32,
    pub info: RecoveryInfo,
    pub generation: u64,
    pub document: Document,
}

impl RecoverySnapshot {
    /// Encode `self` as JSON within `limit` bytes and verify a round-trip decode preserves the
    /// full document before anything is committed to durable storage.
    pub fn encode_verified(&self, limit: u64) -> Result<Vec<u8>, SaveError> {
        let mut writer = Limited { inner: Vec::new(), remaining: limit, exceeded: false };
        let written = serde_json::to_writer(&mut writer, self).map_err(|e| e.to_string()).and_then(|()| writer.flush().map_err(|e| e.to_string()));
        if let Err(message) = written {
            return Err(SaveError { message, permanent: writer.exceeded });
        }
        let bytes = writer.inner;
        let check = Self::decode_json(&bytes, limit).map_err(SaveError::permanent)?;
        if check.document != self.document {
            return Err(SaveError::permanent("recovery format did not preserve the full document"));
        }
        Ok(bytes)
    }

    /// Decode and validate a version 1 snapshot from JSON bytes within `limit`.
    pub fn decode_json(bytes: &[u8], limit: u64) -> Result<Self, String> {
        if bytes.len() as u64 > limit {
            return Err("recovery copy exceeds 256 MiB".into());
        }
        let s: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if s.version != SNAPSHOT_VERSION || !id_ok(&s.info.id) {
            return Err("unsupported recovery file".into());
        }
        Ok(s)
    }
}

/// A 32-character ASCII hexadecimal record identifier.
pub fn id_ok(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Format 16 random bytes as a 32-character lowercase hexadecimal record id.
pub fn format_id(bytes: &[u8; 16]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Size-bounded `Write` adapter used during snapshot encoding.
pub(crate) struct Limited<W> {
    pub inner: W,
    pub remaining: u64,
    pub exceeded: bool,
}

impl<W: Write> Write for Limited<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            self.exceeded = true;
            return Err(io::Error::other("recovery snapshot or folder size limit exceeded"));
        }
        let n = self.inner.write(bytes)?;
        self.remaining -= n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// A failed snapshot write. `permanent` failures come from the snapshot itself (its size, the
/// folder/storage budget, a value the format cannot keep): writing the same document again would
/// fail the same way, so it is not retried until the document changes (#2625).
#[derive(Debug)]
pub struct SaveError {
    pub message: String,
    pub permanent: bool,
}

impl SaveError {
    pub fn permanent(message: impl Into<String>) -> Self {
        Self { message: message.into(), permanent: true }
    }
}

impl From<String> for SaveError {
    fn from(message: String) -> Self {
        Self { message, permanent: false }
    }
}

impl From<&str> for SaveError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// Work sent from the engine to the recovery backend.
pub enum RecoveryJob {
    /// Write `document`'s copy.
    Save(Box<RecoverySnapshot>, u64),
    Scan,
    Load(String, RecoveryRequest),
    /// Delete a record: an open document's copy it no longer needs, a closed document's, or one
    /// from an earlier run that the user discarded (`None`).
    Discard(String, Option<u64>),
    /// Release any backend lock held on `id` without deleting its stored snapshot (for example
    /// when an in-flight restore is cancelled because the target blank document changed).
    Release(String),
}

/// Successful completion payload from the recovery backend.
pub enum RecoveryOutcome {
    Done,
    Discarded(String),
    Loaded(Box<RecoverySnapshot>, RecoveryRequest),
}

/// Result reported by the recovery backend for a finished job (or startup scan).
pub struct RecoveryEvent {
    pub documents: Vec<RecoveryInfo>,
    pub outcome: Result<RecoveryOutcome, String>,
    /// The failure would repeat for the same document; see [`SaveError`].
    pub permanent: bool,
    /// The open document a failed save or discard was for.
    pub document: Option<u64>,
    /// The record a failed discard was for.
    pub discard: Option<String>,
}

/// Who asked for a restore, and whether the copy replaces that document (an untouched blank
/// one) or opens as another document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecoveryRequest {
    pub document: u64,
    pub revision: u64,
    pub replace: bool,
}

/// Host storage backend driving asynchronous recovery jobs.
pub trait RecoveryDriver {
    fn send(&mut self, job: RecoveryJob) -> Result<(), String>;
    fn try_recv(&mut self) -> Result<RecoveryEvent, mpsc::TryRecvError>;
    fn recv_blocking(&mut self) -> Result<RecoveryEvent, mpsc::RecvError> {
        Err(mpsc::RecvError)
    }
    /// Whether `recv_blocking` can synchronously wait for an in-flight job (true on desktop
    /// worker threads, false on single-threaded wasm32).
    fn can_block(&self) -> bool {
        false
    }
    /// Cadence between snapshots for dirty documents.
    fn interval(&self) -> Duration {
        INTERVAL
    }
    /// Generate a fresh 32-hex-char record id.
    fn new_id(&mut self) -> Result<String, String>;
}

#[cfg(not(target_arch = "wasm32"))]
pub type BoxedRecoveryDriver = Box<dyn RecoveryDriver + Send>;
#[cfg(target_arch = "wasm32")]
pub type BoxedRecoveryDriver = Box<dyn RecoveryDriver>;

/// One open document's recovery state: the record its copy is kept in, the revision that copy
/// holds, and when the next copy may be written. Each open document has its own, parked with it.
#[derive(Clone, Debug)]
pub(crate) struct Slot {
    pub id: Option<String>,
    pub revision: Option<u64>,
    pub due: Instant,
    /// A failed discard of this document's copy is tried again from then on.
    pub retry: Option<Instant>,
    /// Whether `due` has been clamped to a shorter backend interval since the document dirtied.
    pub armed: bool,
}

impl Default for Slot {
    fn default() -> Self {
        Self { id: None, revision: None, due: Instant::now() + INTERVAL, retry: None, armed: false }
    }
}

impl Slot {
    /// The document now keeps its copy in record `id`, which holds `revision`.
    pub fn adopt(&mut self, id: String, revision: u64, interval: Duration) {
        self.id = Some(id);
        self.revision = Some(revision);
        self.due = Instant::now() + interval;
        self.retry = None;
        self.armed = true;
    }

    /// Take in a report about this document's copy.
    pub fn apply(&mut self, applied: &Applied, interval: Duration) {
        match applied {
            Applied::Discarded(id) if self.id.as_deref() == Some(id) => {
                self.id = None;
                self.retry = None;
                self.armed = false;
            }
            Applied::Failed { discard, permanent, .. } => {
                let now = Instant::now();
                if *discard {
                    self.retry = Some(now + interval);
                } else if !permanent {
                    // A transient failure (a lock, an I/O error) is retried at the next
                    // interval; one the snapshot itself causes waits for the next edit.
                    self.revision = None;
                }
                self.due = now + interval;
                self.armed = true;
            }
            _ => {}
        }
    }
}

/// A worker report, for the session to apply to its documents.
pub(crate) enum Applied {
    Nothing,
    /// Record `id` is gone: no document keeps its copy there any more.
    Discarded(String),
    /// A restored copy, to open.
    Loaded(Box<RecoverySnapshot>, RecoveryRequest),
    /// Writing or discarding `document`'s copy failed.
    Failed {
        document: u64,
        discard: bool,
        permanent: bool,
    },
}

/// What [`Recovery::tick`] reads from an open document, and the document's [`Slot`].
pub(crate) struct DocRecovery<'a> {
    pub id: u64,
    /// Dirty and without a password: the document should have a current copy.
    pub wants_copy: bool,
    pub rev: u64,
    pub doc: &'a Document,
    pub path: Option<&'a Path>,
    pub file_name: Option<&'a str>,
    pub slot: &'a mut Slot,
}

/// Coordinates recovery jobs across every open document in the session.
pub(crate) struct Recovery {
    driver: BoxedRecoveryDriver,
    /// Every record the store found or wrote, this session's own included.
    pub documents: Vec<RecoveryInfo>,
    pub ready: bool,
    pub busy: bool,
    pub error: Option<String>,
    alive: bool,
    /// Records of closed documents waiting to be deleted, and whether that is queued.
    closed: Vec<(String, bool)>,
    /// Records whose backend lock must be released (e.g. cancelled restore) without deleting data.
    released: VecDeque<String>,
    /// A loaded copy that replaces its (untouched blank) document once that document is active.
    pub held: Option<(Box<RecoverySnapshot>, RecoveryRequest)>,
}

impl Recovery {
    pub fn start_with(driver: BoxedRecoveryDriver) -> Self {
        Self {
            driver,
            documents: Vec::new(),
            ready: false,
            busy: true,
            error: None,
            alive: true,
            closed: Vec::new(),
            released: VecDeque::new(),
            held: None,
        }
    }

    pub fn can_block(&self) -> bool {
        self.driver.can_block()
    }

    pub fn interval(&self) -> Duration {
        self.driver.interval()
    }

    fn queue(&mut self, job: RecoveryJob) -> Result<(), String> {
        if !self.alive {
            return Err("recovery worker is unavailable".into());
        }
        if self.busy {
            return Err("recovery is busy; try again when it finishes".into());
        }
        let preserve_error = matches!(job, RecoveryJob::Release(_));
        self.driver.send(job)?;
        self.busy = true;
        if !preserve_error {
            self.error = None;
        }
        Ok(())
    }

    /// The backend's answer to the job under way: waits for it when `block`, else only takes one
    /// that has arrived.
    pub fn receive(&mut self, block: bool) -> Option<RecoveryEvent> {
        let e = if block {
            if !self.busy || !self.driver.can_block() {
                return None;
            }
            self.driver.recv_blocking().map_err(|_| mpsc::TryRecvError::Disconnected)
        } else {
            self.driver.try_recv()
        };
        match e {
            Ok(e) => {
                self.busy = false;
                self.ready = true;
                self.documents.clone_from(&e.documents);
                Some(e)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.busy = false;
                self.alive = false;
                if self.error.is_none() {
                    self.error = Some("recovery worker is unavailable".into());
                }
                None
            }
        }
    }

    /// Run `job` now and wait for its answer (blocking backends only).
    fn run_now(&mut self, job: RecoveryJob) -> Result<RecoveryEvent, String> {
        self.queue(job)?;
        self.receive(true).ok_or_else(|| "recovery worker is unavailable".to_string())
    }

    /// Discard record `id` now (the worker must be idle) and wait for it.
    pub fn discard_now(&mut self, id: &str, document: Option<u64>) -> Result<RecoveryEvent, String> {
        self.run_now(RecoveryJob::Discard(id.into(), document))
    }

    /// A closed document's record: deleted at the next chance, and not listed meanwhile.
    pub fn close(&mut self, id: String) {
        self.released.retain(|c| c != &id);
        if !self.closed.iter().any(|(c, _)| *c == id) {
            self.closed.push((id, false));
        }
    }

    /// Enqueue a backend lock release for `id` (e.g. after a cancelled restore) without deleting
    /// the recovery record.
    pub fn release(&mut self, id: String) {
        if !self.released.iter().any(|c| c == &id) {
            self.released.push_back(id);
        }
    }
    /// Records the open documents of this session don't hold any more but haven't deleted yet.
    pub fn closing(&self) -> impl Iterator<Item = &str> {
        self.closed.iter().map(|(id, _)| id.as_str())
    }

    /// Closed documents' records not yet queued for deletion.
    pub fn take_closed(&mut self) -> Vec<String> {
        self.closed
            .iter_mut()
            .filter(|(_, queued)| !*queued)
            .map(|(id, queued)| {
                *queued = true;
                id.clone()
            })
            .collect()
    }

    /// Take in what the backend reported: the record lists here, and what the session applies
    /// to its documents.
    pub fn apply(&mut self, e: RecoveryEvent) -> Applied {
        match e.outcome {
            Ok(RecoveryOutcome::Done) => Applied::Nothing,
            Ok(RecoveryOutcome::Discarded(id)) => {
                self.closed.retain(|(c, _)| *c != id);
                Applied::Discarded(id)
            }
            Ok(RecoveryOutcome::Loaded(s, request)) => Applied::Loaded(s, request),
            Err(message) => {
                self.error = Some(message);
                if let Some(id) = &e.discard {
                    // A closed document's copy that can't be deleted stays listed, for the user
                    // to restore or discard.
                    self.closed.retain(|(c, _)| c != id);
                }
                match e.document {
                    Some(document) => Applied::Failed { document, discard: e.discard.is_some(), permanent: e.permanent },
                    None => Applied::Nothing,
                }
            }
        }
    }

    /// Queue at most one job: a closed document's discard first, then, document by document in
    /// the order given, a discard of a copy its document no longer needs (saved, closed without
    /// saving, password-protected) or a new copy of a dirty document whose interval has passed.
    pub fn tick<'a>(&mut self, docs: impl Iterator<Item = DocRecovery<'a>>, now: Instant) -> Result<(), String> {
        if self.busy || !self.ready || !self.alive {
            return Ok(());
        }
        if let Some(id) = self.released.front().cloned() {
            self.queue(RecoveryJob::Release(id))?;
            self.released.pop_front();
            return Ok(());
        }
        if let Some(at) = self.closed.iter().position(|(_, queued)| !queued) {
            let id = self.closed.get(at).map(|(id, _)| id.clone()).ok_or("recovery record list changed")?;
            self.queue(RecoveryJob::Discard(id, None))?;
            if let Some(c) = self.closed.get_mut(at) {
                c.1 = true;
            }
            return Ok(());
        }
        let interval = self.driver.interval();
        for d in docs {
            if !d.wants_copy {
                d.slot.armed = false;
                if let Some(id) = d.slot.id.clone()
                    && d.slot.retry.is_none_or(|t| now >= t)
                {
                    return self.queue(RecoveryJob::Discard(id, Some(d.id)));
                }
                continue;
            }
            if !d.slot.armed {
                d.slot.armed = true;
                if interval < INTERVAL {
                    d.slot.due = d.slot.due.min(now + interval);
                }
            }
            if d.slot.revision == Some(d.rev) || now < d.slot.due {
                continue;
            }
            let id = match &d.slot.id {
                Some(id) => id.clone(),
                None => self.driver.new_id()?,
            };
            let name = d
                .path
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
                .or_else(|| d.file_name.map(str::to_string))
                .unwrap_or_else(|| "Untitled draft".into());
            let info = RecoveryInfo { id: id.clone(), name, saved_at: crate::cmd::now_iso() };
            let snapshot = RecoverySnapshot { version: SNAPSHOT_VERSION, info, generation: 0, document: d.doc.clone() };
            self.queue(RecoveryJob::Save(Box::new(snapshot), d.id))?;
            d.slot.id = Some(id);
            d.slot.revision = Some(d.rev);
            d.slot.due = now + interval;
            return Ok(());
        }
        Ok(())
    }

    /// How long until [`tick`](Self::tick) has work, for a host that repaints only on demand.
    pub fn wait<'a>(&self, docs: impl Iterator<Item = (bool, u64, &'a Slot)>) -> Option<Duration> {
        if !self.alive || !self.ready || self.busy {
            return None;
        }
        let now = Instant::now();
        let min = Duration::from_millis(100);
        let interval = self.driver.interval();
        if !self.released.is_empty() || self.closed.iter().any(|(_, queued)| !queued) || self.held.as_ref().is_some_and(|(_, r)| !r.replace) {
            return Some(min);
        }
        docs.filter_map(|(wants_copy, rev, slot)| match (wants_copy, &slot.id) {
            (false, Some(_)) => Some(slot.retry.map_or(min, |t| t.saturating_duration_since(now))),
            (false, None) => None,
            (true, _) if slot.revision == Some(rev) => None,
            (true, _) => {
                let due = if !slot.armed && interval < INTERVAL { slot.due.min(now + interval) } else { slot.due };
                Some(due.saturating_duration_since(now))
            }
        })
        .min()
        .map(|d| d.max(min))
    }

    pub fn restore(&mut self, id: &str, request: RecoveryRequest) -> Result<(), String> {
        if !self.documents.iter().any(|d| d.id == id) {
            return Err("no such recovery copy".into());
        }
        if self.held.is_some() {
            return Err("another restored copy is waiting for its document".into());
        }
        self.queue(RecoveryJob::Load(id.into(), request))
    }

    pub fn discard(&mut self, id: &str) -> Result<(), String> {
        if !self.documents.iter().any(|d| d.id == id) {
            return Err("no such recovery copy".into());
        }
        self.queue(RecoveryJob::Discard(id.into(), None))
    }

    pub fn refresh(&mut self) -> Result<(), String> {
        self.queue(RecoveryJob::Scan)
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_BYTES, RecoveryDriver, RecoveryEvent, RecoveryJob, RecoveryOutcome, RecoverySnapshot, SNAPSHOT_VERSION, format_id, id_ok};
    use crate::Session;
    use crate::recovery::RecoveryInfo;
    use serde_json::json;
    use std::collections::{BTreeMap, VecDeque};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;
    use wordcraft_doc::{Document, StoryRef};

    struct SharedMemStore {
        records: BTreeMap<String, Vec<u8>>,
        next_id: u64,
        /// Simulates browser Web Locks held by another live tab.
        other_tab_locks: Vec<String>,
        /// Simulates browser Web Locks currently held by this tab's worker.
        held_locks: Vec<String>,
    }

    impl SharedMemStore {
        fn new() -> Arc<Mutex<Self>> {
            Arc::new(Mutex::new(Self { records: BTreeMap::new(), next_id: 1, other_tab_locks: Vec::new(), held_locks: Vec::new() }))
        }

        fn inventory(&self) -> Vec<RecoveryInfo> {
            let mut out: Vec<RecoveryInfo> = self
                .records
                .iter()
                .filter(|(id, _)| !self.other_tab_locks.contains(id))
                .filter_map(|(_, bytes)| RecoverySnapshot::decode_json(bytes, MAX_BYTES).ok().map(|s| s.info))
                .collect();
            out.sort_by(|a, b| b.saved_at.cmp(&a.saved_at).then(a.id.cmp(&b.id)));
            out
        }
    }

    /// In-memory non-blocking driver modeling the browser IndexedDB + Web Locks backend.
    struct AsyncMemDriver {
        store: Arc<Mutex<SharedMemStore>>,
        events: VecDeque<RecoveryEvent>,
        interval: Duration,
    }

    impl AsyncMemDriver {
        fn new(store: Arc<Mutex<SharedMemStore>>, interval: Duration) -> Self {
            let mut events = VecDeque::new();
            let docs = store.lock().unwrap().inventory();
            events.push_back(RecoveryEvent { documents: docs, outcome: Ok(RecoveryOutcome::Done), permanent: false, document: None, discard: None });
            Self { store, events, interval }
        }
    }

    impl RecoveryDriver for AsyncMemDriver {
        fn send(&mut self, job: RecoveryJob) -> Result<(), String> {
            let mut store = self.store.lock().unwrap();
            let mut permanent = false;
            let (mut document, mut discard) = (None, None);
            let outcome = match job {
                RecoveryJob::Save(mut s, doc_id) => {
                    document = Some(doc_id);
                    s.generation = 1;
                    match s.encode_verified(MAX_BYTES) {
                        Ok(bytes) => {
                            if !store.held_locks.contains(&s.info.id) {
                                store.held_locks.push(s.info.id.clone());
                            }
                            store.records.insert(s.info.id.clone(), bytes);
                            Ok(RecoveryOutcome::Done)
                        }
                        Err(e) => {
                            permanent = e.permanent;
                            Err(e.message)
                        }
                    }
                }
                RecoveryJob::Scan => Ok(RecoveryOutcome::Done),
                RecoveryJob::Load(id, req) => match store.records.get(&id).cloned() {
                    Some(bytes) => {
                        if !store.held_locks.contains(&id) {
                            store.held_locks.push(id.clone());
                        }
                        match RecoverySnapshot::decode_json(&bytes, MAX_BYTES) {
                            Ok(s) => Ok(RecoveryOutcome::Loaded(Box::new(s), req)),
                            Err(e) => {
                                store.held_locks.retain(|l| l != &id);
                                Err(e)
                            }
                        }
                    }
                    None => Err("no such recovery copy".into()),
                },
                RecoveryJob::Discard(id, doc_id) => {
                    document = doc_id;
                    discard = Some(id.clone());
                    if store.other_tab_locks.contains(&id) {
                        Err("recovery copy is in use by another tab".into())
                    } else {
                        store.records.remove(&id);
                        store.held_locks.retain(|l| l != &id);
                        Ok(RecoveryOutcome::Discarded(id))
                    }
                }
                RecoveryJob::Release(id) => {
                    store.held_locks.retain(|l| l != &id);
                    Ok(RecoveryOutcome::Done)
                }
            };
            if outcome.is_ok() {
                (document, discard) = (None, None);
            }
            self.events.push_back(RecoveryEvent { documents: store.inventory(), outcome, permanent, document, discard });
            Ok(())
        }

        fn try_recv(&mut self) -> Result<RecoveryEvent, mpsc::TryRecvError> {
            self.events.pop_front().ok_or(mpsc::TryRecvError::Empty)
        }

        fn can_block(&self) -> bool {
            false
        }

        fn interval(&self) -> Duration {
            self.interval
        }

        fn new_id(&mut self) -> Result<String, String> {
            let mut store = self.store.lock().unwrap();
            let n = store.next_id;
            store.next_id += 1;
            let mut bytes = [0u8; 16];
            bytes[8..].copy_from_slice(&n.to_be_bytes());
            Ok(format_id(&bytes))
        }
    }

    fn settle(s: &mut Session) -> bool {
        let mut restored = false;
        for _ in 0..8 {
            restored |= s.recovery_tick();
            if s.recovery_ready() && !s.recovery_busy() {
                break;
            }
        }
        restored
    }

    #[test]
    fn snapshot_encode_verified_round_trip_and_limits() {
        let doc = Document::from_text("Browser crash recovery payload");
        let info = RecoveryInfo { id: "0123456789abcdef0123456789abcdef".into(), name: "Draft.docx".into(), saved_at: "2026-12-08T16:00:00Z".into() };
        let snap = RecoverySnapshot { version: SNAPSHOT_VERSION, info, generation: 1, document: doc.clone() };
        let bytes = snap.encode_verified(MAX_BYTES).unwrap();
        let decoded = RecoverySnapshot::decode_json(&bytes, MAX_BYTES).unwrap();
        assert_eq!(decoded.document, doc);
        assert_eq!(decoded.info.name, "Draft.docx");
        assert!(id_ok(&decoded.info.id));

        // Size limit exceeded is marked permanent so it is not retried until the next edit.
        let too_small = snap.encode_verified(32).unwrap_err();
        assert!(too_small.permanent);

        // Wrong version or malformed id is rejected.
        let mut bad = snap;
        bad.version = 99;
        let bad_bytes = serde_json::to_vec(&bad).unwrap();
        assert!(RecoverySnapshot::decode_json(&bad_bytes, MAX_BYTES).is_err());
    }

    #[test]
    fn non_blocking_driver_flush_crash_and_restore_into_blank() {
        let store = SharedMemStore::new();

        // Tab 1: opens a hosted file (file_name set, path None), makes an edit, flushes before crash.
        let mut tab1 = Session::new(Document::new());
        tab1.enable_recovery_with(Box::new(AsyncMemDriver::new(Arc::clone(&store), Duration::from_secs(2))));
        settle(&mut tab1);
        tab1.file_name = Some("Quarterly Plan.docx".into());
        tab1.run("text.insert", &json!({"text": "Unsaved edits before browser crash"})).unwrap();
        tab1.flush_recovery_now();
        settle(&mut tab1);
        assert_eq!(store.lock().unwrap().records.len(), 1);
        assert!(tab1.recovery_documents().is_empty(), "open document's own copy is hidden");
        drop(tab1);

        // Tab 2: fresh launch after crash sees the copy named after the hosted file and restores it.
        let mut tab2 = Session::new(Document::new());
        tab2.enable_recovery_with(Box::new(AsyncMemDriver::new(Arc::clone(&store), Duration::from_secs(2))));
        settle(&mut tab2);
        let listed = tab2.recovery_documents();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "Quarterly Plan.docx");
        let id = listed[0].id.clone();

        let initial_doc_id = tab2.document_id();
        tab2.run("file.recover", &json!({"restore": id})).unwrap();
        let restored = settle(&mut tab2);
        assert!(restored, "recovery_tick reports restore when replacing an untouched blank");
        assert_ne!(tab2.document_id(), initial_doc_id);
        assert_eq!(tab2.documents().len(), 1, "replaces the untouched blank instead of opening a second document");
        assert!(tab2.dirty);
        assert!(tab2.path.is_none());
        assert!(tab2.file_name.is_none(), "restored copy never overwrites an earlier hosted file");
        assert_eq!(tab2.doc.plain_text(StoryRef::Body), "Unsaved edits before browser crash");

        // Saving clears dirty and discards the recovery copy on the next tick.
        tab2.dirty = false;
        settle(&mut tab2);
        assert!(store.lock().unwrap().records.is_empty(), "saved document's recovery copy is discarded");
    }

    #[test]
    fn non_blocking_password_protection_schedules_discard() {
        let store = SharedMemStore::new();
        let mut s = Session::new(Document::new());
        s.enable_recovery_with(Box::new(AsyncMemDriver::new(Arc::clone(&store), Duration::from_secs(2))));
        settle(&mut s);
        s.run("text.insert", &json!({"text": "Secret draft"})).unwrap();
        s.flush_recovery_now();
        settle(&mut s);
        assert_eq!(store.lock().unwrap().records.len(), 1);

        s.clear_recovery_before_password().unwrap();
        settle(&mut s);
        assert!(store.lock().unwrap().records.is_empty(), "plaintext recovery copy discarded before encrypting");
    }

    #[test]
    fn live_tab_lock_hides_other_tabs_recovery_copy() {
        let store = SharedMemStore::new();
        let mut tab1 = Session::new(Document::new());
        tab1.enable_recovery_with(Box::new(AsyncMemDriver::new(Arc::clone(&store), Duration::from_secs(2))));
        settle(&mut tab1);
        tab1.run("text.insert", &json!({"text": "Live edit in tab 1"})).unwrap();
        tab1.flush_recovery_now();
        settle(&mut tab1);
        let id = store.lock().unwrap().records.keys().next().unwrap().clone();
        store.lock().unwrap().other_tab_locks.push(id.clone());

        let mut tab2 = Session::new(Document::new());
        tab2.enable_recovery_with(Box::new(AsyncMemDriver::new(Arc::clone(&store), Duration::from_secs(2))));
        settle(&mut tab2);
        assert!(tab2.recovery_documents().is_empty(), "records locked by another live tab are skipped");

        // Once tab 1 crashes and its Web Lock releases, tab 2 refreshes and sees the copy.
        store.lock().unwrap().other_tab_locks.clear();
        tab2.run("file.recover", &json!({"refresh": true})).unwrap();
        settle(&mut tab2);
        assert_eq!(tab2.recovery_documents().len(), 1);
        assert_eq!(tab2.recovery_documents()[0].id, id);
    }

    #[test]
    fn cancelled_restore_releases_lock_and_preserves_error() {
        let store = SharedMemStore::new();
        let mut tab1 = Session::new(Document::new());
        tab1.enable_recovery_with(Box::new(AsyncMemDriver::new(Arc::clone(&store), Duration::from_secs(2))));
        settle(&mut tab1);
        tab1.run("text.insert", &json!({"text": "Saved before crash"})).unwrap();
        tab1.flush_recovery_now();
        settle(&mut tab1);
        let id = store.lock().unwrap().records.keys().next().unwrap().clone();
        drop(tab1);
        store.lock().unwrap().held_locks.clear();

        // Tab 2 starts on an untouched blank, requests restore, then edits before the tick lands.
        let mut tab2 = Session::new(Document::new());
        tab2.enable_recovery_with(Box::new(AsyncMemDriver::new(Arc::clone(&store), Duration::from_secs(2))));
        settle(&mut tab2);
        tab2.run("file.recover", &json!({"restore": id})).unwrap();
        assert!(store.lock().unwrap().held_locks.contains(&id), "load acquires the record lock");

        tab2.run("text.insert", &json!({"text": "User started typing"})).unwrap();
        let restored = settle(&mut tab2);
        assert!(!restored, "edited document must not be overwritten by cancelled restore");
        assert_eq!(tab2.doc.plain_text(StoryRef::Body), "User started typing");
        assert!(
            tab2.recovery_error().is_some_and(|e| e.contains("Recovery cancelled")),
            "cancellation error is preserved across background lock release"
        );
        assert!(!store.lock().unwrap().held_locks.contains(&id), "cancelled restore enqueues Release so the backend lock is not leaked");
    }
}
