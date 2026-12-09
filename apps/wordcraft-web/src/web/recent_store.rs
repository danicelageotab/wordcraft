//! Recently opened and saved documents in the browser, kept in IndexedDB so File › Home and
//! File › Open can reopen them without filesystem access (browsers cannot read paths on disk).
//!
//! All reads and writes are serialized through one FIFO async worker so concurrent saves, renames,
//! deletes, and opens never race across connections or commit out of order. Document bytes live in
//! the `documents` store and lightweight `{ size, usedAt }` records live in `meta` so the worker
//! enforces [`MAX_RECENT_TOTAL_BYTES`] and retries with LRU eviction on `QuotaExceededError`
//! without reading stored document blobs into memory at start-up. Every failure is logged and
//! reported cleanly: storage errors never block editing.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use wasm_bindgen::JsCast as _;
use wasm_bindgen::JsValue;
use wasm_bindgen::closure::Closure;
use web_sys::{IdbDatabase, IdbOpenDbRequest, IdbRequest, IdbTransaction, IdbTransactionMode};
use wordcraft_ui_egui::{MAX_RECENT_DOCUMENT_BYTES, MAX_RECENT_TOTAL_BYTES, RecentOpenEvent, Services};

const DB_NAME: &str = "wordcraft-recent";
const DB_VERSION: u32 = 2;
const DOCS_STORE: &str = "documents";
const META_STORE: &str = "meta";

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
    e.contains("QuotaExceededError") || e.to_ascii_lowercase().contains("quota")
}

/// Closes an opened `IdbDatabase` handle on drop so connections never accumulate across ops.
struct DbHandle(IdbDatabase);

impl std::ops::Deref for DbHandle {
    type Target = IdbDatabase;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for DbHandle {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Clears `onsuccess`/`onerror` before dropping the attached closures so neither DOM handlers nor
/// WASM closures leak across IndexedDB requests.
struct IdbRequestGuard<'a, T> {
    req: &'a IdbRequest,
    _handlers: T,
}

impl<T> Drop for IdbRequestGuard<'_, T> {
    fn drop(&mut self) {
        self.req.set_onsuccess(None);
        self.req.set_onerror(None);
    }
}

struct Slot<T> {
    result: Option<Result<T, String>>,
    waker: Option<Waker>,
}

impl<T> Slot<T> {
    fn new() -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self { result: None, waker: None }))
    }

    fn finish(slot: &Rc<RefCell<Self>>, value: Result<T, String>) {
        let mut s = slot.borrow_mut();
        if s.result.is_none() {
            s.result = Some(value);
            if let Some(w) = s.waker.take() {
                w.wake();
            }
        }
    }

    fn poll(slot: &Rc<RefCell<Self>>, cx: &mut Context<'_>) -> Poll<Result<T, String>> {
        let mut s = slot.borrow_mut();
        if let Some(res) = s.result.take() {
            return Poll::Ready(res);
        }
        s.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// Future waiting for an `IdbRequest` (`onsuccess` / `onerror`) that detaches its handlers on drop.
struct RequestFuture {
    req: IdbRequest,
    slot: Rc<RefCell<Slot<JsValue>>>,
    _ok: Closure<dyn FnMut()>,
    _err: Closure<dyn FnMut()>,
}

impl RequestFuture {
    fn new(req: &IdbRequest) -> Self {
        let slot = Slot::new();
        let ok_slot = Rc::clone(&slot);
        let ok_req = req.clone();
        let ok = Closure::once(move || {
            let val = ok_req.result().map_err(js_err);
            Slot::finish(&ok_slot, val);
        });
        let err_slot = Rc::clone(&slot);
        let err_req = req.clone();
        let err = Closure::once(move || {
            let msg = err_req.error().ok().flatten().map(|e| js_err(JsValue::from(e))).unwrap_or_else(|| "IndexedDB request failed".to_string());
            Slot::finish(&err_slot, Err(msg));
        });
        req.set_onsuccess(Some(ok.as_ref().unchecked_ref()));
        req.set_onerror(Some(err.as_ref().unchecked_ref()));
        Self { req: req.clone(), slot, _ok: ok, _err: err }
    }
}

impl Future for RequestFuture {
    type Output = Result<JsValue, String>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Slot::poll(&self.slot, cx)
    }
}

