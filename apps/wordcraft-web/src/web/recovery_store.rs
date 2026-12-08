//! Browser document recovery backed by IndexedDB and the Web Locks API.
//!
//! Snapshots use the same Version 1 native JSON format (`RecoverySnapshot`) as desktop recovery
//! and live in a dedicated IndexedDB database (`wordcraft-recovery`, store `snapshots`) so they
//! never collide with `font_store`'s `wordcraft` database. Each active record holds an exclusive
//! browser Web Lock (`wordcraft-recovery:<id>`) that the browser releases automatically when the
//! tab closes or crashes; other live tabs skip locked records during scan and cannot overwrite or
//! discard them.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::mpsc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use wasm_bindgen::JsCast as _;
use wasm_bindgen::JsValue;
use wasm_bindgen::closure::Closure;
use web_sys::{IdbDatabase, IdbRequest, IdbTransaction, IdbTransactionMode};
use wordcraft_engine::Session;
use wordcraft_engine::recovery::{
    MAX_BYTES, MAX_RECORDS, RecoveryDriver, RecoveryEvent, RecoveryInfo, RecoveryJob, RecoveryOutcome, RecoverySnapshot, SaveError, format_id, id_ok,
};

const DB_NAME: &str = "wordcraft-recovery";
const DB_VERSION: u32 = 1;
const STORE: &str = "snapshots";
const LOCK_PREFIX: &str = "wordcraft-recovery:";
/// Browser snapshots run more frequently than desktop's 10 s so edits survive a quick tab close
/// or crash.
const WEB_INTERVAL: Duration = Duration::from_secs(2);

/// Enable browser recovery on `session` with IndexedDB persistence and `ctx` repaint wakeups.
pub fn enable(session: &mut Session, ctx: egui::Context) {
    session.enable_recovery_with(Box::new(WebRecoveryDriver::start(ctx)));
}

fn js_err(e: JsValue) -> String {
    if let Some(s) = e.as_string() {
        return s;
    }
    if let Ok(name) = js_sys::Reflect::get(&e, &JsValue::from_str("name"))
        && let Some(name) = name.as_string()
    {
        let msg = js_sys::Reflect::get(&e, &JsValue::from_str("message")).ok().and_then(|v| v.as_string()).unwrap_or_default();
        return if msg.is_empty() { name } else { format!("{name}: {msg}") };
    }
    format!("{e:?}")
}

fn is_quota_error(e: &str) -> bool {
    e.contains("QuotaExceededError") || e.contains("quota")
}

/// Wait for an IndexedDB request to complete and return its result.
async fn idb_done(req: &IdbRequest) -> Result<JsValue, String> {
    let promise = js_sys::Promise::new(&mut |resolve: js_sys::Function, reject: js_sys::Function| {
        let ok_req = req.clone();
        let ok = Closure::once(move || {
            let _ = resolve.call1(&JsValue::UNDEFINED, &ok_req.result().unwrap_or(JsValue::UNDEFINED));
        });
        let err_req = req.clone();
        let err = Closure::once(move || {
            let e = err_req.error().ok().flatten().map(JsValue::from).unwrap_or(JsValue::UNDEFINED);
            let _ = reject.call1(&JsValue::UNDEFINED, &e);
        });
        req.set_onsuccess(Some(ok.as_ref().unchecked_ref()));
        req.set_onerror(Some(err.as_ref().unchecked_ref()));
        ok.forget();
        err.forget();
    });
    wasm_bindgen_futures::JsFuture::from(promise).await.map_err(js_err)
}

