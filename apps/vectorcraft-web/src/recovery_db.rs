//! Browser Data Recovery persistence backed by IndexedDB + gzip compression, replacing the ~5 MiB
//! synchronous `localStorage` limit (`QuotaExceededError`).
//!
//! [`RecoveryStore`] in `vectorcraft-engine` is synchronous, so [`RecoveryDb::open`] hydrates an
//! in-memory cache from IndexedDB before the UI starts (migrating and clearing any legacy
//! `vectorcraft-recovery/*` keys from `localStorage`), serves reads/lists synchronously from that
//! cache, and flushes writes/deletes asynchronously to IndexedDB. If browser quota is ever
//! exhausted, the latest recovery copies remain safe in memory and quota warnings surface once
//! instead of crashing or spamming the status bar.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;

#[cfg(target_arch = "wasm32")]
use std::cell::RefCell;
#[cfg(target_arch = "wasm32")]
use std::rc::Rc;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::JsCast as _;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::JsValue;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::closure::Closure;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::JsFuture;

#[cfg(target_arch = "wasm32")]
use vectorcraft_engine::cmd::recovery::{Hold, RecoveryStore};

/// Compression envelope prefix for recovery entries stored in IndexedDB.
const GZIP_MAGIC: &[u8; 4] = b"VCGZ";
/// Minimum byte length before attempting gzip compression (skips tiny heartbeats/metadata).
const MIN_COMPRESS_LEN: usize = 128;
/// Guard against corrupted compressed entries expanding past 256 MiB in WASM RAM.
const MAX_DECOMPRESS_BYTES: u64 = 256 << 20;

#[cfg(target_arch = "wasm32")]
const DB_NAME: &str = "vectorcraft-recovery-db";
#[cfg(target_arch = "wasm32")]
const DB_VERSION: u32 = 1;
#[cfg(target_arch = "wasm32")]
const STORE_NAME: &str = "entries";

/// Returns `true` when `raw` starts with well-known already-compressed signatures (gzip, PNG, JPEG).
fn already_compressed(raw: &[u8]) -> bool {
    raw.starts_with(&[0x1f, 0x8b]) || raw.starts_with(&[0x89, b'P', b'N', b'G']) || raw.starts_with(&[0xff, 0xd8, 0xff])
}

/// Compress `raw` with gzip when doing so shrinks the payload; otherwise keep `raw` verbatim.
pub(crate) fn compress_entry(raw: &[u8]) -> Vec<u8> {
    if raw.len() < MIN_COMPRESS_LEN || already_compressed(raw) {
        return raw.to_vec();
    }
    let mut enc = GzEncoder::new(Vec::with_capacity(GZIP_MAGIC.len() + raw.len() / 2), Compression::fast());
    if enc.write_all(raw).is_err() {
        return raw.to_vec();
    }
    let Ok(compressed) = enc.finish() else {
        return raw.to_vec();
    };
    if compressed.len() + GZIP_MAGIC.len() < raw.len() {
        let mut out = Vec::with_capacity(GZIP_MAGIC.len() + compressed.len());
        out.extend_from_slice(GZIP_MAGIC);
        out.extend_from_slice(&compressed);
        out
    } else {
        raw.to_vec()
    }
}

/// Decompress a stored entry if it carries [`GZIP_MAGIC`], or return `stored` as-is.
pub(crate) fn decompress_entry(stored: &[u8]) -> Option<Vec<u8>> {
    let Some(body) = stored.strip_prefix(GZIP_MAGIC) else {
        return Some(stored.to_vec());
    };
    let mut decoder = GzDecoder::new(body).take(MAX_DECOMPRESS_BYTES.saturating_add(1));
    let mut out = Vec::new();
    decoder.read_to_end(&mut out).ok()?;
    (out.len() as u64 <= MAX_DECOMPRESS_BYTES).then_some(out)
}

#[derive(Default)]
struct CacheState {
    entries: BTreeMap<String, Vec<u8>>,
    async_error: Option<String>,
    quota_full: bool,
}

/// Synchronous recovery cache backed asynchronously by IndexedDB on wasm32.
#[derive(Clone, Default)]
pub struct RecoveryDb {
    state: Arc<Mutex<CacheState>>,
    #[cfg(target_arch = "wasm32")]
    db: Option<web_sys::IdbDatabase>,
    #[cfg(target_arch = "wasm32")]
    locks: Option<crate::locks::WebLocks>,
}