impl Drop for RequestFuture {
    fn drop(&mut self) {
        self.req.set_onsuccess(None);
        self.req.set_onerror(None);
    }
}

/// Future waiting for an `IdbTransaction` durability barrier (`oncomplete` / `onerror` / `onabort`).
/// Attached immediately when the transaction starts so completion events can never be missed.
struct TxFuture {
    tx: IdbTransaction,
    slot: Rc<RefCell<Slot<()>>>,
    _complete: Closure<dyn FnMut()>,
    _err: Closure<dyn FnMut(web_sys::Event)>,
    _abort: Closure<dyn FnMut()>,
}

impl TxFuture {
    fn new(tx: &IdbTransaction) -> Self {
        let slot = Slot::new();
        let err_detail: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let ok_slot = Rc::clone(&slot);
        let complete = Closure::once(move || {
            Slot::finish(&ok_slot, Ok(()));
        });
        let err_tx = tx.clone();
        let err_capture = Rc::clone(&err_detail);
        let err = Closure::<dyn FnMut(web_sys::Event)>::new(move |ev: web_sys::Event| {
            let mut captured = err_capture.borrow_mut();
            if captured.is_some() {
                return;
            }
            let dom_err = ev.target().and_then(|t| t.dyn_into::<IdbRequest>().ok()).and_then(|r| r.error().ok().flatten()).or_else(|| err_tx.error());
            if let Some(e) = dom_err {
                *captured = Some(js_err(JsValue::from(e)));
            }
        });
        let abort_slot = Rc::clone(&slot);
        let abort_tx = tx.clone();
        let abort_capture = Rc::clone(&err_detail);
        let abort = Closure::once(move || {
            let captured = abort_capture.borrow_mut().take();
            let msg = abort_tx.error().map(|e| js_err(JsValue::from(e))).or(captured).unwrap_or_else(|| "IndexedDB transaction aborted".to_string());
            Slot::finish(&abort_slot, Err(msg));
        });
        tx.set_oncomplete(Some(complete.as_ref().unchecked_ref()));
        tx.set_onerror(Some(err.as_ref().unchecked_ref()));
        tx.set_onabort(Some(abort.as_ref().unchecked_ref()));
        Self { tx: tx.clone(), slot, _complete: complete, _err: err, _abort: abort }
    }
}

impl Future for TxFuture {
    type Output = Result<(), String>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Slot::poll(&self.slot, cx)
    }
}

impl Drop for TxFuture {
    fn drop(&mut self) {
        self.tx.set_oncomplete(None);
        self.tx.set_onerror(None);
        self.tx.set_onabort(None);
    }
}

/// Future waiting for `IdbOpenDbRequest`, handling `onupgradeneeded`, `onblocked`, `onsuccess`,
/// and `onerror` and detaching all four handlers on drop.
struct OpenFuture {
    req: IdbOpenDbRequest,
    slot: Rc<RefCell<Slot<DbHandle>>>,
    _ok: Closure<dyn FnMut()>,
    _err: Closure<dyn FnMut()>,
    _blocked: Closure<dyn FnMut()>,
    _upgrade: Closure<dyn FnMut()>,
}

