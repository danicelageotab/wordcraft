//! Recently opened and saved documents in the browser, kept in IndexedDB so File › Home and
//! File › Open can reopen them without filesystem access (browsers cannot read paths on disk).
//! Every failure is logged and reported cleanly: storage errors never block editing.

use std::cell::RefCell;
use std::rc::Rc;

use wasm_bindgen::JsCast as _;
use wasm_bindgen::JsValue;
use wasm_bindgen::closure::Closure;
use web_sys::{IdbDatabase, IdbRequest, IdbTransactionMode};
use wordcraft_ui_egui::{MAX_RECENT_DOCUMENT_BYTES, RecentOpenEvent, Services};
const DB_NAME: &str = "wordcraft-recent";
const STORE: &str = "documents";

fn js(e: JsValue) -> String {
    format!("{e:?}")
}

/// Wait for an IndexedDB request; its result.
async fn done(req: &IdbRequest) -> Result<JsValue, String> {
    let promise = js_sys::Promise::new(&mut |resolve: js_sys::Function, reject: js_sys::Function| {
        let ok_req = req.clone();
        let ok = Closure::once_into_js(move || {
            let _ = resolve.call1(&JsValue::NULL, &ok_req.result().unwrap_or(JsValue::UNDEFINED));
        });
        let err = Closure::once_into_js(move || {
            let _ = reject.call1(&JsValue::NULL, &JsValue::from_str("IndexedDB request failed"));
        });
        req.set_onsuccess(Some(ok.unchecked_ref()));
        req.set_onerror(Some(err.unchecked_ref()));
    });
    wasm_bindgen_futures::JsFuture::from(promise).await.map_err(js)
}

/// The recent-documents database, with its store created on first use.
async fn open() -> Result<IdbDatabase, String> {
    let factory = web_sys::window().ok_or("no window")?.indexed_db().map_err(js)?.ok_or("IndexedDB is unavailable")?;
    let req = factory.open_with_u32(DB_NAME, 1).map_err(js)?;
    let upgrade_req = req.clone();
    let upgrade = Closure::<dyn FnMut()>::new(move || {
        if let Ok(db) = upgrade_req.result().and_then(|r| r.dyn_into::<IdbDatabase>())
            && !db.object_store_names().contains(STORE)
            && let Err(e) = db.create_object_store(STORE)
        {
            log::error!("couldn't make the recent-documents store: {e:?}");
        }
    });
    req.set_onupgradeneeded(Some(upgrade.as_ref().unchecked_ref()));
    let db = done(&req).await;
    req.set_onupgradeneeded(None);
    drop(upgrade);
    db?.dyn_into::<IdbDatabase>().map_err(js)
}

async fn store_async(name: String, bytes: Vec<u8>) -> Result<(), String> {
    let db = open().await?;
    let result = async {
        let store = db.transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite).map_err(js)?.object_store(STORE).map_err(js)?;
        let req = store.put_with_key(&js_sys::Uint8Array::from(bytes.as_slice()), &JsValue::from_str(&name)).map_err(js)?;
        done(&req).await.map(|_| ())
    }
    .await;
    db.close();
    result
}

async fn forget_async(name: String) -> Result<(), String> {
    let db = open().await?;
    let result = async {
        let store = db.transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite).map_err(js)?.object_store(STORE).map_err(js)?;
        let req = store.delete(&JsValue::from_str(&name)).map_err(js)?;
        done(&req).await.map(|_| ())
    }
    .await;
    db.close();
    result
}

async fn clear_async() -> Result<(), String> {
    let db = open().await?;
    let result = async {
        let store = db.transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite).map_err(js)?.object_store(STORE).map_err(js)?;
        let req = store.clear().map_err(js)?;
        done(&req).await.map(|_| ())
    }
    .await;
    db.close();
    result
}