/// Wait for an IndexedDB readwrite transaction to commit (durability barrier).
async fn tx_done(tx: &IdbTransaction) -> Result<(), String> {
    let promise = js_sys::Promise::new(&mut |resolve: js_sys::Function, reject: js_sys::Function| {
        let ok = Closure::once(move || {
            let _ = resolve.call0(&JsValue::UNDEFINED);
        });
        let err_tx = tx.clone();
        let err_reject = reject.clone();
        let err = Closure::once(move || {
            let e = err_tx.error().map(JsValue::from).unwrap_or(JsValue::UNDEFINED);
            let _ = err_reject.call1(&JsValue::UNDEFINED, &e);
        });
        let abort_tx = tx.clone();
        let abort = Closure::once(move || {
            let e = abort_tx.error().map(JsValue::from).unwrap_or_else(|| JsValue::from_str("IndexedDB transaction aborted"));
            let _ = reject.call1(&JsValue::UNDEFINED, &e);
        });
        tx.set_oncomplete(Some(ok.as_ref().unchecked_ref()));
        tx.set_onerror(Some(err.as_ref().unchecked_ref()));
        tx.set_onabort(Some(abort.as_ref().unchecked_ref()));
        ok.forget();
        err.forget();
        abort.forget();
    });
    wasm_bindgen_futures::JsFuture::from(promise).await.map(|_| ()).map_err(js_err)
}

async fn open_db() -> Result<IdbDatabase, String> {
    let factory = web_sys::window().ok_or("no window")?.indexed_db().map_err(js_err)?.ok_or("IndexedDB is unavailable")?;
    let req = factory.open_with_u32(DB_NAME, DB_VERSION).map_err(js_err)?;
    let upgrade_req = req.clone();
    let upgrade = Closure::<dyn FnMut()>::new(move || {
        let Ok(val) = upgrade_req.result() else { return };
        let Ok(db) = val.dyn_into::<IdbDatabase>() else { return };
        if !db.object_store_names().contains(STORE) {
            let _ = db.create_object_store(STORE);
        }
    });
    req.set_onupgradeneeded(Some(upgrade.as_ref().unchecked_ref()));
    let db = idb_done(&req).await;
    req.set_onupgradeneeded(None);
    drop(upgrade);
    db?.dyn_into::<IdbDatabase>().map_err(js_err)
}

/// Access `navigator.locks` dynamically via reflection so stable `web-sys` builds without
/// `web_sys_unstable_apis`.
fn lock_manager() -> Option<JsValue> {
    let nav = web_sys::window()?.navigator();
    let locks = js_sys::Reflect::get(&nav, &JsValue::from_str("locks")).ok()?;
    (!locks.is_undefined() && !locks.is_null()).then_some(locks)
}

/// Extract snapshot bytes from an IndexedDB record value (`Uint8Array` or `{ bytes: Uint8Array }`).
fn record_bytes(val: &JsValue) -> Option<Vec<u8>> {
    if let Ok(arr) = val.clone().dyn_into::<js_sys::Uint8Array>() {
        return Some(arr.to_vec());
    }
    let field = js_sys::Reflect::get(val, &JsValue::from_str("bytes")).ok()?;
    field.dyn_into::<js_sys::Uint8Array>().ok().map(|arr| arr.to_vec())
}

struct WebStore {
    entries: BTreeMap<String, RecoveryInfo>,
    generations: HashMap<String, u64>,
    /// Release callbacks for Web Locks held by this tab, keyed by record id.
    locks: HashMap<String, js_sys::Function>,
}

impl WebStore {
    fn new() -> Self {
        Self { entries: BTreeMap::new(), generations: HashMap::new(), locks: HashMap::new() }
    }

    fn inventory(&self) -> Vec<RecoveryInfo> {
        let mut v: Vec<_> = self.entries.values().cloned().collect();
        v.sort_by(|a, b| b.saved_at.cmp(&a.saved_at).then(a.id.cmp(&b.id)));
        v
    }

    async fn other_tab_locks(&self) -> HashSet<String> {
        let mut held = HashSet::new();
        let Some(locks) = lock_manager() else { return held };
        let Ok(query_fn) = js_sys::Reflect::get(&locks, &JsValue::from_str("query")).and_then(|v| v.dyn_into::<js_sys::Function>()) else {
            return held;
        };
        let Ok(promise) = query_fn.call0(&locks).and_then(|v| v.dyn_into::<js_sys::Promise>()) else {
            return held;
        };
        let Ok(state) = wasm_bindgen_futures::JsFuture::from(promise).await else {
            return held;
        };
        let Ok(list) = js_sys::Reflect::get(&state, &JsValue::from_str("held")) else {
            return held;
        };
        for item in js_sys::Array::from(&list).iter() {
            if let Ok(name) = js_sys::Reflect::get(&item, &JsValue::from_str("name"))
                && let Some(name) = name.as_string()
                && let Some(id) = name.strip_prefix(LOCK_PREFIX)
                && !self.locks.contains_key(id)
            {
                held.insert(id.to_string());
            }
        }
        held
    }