impl OpenFuture {
    fn new(req: &IdbOpenDbRequest) -> Self {
        let slot = Slot::new();
        let upgrade_req = req.clone();
        let upgrade = Closure::<dyn FnMut()>::new(move || {
            let Ok(db) = upgrade_req.result().and_then(|r| r.dyn_into::<IdbDatabase>()) else {
                return;
            };
            let names = db.object_store_names();
            if !names.contains(DOCS_STORE)
                && let Err(e) = db.create_object_store(DOCS_STORE)
            {
                log::error!("couldn't make the recent-documents store: {e:?}");
            }
            if !names.contains(META_STORE)
                && let Err(e) = db.create_object_store(META_STORE)
            {
                log::error!("couldn't make the recent-documents metadata store: {e:?}");
            }
        });
        let ok_slot = Rc::clone(&slot);
        let ok_req = req.clone();
        let ok = Closure::once(move || {
            let res = ok_req.result().and_then(|r| r.dyn_into::<IdbDatabase>()).map(DbHandle).map_err(js_err);
            Slot::finish(&ok_slot, res);
        });
        let err_slot = Rc::clone(&slot);
        let err_req = req.clone();
        let err = Closure::once(move || {
            let msg = err_req.error().ok().flatten().map(|e| js_err(JsValue::from(e))).unwrap_or_else(|| "IndexedDB open failed".to_string());
            Slot::finish(&err_slot, Err(msg));
        });
        let blocked_slot = Rc::clone(&slot);
        let blocked = Closure::once(move || {
            Slot::finish(&blocked_slot, Err("IndexedDB open blocked by another tab".to_string()));
        });
        req.set_onupgradeneeded(Some(upgrade.as_ref().unchecked_ref()));
        req.set_onblocked(Some(blocked.as_ref().unchecked_ref()));
        req.set_onsuccess(Some(ok.as_ref().unchecked_ref()));
        req.set_onerror(Some(err.as_ref().unchecked_ref()));
        Self { req: req.clone(), slot, _ok: ok, _err: err, _blocked: blocked, _upgrade: upgrade }
    }
}

impl Future for OpenFuture {
    type Output = Result<DbHandle, String>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Slot::poll(&self.slot, cx)
    }
}

impl Drop for OpenFuture {
    fn drop(&mut self) {
        self.req.set_onsuccess(None);
        self.req.set_onerror(None);
        self.req.set_onblocked(None);
        self.req.set_onupgradeneeded(None);
    }
}

async fn idb_done(req: &IdbRequest) -> Result<JsValue, String> {
    RequestFuture::new(req).await
}

/// Open the recent-documents database, creating its stores on first use or upgrade.
async fn open_db() -> Result<DbHandle, String> {
    let factory = web_sys::window().ok_or("no window")?.indexed_db().map_err(js_err)?.ok_or("IndexedDB is unavailable")?;
    let req = factory.open_with_u32(DB_NAME, DB_VERSION).map_err(js_err)?;
    OpenFuture::new(&req).await
}

fn both_stores() -> js_sys::Array {
    js_sys::Array::of2(&JsValue::from_str(DOCS_STORE), &JsValue::from_str(META_STORE))
}

fn readwrite_tx(db: &IdbDatabase) -> Result<(IdbTransaction, TxFuture), String> {
    let tx = db.transaction_with_str_sequence_and_mode(&both_stores(), IdbTransactionMode::Readwrite).map_err(js_err)?;
    let wait = TxFuture::new(&tx);
    Ok((tx, wait))
}

#[derive(Clone, Copy, Debug)]
struct EntryMeta {
    size: usize,
    used_at: f64,
}

fn encode_meta(meta: EntryMeta) -> JsValue {
    let obj = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&obj, &JsValue::from_str("size"), &JsValue::from_f64(meta.size as f64));
    let _ = js_sys::Reflect::set(&obj, &JsValue::from_str("usedAt"), &JsValue::from_f64(meta.used_at));
    obj.into()
}

fn decode_meta(val: &JsValue) -> Option<EntryMeta> {
    let size = js_sys::Reflect::get(val, &JsValue::from_str("size")).ok()?.as_f64()?;
    let used_at = js_sys::Reflect::get(val, &JsValue::from_str("usedAt")).ok()?.as_f64()?;
    if !size.is_finite() || size < 0.0 || !used_at.is_finite() {
        return None;
    }
    Some(EntryMeta { size: size as usize, used_at })
}

struct WebRecentStore {
    index: HashMap<String, EntryMeta>,
    indexed: bool,
    last_ts: f64,
}

impl WebRecentStore {
    fn new() -> Self {
        Self { index: HashMap::new(), indexed: false, last_ts: 0.0 }
    }

    fn next_ts(&mut self) -> f64 {
        let now = js_sys::Date::now();
        let ts = if now > self.last_ts { now } else { self.last_ts + 1.0 };
        self.last_ts = ts;
        ts
    }