impl RecoveryDb {
    /// Open IndexedDB, hydrate cached entries, and migrate/evict any legacy `localStorage` keys.
    #[cfg(target_arch = "wasm32")]
    pub async fn open(prefix: &'static str, locks: Option<crate::locks::WebLocks>) -> Self {
        request_persistent_storage();
        let mut store = Self { state: Arc::new(Mutex::new(CacheState::default())), db: None, locks };
        match open_database().await {
            Ok(db) => {
                if let Err(e) = hydrate_from_idb(&db, &store.state).await {
                    log::warn!("vectorcraft-web: recovery cache hydration warning: {e}");
                }
                store.db = Some(db);
            }
            Err(e) => {
                log::warn!("vectorcraft-web: IndexedDB unavailable ({e}); using session memory for recovery");
            }
        }
        migrate_local_storage(prefix, &store).await;
        store
    }

    #[cfg(test)]
    fn new_memory() -> Self {
        Self::default()
    }

    fn list_keys(&self) -> Vec<String> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).entries.keys().cloned().collect()
    }

    fn read_entry(&self, name: &str) -> Result<Vec<u8>, String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(name)
            .cloned()
            .ok_or_else(|| format!("{name}: no such recovery entry"))
    }

    fn write_cache(&self, name: &str, bytes: &[u8]) -> Result<bool, String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.entries.insert(name.to_string(), bytes.to_vec());
        if let Some(err) = state.async_error.take() {
            return Err(err);
        }
        Ok(!state.quota_full)
    }

    fn remove_cache(&self, name: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.entries.remove(name);
        state.quota_full = false;
        state.async_error = None;
    }

    #[cfg(target_arch = "wasm32")]
    fn flush_put(&self, name: String, bytes: Vec<u8>) {
        let Some(db) = self.db.clone() else { return };
        let state = self.state.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let compressed = compress_entry(&bytes);
            match idb_put(&db, &name, &compressed).await {
                Ok(()) => {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    st.quota_full = false;
                    st.async_error = None;
                }
                Err(IdbWriteError::Quota(msg)) => {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    if !st.quota_full {
                        st.async_error = Some(msg);
                    }
                    st.quota_full = true;
                }
                Err(IdbWriteError::Other(msg)) => {
                    log::warn!("vectorcraft-web: IndexedDB write for {name} failed: {msg}");
                }
            }
        });
    }

    #[cfg(target_arch = "wasm32")]
    fn flush_delete(&self, name: String) {
        let Some(db) = self.db.clone() else { return };
        wasm_bindgen_futures::spawn_local(async move {
            if let Err(e) = idb_delete(&db, &name).await {
                log::warn!("vectorcraft-web: IndexedDB delete for {name} failed: {e}");
            }
        });
    }
}

#[cfg(target_arch = "wasm32")]
impl RecoveryStore for RecoveryDb {
    fn list(&self) -> Result<Vec<String>, String> {
        Ok(self.list_keys())
    }

    fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        self.read_entry(name)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let should_flush = self.write_cache(name, bytes)?;
        if should_flush {
            self.flush_put(name.to_string(), bytes.to_vec());
        }
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<(), String> {
        self.remove_cache(name);
        self.flush_delete(name.to_string());
        Ok(())
    }

    fn location(&self) -> String {
        "IndexedDB recovery storage".into()
    }

    fn now(&self) -> Option<i64> {
        Some((js_sys::Date::now() / 1000.0) as i64)
    }

    fn announce(&self, area: &str) -> Option<Hold> {
        self.locks.as_ref()?.hold(area)
    }

    fn announced(&self, area: &str) -> Option<bool> {
        self.locks.as_ref().map(|l| l.held(area))
    }
}

#[cfg(target_arch = "wasm32")]
enum IdbWriteError {
    Quota(String),
    Other(String),
}

#[cfg(target_arch = "wasm32")]
fn js_err(e: &JsValue) -> String {
    if let Some(ex) = e.dyn_ref::<web_sys::DomException>() {
        format!("{}: {}", ex.name(), ex.message())
    } else {
        format!("{e:?}")
    }
}

#[cfg(target_arch = "wasm32")]
fn is_quota_error(e: &JsValue) -> bool {
    e.dyn_ref::<web_sys::DomException>().is_some_and(|ex| ex.name() == "QuotaExceededError")
        || format!("{e:?}").contains("QuotaExceededError")
}

#[cfg(target_arch = "wasm32")]
fn request_persistent_storage() {
    let Some(window) = web_sys::window() else { return };
    if let Ok(promise) = window.navigator().storage().persist() {
        wasm_bindgen_futures::spawn_local(async move {
            let _ = JsFuture::from(promise).await;
        });
    }
}