    /// Try to acquire an exclusive Web Lock for `id` without blocking. Once held, the browser
    /// automatically releases it if this tab closes or crashes.
    async fn acquire_lock(&mut self, id: &str) -> Result<(), String> {
        if self.locks.contains_key(id) {
            return Ok(());
        }
        let Some(locks) = lock_manager() else {
            return Ok(());
        };
        let Ok(req_fn) = js_sys::Reflect::get(&locks, &JsValue::from_str("request")).and_then(|v| v.dyn_into::<js_sys::Function>()) else {
            return Ok(());
        };
        let opts = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&opts, &JsValue::from_str("ifAvailable"), &JsValue::TRUE);
        let lock_name = format!("{LOCK_PREFIX}{id}");
        let release_slot: Rc<RefCell<Option<js_sys::Function>>> = Rc::new(RefCell::new(None));
        let slot_for_cb = Rc::clone(&release_slot);

        let acquired_promise = js_sys::Promise::new(&mut |resolve_outer: js_sys::Function, _reject_outer: js_sys::Function| {
            let slot = Rc::clone(&slot_for_cb);
            let resolve_cb = resolve_outer.clone();
            let cb = Closure::once(move |lock: JsValue| -> JsValue {
                if lock.is_null() || lock.is_undefined() {
                    let _ = resolve_cb.call1(&JsValue::UNDEFINED, &JsValue::FALSE);
                    return JsValue::UNDEFINED;
                }
                let hold = js_sys::Promise::new(&mut |release: js_sys::Function, _| {
                    *slot.borrow_mut() = Some(release);
                });
                let _ = resolve_cb.call1(&JsValue::UNDEFINED, &JsValue::TRUE);
                hold.into()
            });
            if req_fn.call3(&locks, &JsValue::from_str(&lock_name), &opts, cb.as_ref().unchecked_ref()).is_err() {
                let _ = resolve_outer.call1(&JsValue::UNDEFINED, &JsValue::TRUE);
            }
            cb.forget();
        });