    async fn ensure_index(&mut self) -> Result<(), String> {
        if self.indexed {
            return Ok(());
        }
        let db = open_db().await?;
        let tx = db.transaction_with_str_sequence(&both_stores()).map_err(js_err)?;
        let docs = tx.object_store(DOCS_STORE).map_err(js_err)?;
        let meta = tx.object_store(META_STORE).map_err(js_err)?;
        let doc_keys_fut = RequestFuture::new(&docs.get_all_keys().map_err(js_err)?);
        let meta_keys_fut = RequestFuture::new(&meta.get_all_keys().map_err(js_err)?);
        let meta_vals_fut = RequestFuture::new(&meta.get_all().map_err(js_err)?);
        let doc_keys = js_sys::Array::from(&doc_keys_fut.await?);
        let meta_keys = js_sys::Array::from(&meta_keys_fut.await?);
        let meta_vals = js_sys::Array::from(&meta_vals_fut.await?);

        let mut index = HashMap::with_capacity(doc_keys.length() as usize);
        for i in 0..doc_keys.length() {
            if let Some(name) = doc_keys.get(i).as_string() {
                index.insert(name, EntryMeta { size: 0, used_at: 0.0 });
            }
        }
        let meta_count = meta_keys.length().min(meta_vals.length());
        for i in 0..meta_count {
            if let Some(name) = meta_keys.get(i).as_string()
                && let Some(entry) = index.get_mut(&name)
                && let Some(parsed) = decode_meta(&meta_vals.get(i))
            {
                *entry = parsed;
                if parsed.used_at > self.last_ts {
                    self.last_ts = parsed.used_at;
                }
            }
        }
        self.index = index;
        self.indexed = true;
        Ok(())
    }

    /// Keys other than `keep` ordered from least-recently-used to most-recently-used.
    fn lru_candidates(&self, keep: &str) -> Vec<(String, EntryMeta)> {
        let mut items: Vec<(String, EntryMeta)> = self.index.iter().filter(|(k, _)| k.as_str() != keep).map(|(k, m)| (k.clone(), *m)).collect();
        items.sort_by(|(ka, ma), (kb, mb)| ma.used_at.total_cmp(&mb.used_at).then_with(|| ka.cmp(kb)));
        items
    }

    /// Pick the oldest entries to evict so keeping `incoming_size` under `name` stays within
    /// [`MAX_RECENT_TOTAL_BYTES`].
    fn pick_cap_evictions(&self, name: &str, incoming_size: usize) -> Vec<String> {
        let mut total: usize = self.index.iter().filter(|(k, _)| k.as_str() != name).map(|(_, m)| m.size).sum();
        if total.saturating_add(incoming_size) <= MAX_RECENT_TOTAL_BYTES {
            return Vec::new();
        }
        let mut evict = Vec::new();
        for (key, meta) in self.lru_candidates(name) {
            if total.saturating_add(incoming_size) <= MAX_RECENT_TOTAL_BYTES {
                break;
            }
            total = total.saturating_sub(meta.size);
            evict.push(key);
        }
        evict
    }

    async fn write_entry_tx(name: &str, bytes: &[u8], meta: EntryMeta, evict: &[String]) -> Result<(), String> {
        let db = open_db().await?;
        let (tx, tx_wait) = readwrite_tx(&db)?;
        let docs = tx.object_store(DOCS_STORE).map_err(js_err)?;
        let meta_store = tx.object_store(META_STORE).map_err(js_err)?;
        for old in evict {
            let key = JsValue::from_str(old);
            let _ = docs.delete(&key).map_err(js_err)?;
            let _ = meta_store.delete(&key).map_err(js_err)?;
        }
        let key = JsValue::from_str(name);
        let payload = js_sys::Uint8Array::from(bytes);
        let _ = docs.put_with_key(&payload, &key).map_err(js_err)?;
        let _ = meta_store.put_with_key(&encode_meta(meta), &key).map_err(js_err)?;
        tx_wait.await
    }