async fn load_async(name: &str) -> Result<Option<Vec<u8>>, String> {
    let db = open().await?;
    let result = async {
        let store = db.transaction_with_str(STORE).map_err(js)?.object_store(STORE).map_err(js)?;
        let value = done(&store.get(&JsValue::from_str(name)).map_err(js)?).await?;
        if value.is_undefined() || value.is_null() {
            return Ok(None);
        }
        let bytes = value.dyn_into::<js_sys::Uint8Array>().map_err(|_| "stored document data is not readable".to_string())?;
        if bytes.length() as usize > MAX_RECENT_DOCUMENT_BYTES {
            return Err(format!("stored document exceeds the {} MiB browser recent limit", MAX_RECENT_DOCUMENT_BYTES >> 20));
        }
        Ok(Some(bytes.to_vec()))
    }
    .await;
    db.close();
    result
}

async fn keys_async() -> Result<Vec<String>, String> {
    let db = open().await?;
    let result = async {
        let store = db.transaction_with_str(STORE).map_err(js)?.object_store(STORE).map_err(js)?;
        let keys = done(&store.get_all_keys().map_err(js)?).await?;
        let array = js_sys::Array::from(&keys);
        let mut out = Vec::with_capacity(array.length() as usize);
        for i in 0..array.length() {
            if let Some(name) = array.get(i).as_string() {
                out.push(name);
            }
        }
        Ok(out)
    }
    .await;
    db.close();
    result
}

/// Keep `bytes` under `name` for reopening from Recent on later visits.
pub fn store(name: &str, bytes: &[u8]) {
    let (name, bytes) = (name.to_string(), bytes.to_vec());
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(e) = store_async(name.clone(), bytes).await {
            log::error!("couldn't keep recent document {name}: {e}");
        }
    });
}

/// Forget the recent document stored under `name`.
pub fn forget(name: &str) {
    let name = name.to_string();
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(e) = forget_async(name.clone()).await {
            log::error!("couldn't forget recent document {name}: {e}");
        }
    });
}

/// Forget every stored recent document.
pub fn clear() {
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(e) = clear_async().await {
            log::error!("couldn't clear recent documents: {e}");
        }
    });
}

/// Read stored bytes for `name`, queue a [`RecentOpenEvent`] for request `id`, and wake the UI.
pub fn load(id: u64, name: &str, events: Rc<RefCell<Vec<RecentOpenEvent>>>, ctx: egui::Context) {
    let name = name.to_string();
    wasm_bindgen_futures::spawn_local(async move {
        let event = match load_async(&name).await {
            Ok(Some(bytes)) => RecentOpenEvent::Loaded { id, path: name, bytes },
            Ok(None) => RecentOpenEvent::Missing { id, path: name },
            Err(error) => {
                log::error!("couldn't read recent document {name}: {error}");
                RecentOpenEvent::Failed { id, path: name, error }
            }
        };
        events.borrow_mut().push(event);
        ctx.request_repaint();
    });
}

/// Read the keys currently stored in IndexedDB so the app can prune unopenable stale entries on start-up.
pub fn load_inventory(events: Rc<RefCell<Vec<RecentOpenEvent>>>, ctx: egui::Context) {
    wasm_bindgen_futures::spawn_local(async move {
        let keys = match keys_async().await {
            Ok(keys) => keys,
            Err(e) => {
                log::warn!("recent document store unavailable: {e}");
                Vec::new()
            }
        };
        events.borrow_mut().push(RecentOpenEvent::Inventory(keys));
        ctx.request_repaint();
    });
}

/// Wire browser recent-document storage into `services` and start loading the key inventory.
pub fn connect(services: &mut Services, ctx: egui::Context) {
    let events = Rc::new(RefCell::new(Vec::new()));
    load_inventory(events.clone(), ctx.clone());
    let open_events = events.clone();
    services.store_recent = Some(Box::new(store));
    services.forget_recent = Some(Box::new(forget));
    services.clear_recent = Some(Box::new(clear));
    services.open_recent = Some(Box::new(move |id, path| {
        load(id, path, open_events.clone(), ctx.clone());
    }));
    services.take_recent_events = Some(Box::new(move || std::mem::take(&mut *events.borrow_mut())));
}