        let acquired = wasm_bindgen_futures::JsFuture::from(acquired_promise).await.ok().and_then(|v| v.as_bool()).unwrap_or(false);
        if !acquired {
            return Err("recovery copy is in use by another tab".into());
        }
        if let Some(release) = release_slot.borrow_mut().take() {
            self.locks.insert(id.to_string(), release);
        }
        Ok(())
    }

    fn release_lock(&mut self, id: &str) {
        if let Some(release) = self.locks.remove(id) {
            let _ = release.call0(&JsValue::UNDEFINED);
        }
    }

    async fn scan(&mut self) -> Result<(), String> {
        let db = open_db().await?;
        let store = db.transaction_with_str(STORE).map_err(js_err)?.object_store(STORE).map_err(js_err)?;
        let keys = js_sys::Array::from(&idb_done(&store.get_all_keys().map_err(js_err)?).await?);
        let values = js_sys::Array::from(&idb_done(&store.get_all().map_err(js_err)?).await?);
        let others = self.other_tab_locks().await;
        let mut entries = BTreeMap::new();
        let mut generations = HashMap::new();
        let mut unreadable = false;
        let count = keys.length().min(values.length());
        for i in 0..count {
            let Some(id) = keys.get(i).as_string() else { continue };
            if !id_ok(&id) || others.contains(&id) {
                continue;
            }
            if entries.len() >= MAX_RECORDS {
                break;
            }
            let Some(bytes) = record_bytes(&values.get(i)) else {
                unreadable = true;
                log::warn!("recovery: unreadable record {id}");
                continue;
            };
            match RecoverySnapshot::decode_json(&bytes, MAX_BYTES) {
                Ok(s) if s.info.id == id => {
                    generations.insert(id.clone(), s.generation);
                    entries.insert(id, s.info);
                }
                Ok(_) => {
                    unreadable = true;
                    log::warn!("recovery: mismatched record {id}");
                }
                Err(e) => {
                    unreadable = true;
                    log::warn!("recovery: unreadable {id}: {e}");
                }
            }
        }
        self.entries = entries;
        self.generations = generations;
        if unreadable { Err("Some recovery files could not be read. Earlier valid copies are listed when available.".into()) } else { Ok(()) }
    }

    async fn save(&mut self, mut snapshot: RecoverySnapshot) -> Result<(), SaveError> {
        let id = snapshot.info.id.clone();
        if !id_ok(&id) {
            return Err(SaveError::permanent("invalid recovery id"));
        }
        if !self.entries.contains_key(&id) && self.entries.len() >= MAX_RECORDS {
            return Err(SaveError::permanent("recovery store is full; discard an older copy"));
        }
        self.acquire_lock(&id).await?;
        let next_gen = self.generations.get(&id).copied().unwrap_or(0).checked_add(1).ok_or("recovery generation overflow")?;
        snapshot.generation = next_gen;
        let bytes = snapshot.encode_verified(MAX_BYTES)?;

        let db = open_db().await?;
        let tx = db.transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite).map_err(js_err)?;
        let store = tx.object_store(STORE).map_err(js_err)?;
        let payload = js_sys::Uint8Array::from(bytes.as_slice());
        let req = store.put_with_key(&payload, &JsValue::from_str(&id)).map_err(js_err)?;
        idb_done(&req).await.map_err(|e| if is_quota_error(&e) { SaveError::permanent(e) } else { SaveError::from(e) })?;
        tx_done(&tx).await.map_err(|e| if is_quota_error(&e) { SaveError::permanent(e) } else { SaveError::from(e) })?;

        self.generations.insert(id.clone(), next_gen);
        self.entries.insert(id, snapshot.info);
        Ok(())
    }

    async fn load(&mut self, id: &str) -> Result<RecoverySnapshot, String> {
        if !self.entries.contains_key(id) {
            return Err("no such recovery copy".into());
        }
        self.acquire_lock(id).await?;
        let db = open_db().await?;
        let store = db.transaction_with_str(STORE).map_err(js_err)?.object_store(STORE).map_err(js_err)?;
        let val = idb_done(&store.get(&JsValue::from_str(id)).map_err(js_err)?).await?;
        if val.is_undefined() || val.is_null() {
            self.entries.remove(id);
            self.release_lock(id);
            return Err("no such recovery copy".into());
        }
        let bytes = record_bytes(&val).ok_or_else(|| "unreadable recovery copy".to_string())?;
        let snapshot = RecoverySnapshot::decode_json(&bytes, MAX_BYTES)?;
        if snapshot.info.id != id {
            return Err("mismatched recovery copy".into());
        }
        Ok(snapshot)
    }

    async fn discard(&mut self, id: &str) -> Result<(), String> {
        if !id_ok(id) {
            return Err("invalid recovery id".into());
        }
        self.acquire_lock(id).await?;
        let db = open_db().await?;
        let tx = db.transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite).map_err(js_err)?;
        let store = tx.object_store(STORE).map_err(js_err)?;
        let req = store.delete(&JsValue::from_str(id)).map_err(js_err)?;
        idb_done(&req).await?;
        tx_done(&tx).await?;
        self.entries.remove(id);
        self.generations.remove(id);
        self.release_lock(id);
        Ok(())
    }
}

/// Single-threaded async job queue connecting the synchronous frame loop to the `spawn_local`
/// IndexedDB worker without extra crates.
struct JobQueue {
    items: VecDeque<RecoveryJob>,
    waker: Option<Waker>,
    closed: bool,
}