    async fn delete_keys_tx(keys: &[&str]) -> Result<(), String> {
        let db = open_db().await?;
        let (tx, tx_wait) = readwrite_tx(&db)?;
        let docs = tx.object_store(DOCS_STORE).map_err(js_err)?;
        let meta_store = tx.object_store(META_STORE).map_err(js_err)?;
        for name in keys {
            let key = JsValue::from_str(name);
            let _ = docs.delete(&key).map_err(js_err)?;
            let _ = meta_store.delete(&key).map_err(js_err)?;
        }
        tx_wait.await
    }

    async fn inventory(&mut self) -> Result<Vec<String>, String> {
        self.ensure_index().await?;
        Ok(self.index.keys().cloned().collect())
    }

    async fn store(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() > MAX_RECENT_DOCUMENT_BYTES {
            return self.forget(name).await;
        }
        self.ensure_index().await?;
        let meta = EntryMeta { size: bytes.len(), used_at: self.next_ts() };
        let cap_evict = self.pick_cap_evictions(name, bytes.len());
        match Self::write_entry_tx(name, bytes, meta, &cap_evict).await {
            Ok(()) => {
                for key in cap_evict {
                    self.index.remove(&key);
                }
                self.index.insert(name.to_string(), meta);
                Ok(())
            }
            Err(e) if !is_quota_error(&e) => Err(e),
            Err(mut last_err) => {
                // Browser origin quota is tighter than MAX_RECENT_TOTAL_BYTES: evict oldest entries
                // one by one (never retrying while still over MAX_RECENT_TOTAL_BYTES) until the
                // write commits or no other entries remain.
                let victims: Vec<String> = self.lru_candidates(name).into_iter().map(|(k, _)| k).collect();
                for victim in victims {
                    if let Err(del_err) = Self::delete_keys_tx(&[victim.as_str()]).await {
                        log::warn!("couldn't evict recent document {victim} after quota error: {del_err}");
                        break;
                    }
                    self.index.remove(&victim);
                    if !self.pick_cap_evictions(name, bytes.len()).is_empty() {
                        continue;
                    }
                    match Self::write_entry_tx(name, bytes, meta, &[]).await {
                        Ok(()) => {
                            self.index.insert(name.to_string(), meta);
                            return Ok(());
                        }
                        Err(e) if is_quota_error(&e) => {
                            last_err = e;
                        }
                        Err(e) => return Err(e),
                    }
                }
                Err(last_err)
            }
        }
    }

    async fn forget(&mut self, name: &str) -> Result<(), String> {
        Self::delete_keys_tx(&[name]).await?;
        self.index.remove(name);
        Ok(())
    }