#[cfg(target_arch = "wasm32")]
fn idb_await(req: &web_sys::IdbRequest) -> Result<js_sys::Promise, String> {
    type Handlers = (Closure<dyn FnMut(web_sys::Event)>, Closure<dyn FnMut(web_sys::Event)>);
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        let holder: Rc<RefCell<Option<Handlers>>> = Rc::new(RefCell::new(None));
        let req_ok = req.clone();
        let h_ok = holder.clone();
        let on_success = Closure::new(move |_: web_sys::Event| {
            req_ok.set_onsuccess(None);
            req_ok.set_onerror(None);
            let val = req_ok.result().unwrap_or(JsValue::UNDEFINED);
            let _ = resolve.call1(&JsValue::UNDEFINED, &val);
            *h_ok.borrow_mut() = None;
        });
        let req_err = req.clone();
        let h_err = holder.clone();
        let on_error = Closure::new(move |_: web_sys::Event| {
            req_err.set_onsuccess(None);
            req_err.set_onerror(None);
            let err = req_err
                .error()
                .ok()
                .flatten()
                .map_or_else(|| JsValue::from_str("IndexedDB request error"), JsValue::from);
            let _ = reject.call1(&JsValue::UNDEFINED, &err);
            *h_err.borrow_mut() = None;
        });
        req.set_onsuccess(Some(on_success.as_ref().unchecked_ref()));
        req.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        *holder.borrow_mut() = Some((on_success, on_error));
    });
    Ok(promise)
}

#[cfg(target_arch = "wasm32")]
async fn open_database() -> Result<web_sys::IdbDatabase, String> {
    let window = web_sys::window().ok_or("no window")?;
    let factory = window.indexed_db().map_err(|e| js_err(&e))?.ok_or("indexedDB is unavailable")?;
    let open_req = factory.open_with_u32(DB_NAME, DB_VERSION).map_err(|e| js_err(&e))?;
    let req_for_upgrade = open_req.clone();
    let on_upgrade = Closure::once(move |_: web_sys::IdbVersionChangeEvent| {
        if let Ok(val) = req_for_upgrade.result()
            && let Ok(db) = val.dyn_into::<web_sys::IdbDatabase>()
            && !db.object_store_names().contains(STORE_NAME)
        {
            let _ = db.create_object_store(STORE_NAME);
        }
    });
    open_req.set_onupgradeneeded(Some(on_upgrade.as_ref().unchecked_ref()));
    let base_req: &web_sys::IdbRequest = open_req.as_ref();
    let res = JsFuture::from(idb_await(base_req)?).await.map_err(|e| js_err(&e))?;
    open_req.set_onupgradeneeded(None);
    drop(on_upgrade);
    res.dyn_into::<web_sys::IdbDatabase>().map_err(|_| "not an IdbDatabase".to_string())
}

#[cfg(target_arch = "wasm32")]
async fn hydrate_from_idb(db: &web_sys::IdbDatabase, state: &Arc<Mutex<CacheState>>) -> Result<(), String> {
    let tx = db.transaction_with_str_and_mode(STORE_NAME, web_sys::IdbTransactionMode::Readonly).map_err(|e| js_err(&e))?;
    let store = tx.object_store(STORE_NAME).map_err(|e| js_err(&e))?;
    let keys_req = store.get_all_keys().map_err(|e| js_err(&e))?;
    let vals_req = store.get_all().map_err(|e| js_err(&e))?;
    let keys_val = JsFuture::from(idb_await(&keys_req)?).await.map_err(|e| js_err(&e))?;
    let vals_val = JsFuture::from(idb_await(&vals_req)?).await.map_err(|e| js_err(&e))?;
    let keys = js_sys::Array::from(&keys_val);
    let vals = js_sys::Array::from(&vals_val);
    let len = keys.length().min(vals.length());
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..len {
        let Some(k) = keys.get(i).as_string() else { continue };
        let val = vals.get(i);
        let bytes = js_sys::Uint8Array::new(&val).to_vec();
        if let Some(raw) = decompress_entry(&bytes) {
            guard.entries.insert(k, raw);
        }
    }
    Ok(())
}