#[derive(Clone)]
struct JobChannel(Rc<RefCell<JobQueue>>);

impl JobChannel {
    fn new() -> Self {
        Self(Rc::new(RefCell::new(JobQueue { items: VecDeque::new(), waker: None, closed: false })))
    }

    fn push(&self, job: RecoveryJob) -> Result<(), String> {
        let mut q = self.0.borrow_mut();
        if q.closed {
            return Err("recovery worker is unavailable".into());
        }
        q.items.push_back(job);
        if let Some(w) = q.waker.take() {
            w.wake();
        }
        Ok(())
    }

    fn next(&self) -> NextJob {
        NextJob(Rc::clone(&self.0))
    }

    fn close(&self) {
        let mut q = self.0.borrow_mut();
        q.closed = true;
        if let Some(w) = q.waker.take() {
            w.wake();
        }
    }
}

struct NextJob(Rc<RefCell<JobQueue>>);

impl Future for NextJob {
    type Output = Option<RecoveryJob>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut q = self.0.borrow_mut();
        if let Some(job) = q.items.pop_front() {
            return Poll::Ready(Some(job));
        }
        if q.closed {
            return Poll::Ready(None);
        }
        q.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

async fn run_worker(jobs: JobChannel, events: mpsc::Sender<RecoveryEvent>, ctx: egui::Context) {
    let mut store = WebStore::new();
    let initial = store.scan().await.map(|()| RecoveryOutcome::Done);
    if events.send(RecoveryEvent { documents: store.inventory(), outcome: initial, permanent: false, document: None, discard: None }).is_err() {
        return;
    }
    ctx.request_repaint();

    while let Some(job) = jobs.next().await {
        let mut permanent = false;
        let (mut document, mut discard) = (None, None);
        let result = match job {
            RecoveryJob::Save(s, d) => {
                document = Some(d);
                store.save(*s).await.map(|()| RecoveryOutcome::Done).map_err(|e| {
                    permanent = e.permanent;
                    e.message
                })
            }
            RecoveryJob::Scan => store.scan().await.map(|()| RecoveryOutcome::Done),
            RecoveryJob::Load(id, request) => store.load(&id).await.map(|s| RecoveryOutcome::Loaded(Box::new(s), request)),
            RecoveryJob::Discard(id, d) => {
                document = d;
                let r = store.discard(&id).await.map(|()| RecoveryOutcome::Discarded(id.clone()));
                discard = Some(id);
                r
            }
        };
        if result.is_ok() {
            (document, discard) = (None, None);
        }
        if events.send(RecoveryEvent { documents: store.inventory(), outcome: result, permanent, document, discard }).is_err() {
            break;
        }
        ctx.request_repaint();
    }
}

struct WebRecoveryDriver {
    jobs: JobChannel,
    events: mpsc::Receiver<RecoveryEvent>,
}

impl WebRecoveryDriver {
    fn start(ctx: egui::Context) -> Self {
        let jobs = JobChannel::new();
        let (tx, rx) = mpsc::channel();
        let worker_jobs = jobs.clone();
        wasm_bindgen_futures::spawn_local(async move {
            run_worker(worker_jobs, tx, ctx).await;
        });
        Self { jobs, events: rx }
    }
}

impl Drop for WebRecoveryDriver {
    fn drop(&mut self) {
        self.jobs.close();
    }
}

impl RecoveryDriver for WebRecoveryDriver {
    fn send(&mut self, job: RecoveryJob) -> Result<(), String> {
        self.jobs.push(job)
    }

    fn try_recv(&mut self) -> Result<RecoveryEvent, mpsc::TryRecvError> {
        self.events.try_recv()
    }

    fn interval(&self) -> Duration {
        WEB_INTERVAL
    }

    fn new_id(&mut self) -> Result<String, String> {
        let mut bytes = [0u8; 16];
        let crypto = web_sys::window().ok_or("no window")?.crypto().map_err(js_err)?;
        crypto.get_random_values_with_u8_array(&mut bytes).map_err(js_err)?;
        Ok(format_id(&bytes))
    }
}