    /// Atomically move `old` to `new` inside a single `readwrite` transaction. All follow-up writes
    /// run synchronously inside `get_req.onsuccess` so the transaction cannot become inactive across
    /// microtasks. If `old` is absent (uncached/encrypted), any stale `new` is deleted instead.
    async fn rename(&mut self, old: &str, new: &str) -> Result<(), String> {
        if old == new {
            return Ok(());
        }
        let _ = self.ensure_index().await;
        let now = self.next_ts();
        let db = open_db().await?;
        let (tx, tx_wait) = readwrite_tx(&db)?;
        let docs = tx.object_store(DOCS_STORE).map_err(js_err)?;
        let meta_store = tx.object_store(META_STORE).map_err(js_err)?;
        let get_req = docs.get(&JsValue::from_str(old)).map_err(js_err)?;

        let moved = Rc::new(Cell::new(false));
        let moved_size = Rc::new(Cell::new(0usize));
        let cb_err: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

        let ok_req = get_req.clone();
        let ok_tx = tx.clone();
        let ok_docs = docs.clone();
        let ok_meta = meta_store.clone();
        let ok_moved = Rc::clone(&moved);
        let ok_size = Rc::clone(&moved_size);
        let ok_err = Rc::clone(&cb_err);
        let old_key = JsValue::from_str(old);
        let new_key = JsValue::from_str(new);
        let on_success = Closure::once(move || {
            let val = match ok_req.result() {
                Ok(v) => v,
                Err(e) => {
                    *ok_err.borrow_mut() = Some(js_err(e));
                    let _ = ok_tx.abort();
                    return;
                }
            };
            let step: Result<(), JsValue> = if val.is_undefined() || val.is_null() {
                ok_docs.delete(&new_key).and_then(|_| ok_meta.delete(&new_key)).map(|_| ())
            } else {
                let byte_len = val.dyn_ref::<js_sys::Uint8Array>().map_or(0, |a| a.length() as usize);
                ok_docs
                    .delete(&old_key)
                    .and_then(|_| ok_meta.delete(&old_key))
                    .and_then(|_| ok_docs.put_with_key(&val, &new_key))
                    .and_then(|_| ok_meta.put_with_key(&encode_meta(EntryMeta { size: byte_len, used_at: now }), &new_key))
                    .map(|_| {
                        ok_size.set(byte_len);
                        ok_moved.set(true);
                    })
            };
            if let Err(e) = step {
                *ok_err.borrow_mut() = Some(js_err(e));
                let _ = ok_tx.abort();
            }
        });

        let err_req = get_req.clone();
        let err_out = Rc::clone(&cb_err);
        let on_error = Closure::once(move || {
            let msg = err_req.error().ok().flatten().map(|e| js_err(JsValue::from(e))).unwrap_or_else(|| "IndexedDB rename read failed".to_string());
            *err_out.borrow_mut() = Some(msg);
        });

        get_req.set_onsuccess(Some(on_success.as_ref().unchecked_ref()));
        get_req.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        let _req_guard = IdbRequestGuard { req: &get_req, _handlers: (on_success, on_error) };

        let tx_res = tx_wait.await;
        drop(_req_guard);
        if let Err(e) = tx_res {
            return Err(cb_err.borrow_mut().take().unwrap_or(e));
        }

        self.index.remove(old);
        if moved.get() {
            self.index.insert(new.to_string(), EntryMeta { size: moved_size.get(), used_at: now });
        } else {
            self.index.remove(new);
        }
        Ok(())
    }

    async fn clear(&mut self) -> Result<(), String> {
        let db = open_db().await?;
        let (tx, tx_wait) = readwrite_tx(&db)?;
        let _ = tx.object_store(DOCS_STORE).map_err(js_err)?.clear().map_err(js_err)?;
        let _ = tx.object_store(META_STORE).map_err(js_err)?.clear().map_err(js_err)?;
        tx_wait.await?;
        self.index.clear();
        self.indexed = true;
        Ok(())
    }

    async fn load(&mut self, name: &str) -> Result<Option<Vec<u8>>, String> {
        let db = open_db().await?;
        let store = db.transaction_with_str(DOCS_STORE).map_err(js_err)?.object_store(DOCS_STORE).map_err(js_err)?;
        let value = idb_done(&store.get(&JsValue::from_str(name)).map_err(js_err)?).await?;
        if value.is_undefined() || value.is_null() {
            self.index.remove(name);
            return Ok(None);
        }
        let bytes = value.dyn_into::<js_sys::Uint8Array>().map_err(|_| "stored document data is not readable".to_string())?;
        if bytes.length() as usize > MAX_RECENT_DOCUMENT_BYTES {
            return Err(format!("stored document exceeds the {} MiB browser recent limit", MAX_RECENT_DOCUMENT_BYTES >> 20));
        }
        let vec = bytes.to_vec();
        // Refresh LRU metadata best-effort so recently opened entries stay warm.
        let meta = EntryMeta { size: vec.len(), used_at: self.next_ts() };
        self.index.insert(name.to_string(), meta);
        if let Ok(tx) = db.transaction_with_str_and_mode(META_STORE, IdbTransactionMode::Readwrite) {
            let tx_wait = TxFuture::new(&tx);
            if let Ok(meta_store) = tx.object_store(META_STORE)
                && meta_store.put_with_key(&encode_meta(meta), &JsValue::from_str(name)).is_ok()
            {
                let _ = tx_wait.await;
            }
        }
        Ok(Some(vec))
    }
}

enum RecentJob {
    Inventory,
    Store { name: String, bytes: Vec<u8> },
    Forget(String),
    Rename { old: String, new: String },
    Clear,
    Load { id: u64, name: String },
}

/// Single-threaded FIFO job queue serializing every IndexedDB operation through one worker task.
struct JobQueue {
    items: VecDeque<RecentJob>,
    waker: Option<Waker>,
}