#[cfg(target_arch = "wasm32")]
async fn idb_put(db: &web_sys::IdbDatabase, key: &str, bytes: &[u8]) -> Result<(), IdbWriteError> {
    let tx = db
        .transaction_with_str_and_mode(STORE_NAME, web_sys::IdbTransactionMode::Readwrite)
        .map_err(|e| IdbWriteError::Other(js_err(&e)))?;
    let store = tx.object_store(STORE_NAME).map_err(|e| IdbWriteError::Other(js_err(&e)))?;
    let arr = js_sys::Uint8Array::from(bytes);
    let req = store
        .put_with_key(arr.as_ref(), &JsValue::from_str(key))
        .map_err(|e| if is_quota_error(&e) { IdbWriteError::Quota("browser IndexedDB storage is full; recovery kept in session memory".into()) } else { IdbWriteError::Other(js_err(&e)) })?;
    let promise = idb_await(&req).map_err(IdbWriteError::Other)?;
    JsFuture::from(promise).await.map_err(|e| {
        if is_quota_error(&e) {
            IdbWriteError::Quota("browser IndexedDB storage is full; recovery kept in session memory".into())
        } else {
            IdbWriteError::Other(js_err(&e))
        }
    })?;
    Ok(())
}

#[cfg(target_arch = "wasm32")]
async fn idb_delete(db: &web_sys::IdbDatabase, key: &str) -> Result<(), String> {
    let tx = db.transaction_with_str_and_mode(STORE_NAME, web_sys::IdbTransactionMode::Readwrite).map_err(|e| js_err(&e))?;
    let store = tx.object_store(STORE_NAME).map_err(|e| js_err(&e))?;
    let req = store.delete(&JsValue::from_str(key)).map_err(|e| js_err(&e))?;
    JsFuture::from(idb_await(&req)?).await.map_err(|e| js_err(&e))?;
    Ok(())
}

/// Migrate legacy `localStorage` recovery keys into IndexedDB and clear `localStorage` so the ~5 MiB
/// synchronous quota is permanently reclaimed.
#[cfg(target_arch = "wasm32")]
async fn migrate_local_storage(prefix: &'static str, store: &RecoveryDb) {
    let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) else { return };
    let Ok(n) = storage.length() else { return };
    let legacy_keys: Vec<String> =
        (0..n).filter_map(|i| storage.key(i).ok().flatten()).filter(|k| k.starts_with(prefix)).collect();
    for full_key in legacy_keys {
        if let Some(name) = full_key.strip_prefix(prefix)
            && let Ok(Some(text)) = storage.get_item(&full_key)
            && let Some(raw) = vectorcraft_format::base64_decode(&text)
        {
            let already = store.state.lock().unwrap_or_else(|e| e.into_inner()).entries.contains_key(name);
            if !already {
                let _ = store.write_cache(name, &raw);
                if let Some(db) = &store.db {
                    let _ = idb_put(db, name, &compress_entry(&raw)).await;
                }
            }
        }
        let _ = storage.remove_item(&full_key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compression_roundtrips_json_and_skips_incompressible() {
        let json = br#"{"layers":[{"paths":[]}]}"#.repeat(80);
        let compressed = compress_entry(&json);
        assert!(compressed.starts_with(GZIP_MAGIC));
        assert!(compressed.len() < json.len() / 2);
        assert_eq!(decompress_entry(&compressed), Some(json));

        let small = b"1733900000".to_vec();
        assert_eq!(compress_entry(&small), small);
        assert_eq!(decompress_entry(&small), Some(small));

        let png = [0x89, b'P', b'N', b'G', 0, 1, 2, 3].repeat(30);
        assert!(!compress_entry(&png).starts_with(GZIP_MAGIC));
        assert_eq!(decompress_entry(&png), Some(png));
    }

    #[test]
    fn cache_handles_quota_flag_without_losing_data() {
        let db = RecoveryDb::new_memory();
        assert_eq!(db.write_cache("area/doc.vectorcraft", b"payload-1"), Ok(true));
        {
            let mut st = db.state.lock().unwrap();
            st.quota_full = true;
            st.async_error = Some("quota full".into());
        }
        // First write surfaces the latched error once while preserving the newer bytes in memory.
        assert_eq!(db.write_cache("area/doc.vectorcraft", b"payload-2"), Err("quota full".into()));
        // Subsequent writes succeed in memory and suppress repeated IndexedDB flushes until reset.
        assert_eq!(db.write_cache("area/doc.vectorcraft", b"payload-3"), Ok(false));
        assert_eq!(db.read_entry("area/doc.vectorcraft"), Ok(b"payload-3".to_vec()));
        db.remove_cache("area/doc.vectorcraft");
        assert!(db.list_keys().is_empty());
    }
}