#[derive(Clone)]
struct JobChannel(Rc<RefCell<JobQueue>>);

impl JobChannel {
    fn new() -> Self {
        Self(Rc::new(RefCell::new(JobQueue { items: VecDeque::new(), waker: None })))
    }

    fn push(&self, job: RecentJob) {
        let mut q = self.0.borrow_mut();
        q.items.push_back(job);
        if let Some(w) = q.waker.take() {
            w.wake();
        }
    }

    fn next(&self) -> NextJob {
        NextJob(Rc::clone(&self.0))
    }
}

struct NextJob(Rc<RefCell<JobQueue>>);

impl Future for NextJob {
    type Output = RecentJob;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut q = self.0.borrow_mut();
        if let Some(job) = q.items.pop_front() {
            return Poll::Ready(job);
        }
        q.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

async fn run_worker(jobs: JobChannel, events: Rc<RefCell<Vec<RecentOpenEvent>>>, ctx: egui::Context) {
    let mut store = WebRecentStore::new();
    loop {
        match jobs.next().await {
            RecentJob::Inventory => match store.inventory().await {
                Ok(keys) => {
                    events.borrow_mut().push(RecentOpenEvent::Inventory(keys));
                    ctx.request_repaint();
                }
                Err(e) => {
                    // Never wipe `ui.recent` on a transient IndexedDB error.
                    log::warn!("recent document store unavailable: {e}");
                }
            },
            RecentJob::Store { name, bytes } => {
                if let Err(e) = store.store(&name, &bytes).await {
                    log::error!("couldn't keep recent document {name}: {e}");
                }
            }
            RecentJob::Forget(name) => {
                if let Err(e) = store.forget(&name).await {
                    log::error!("couldn't forget recent document {name}: {e}");
                }
            }
            RecentJob::Rename { old, new } => {
                if let Err(e) = store.rename(&old, &new).await {
                    log::error!("couldn't rename recent document {old} -> {new}: {e}");
                }
            }
            RecentJob::Clear => {
                if let Err(e) = store.clear().await {
                    log::error!("couldn't clear recent documents: {e}");
                }
            }
            RecentJob::Load { id, name } => {
                let event = match store.load(&name).await {
                    Ok(Some(bytes)) => RecentOpenEvent::Loaded { id, path: name, bytes },
                    Ok(None) => RecentOpenEvent::Missing { id, path: name },
                    Err(error) => {
                        log::error!("couldn't read recent document {name}: {error}");
                        RecentOpenEvent::Failed { id, path: name, error }
                    }
                };
                events.borrow_mut().push(event);
                ctx.request_repaint();
            }
        }
    }
}

/// Wire browser recent-document storage into `services` and start loading the key inventory.
pub fn connect(services: &mut Services, ctx: egui::Context) {
    let jobs = JobChannel::new();
    let events = Rc::new(RefCell::new(Vec::new()));
    jobs.push(RecentJob::Inventory);
    wasm_bindgen_futures::spawn_local(run_worker(jobs.clone(), Rc::clone(&events), ctx));

    let store_jobs = jobs.clone();
    services.store_recent = Some(Box::new(move |name, bytes| {
        store_jobs.push(RecentJob::Store { name: name.to_string(), bytes: bytes.to_vec() });
    }));
    let forget_jobs = jobs.clone();
    services.forget_recent = Some(Box::new(move |name| {
        forget_jobs.push(RecentJob::Forget(name.to_string()));
    }));
    let rename_jobs = jobs.clone();
    services.rename_recent = Some(Box::new(move |old, new| {
        rename_jobs.push(RecentJob::Rename { old: old.to_string(), new: new.to_string() });
    }));
    let clear_jobs = jobs.clone();
    services.clear_recent = Some(Box::new(move || {
        clear_jobs.push(RecentJob::Clear);
    }));
    let open_jobs = jobs;
    services.open_recent = Some(Box::new(move |id, path| {
        open_jobs.push(RecentJob::Load { id, name: path.to_string() });
    }));
    services.take_recent_events = Some(Box::new(move || std::mem::take(&mut *events.borrow_mut())));
}
