//! Local document recovery. Encoding and storage I/O run outside typing (on a worker thread on
//! desktop, or via an async IndexedDB + Web Locks driver in the browser).

use crate::{CmdError, CmdResult, Session};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use web_time::Instant;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryInfo {
    pub id: String,
    pub name: String,
    pub saved_at: String,
}

#[cfg(not(target_arch = "wasm32"))]
mod desktop;
mod state;

pub(crate) use state::{Applied, DocRecovery, Recovery, Slot};
pub use state::{
    BoxedRecoveryDriver, INTERVAL, MAX_BYTES, MAX_RECORDS, RecoveryDriver, RecoveryEvent, RecoveryJob, RecoveryOutcome, RecoveryRequest,
    RecoverySnapshot, SNAPSHOT_VERSION, SaveError, format_id, id_ok,
};

impl Session {
    /// The desktop host supplies the profile folder and a thread-safe wakeup.
    /// Headless sessions never write recovery files implicitly.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn enable_recovery(&mut self, root: std::path::PathBuf, wake: std::sync::Arc<dyn Fn() + Send + Sync>) -> Result<(), String> {
        self.recovery = Some(desktop::start_desktop(root, wake)?);
        Ok(())
    }

    /// Enable recovery with a host-supplied backend driver (used by the browser host for IndexedDB
    /// + Web Locks recovery and by tests).
    pub fn enable_recovery_with(&mut self, driver: BoxedRecoveryDriver) {
        self.recovery = Some(Recovery::start_with(driver));
    }

    /// Copies left by an earlier run (or another window/tab's documents that have closed), newest
    /// first. The copies this session's open documents keep are not listed: they are not lost.
    pub fn recovery_documents(&self) -> Vec<RecoveryInfo> {
        if let Some(r) = &self.recovery {
            let held = |id: &str| self.recovery_slots().any(|(_, _, s)| s.id.as_deref() == Some(id)) || r.closing().any(|c| c == id);
            return r.documents.iter().filter(|d| !held(&d.id)).cloned().collect();
        }
        Vec::new()
    }

    pub fn recovery_ready(&self) -> bool {
        self.recovery.as_ref().is_some_and(|r| r.ready)
    }

    pub fn recovery_busy(&self) -> bool {
        self.recovery.as_ref().is_some_and(|r| r.busy)
    }

    pub fn recovery_error(&self) -> Option<&str> {
        self.recovery.as_ref().and_then(|r| r.error.as_deref())
    }

    /// Called every frame: takes in the worker's answer, opens a restored copy, and queues the
    /// next job. Returns `true` when a restored copy was opened into the session (whether as a
    /// new document or replacing an untouched blank document).
    pub fn recovery_tick(&mut self) -> bool {
        let Some(mut r) = self.recovery.take() else { return false };
        if let Some(e) = r.receive(false) {
            self.apply_recovery(&mut r, e);
        }
        let restored = self.open_held_restore(&mut r);
        if let Err(e) = r.tick(self.recovery_docs(), Instant::now()) {
            r.error = Some(e);
        }
        if let Some(e) = &r.error {
            self.status = e.clone();
        }
        self.recovery = Some(r);
        restored
    }

    /// Trigger an immediate recovery snapshot for any dirty document whose current revision has
    /// not yet been saved (for example when a browser tab becomes hidden or unloads).
    pub fn flush_recovery_now(&mut self) {
        let now = Instant::now();
        for d in self.recovery_docs() {
            if d.wants_copy && d.slot.revision != Some(d.rev) {
                d.slot.due = now;
            }
        }
        let _ = self.recovery_tick();
    }

    fn apply_recovery(&mut self, r: &mut Recovery, e: RecoveryEvent) {
        let interval = r.interval();
        match r.apply(e) {
            // Opened by the next tick, never in the middle of a command.
            Applied::Loaded(snapshot, request) => r.held = Some((snapshot, request)),
            applied => {
                for d in self.recovery_docs() {
                    if let Applied::Failed { document, .. } = &applied
                        && *document != d.id
                    {
                        continue;
                    }
                    d.slot.apply(&applied, interval);
                }
            }
        }
    }

    /// A restored copy opens as another document, or replaces the untouched blank document that
    /// asked for it once that document is active, so no work is ever replaced. The restored
    /// document keeps its copy in the record it came from.
    fn open_held_restore(&mut self, r: &mut Recovery) -> bool {
        let Some((_, request)) = &r.held else { return false };
        let request = *request;
        if request.replace && self.is_open(request.document) && request.document != self.document_id() {
            return false;
        }
        let Some((snapshot, _)) = r.held.take() else { return false };
        let id = snapshot.info.id.clone();
        if !request.replace {
            self.add_document(snapshot.document);
        } else if request.document == self.document_id() && request.revision == self.rev() && self.password.is_none() {
            self.set_document(snapshot.document);
            self.path = None;
            self.file_name = None;
        } else {
            r.release(id);
            r.error = Some("Recovery cancelled: the document changed while the copy was loading.".into());
            return false;
        }
        self.dirty = true;
        self.recovery_slot.adopt(id, self.rev(), r.interval());
        true
    }

    pub fn recovery_wait(&self) -> Option<std::time::Duration> {
        self.recovery.as_ref().and_then(|r| r.wait(self.recovery_slots()))
    }

    /// Waits for recovery to finish anything already under way, then deletes the copies no
    /// open document needs: closed documents', and those of documents saved or protected since
    /// their last copy. Dirty documents keep theirs. Desktop hosts call this right before the
    /// process exits, the same as they wait out pending print jobs: otherwise a save just before
    /// close can race the process exiting before a now-redundant recovery copy actually gets
    /// removed, so the next launch wrongly offers to recover a document that was in fact saved
    /// cleanly.
    pub fn finish_recovery(&mut self) {
        if let Some(mut r) = self.recovery.take() {
            if r.can_block() {
                if let Some(e) = r.receive(true) {
                    self.apply_recovery(&mut r, e);
                }
                let mut discards: Vec<(String, Option<u64>)> = r.take_closed().into_iter().map(|id| (id, None)).collect();
                discards.extend(self.recovery_docs().filter(|d| !d.wants_copy).filter_map(|d| d.slot.id.clone().map(|id| (id, Some(d.id)))));
                for (id, document) in discards {
                    match r.discard_now(&id, document) {
                        Ok(e) => self.apply_recovery(&mut r, e),
                        Err(e) => r.error = Some(e),
                    }
                }
                if let Some(e) = &r.error {
                    log::warn!("recovery: {e}");
                }
            }
            self.recovery = Some(r);
        }
    }

    /// The user discarded the active document's unsaved changes without closing it (Don't Save
    /// when quitting): its recovery copy goes too, and another is made only after a further edit.
    pub fn discard_recovery_copy(&mut self) {
        if let Some(r) = &mut self.recovery
            && let Some(id) = self.recovery_slot.id.take()
        {
            r.close(id);
            self.recovery_slot.revision = Some(self.rev());
        }
    }

    /// Only an explicit protect/save action removes plaintext copies.
    /// On desktop (blocking worker), waits for removal and fails if removal fails. On async
    /// browser hosts, schedules immediate removal so plaintext never lingers in IndexedDB.
    pub(crate) fn clear_recovery_before_password(&mut self) -> Result<(), CmdError> {
        if let Some(mut r) = self.recovery.take() {
            let result = if r.can_block() {
                self.purge_recovery(&mut r)
            } else {
                if let Some(id) = self.recovery_slot.id.take() {
                    r.close(id);
                    self.recovery_slot.revision = None;
                }
                let _ = r.tick(self.recovery_docs(), Instant::now());
                Ok(())
            };
            self.recovery = Some(r);
            result.map_err(CmdError::Failed)?;
        }
        Ok(())
    }

    /// Waits out the job under way (it may be this document's copy being written), then deletes
    /// the active document's copy.
    fn purge_recovery(&mut self, r: &mut Recovery) -> Result<(), String> {
        if let Some(e) = r.receive(true) {
            self.apply_recovery(r, e);
        }
        let Some(id) = self.recovery_slot.id.clone() else { return Ok(()) };
        let e = r.discard_now(&id, Some(self.document_id()))?;
        self.apply_recovery(r, e);
        if self.recovery_slot.id.is_some() {
            return Err(r.error.clone().unwrap_or_else(|| "the recovery copy could not be removed".into()));
        }
        self.recovery_slot.revision = None;
        Ok(())
    }

    pub(crate) fn recover(&mut self, v: &Value) -> CmdResult {
        let restore = v.get("restore");
        let discard = v.get("discard");
        if restore.is_some() && discard.is_some() {
            return Err(CmdError::Params("choose restore or discard".into()));
        }
        if restore.is_some() || discard.is_some() || v.get("refresh").is_some() {
            let request =
                RecoveryRequest { document: self.document_id(), revision: self.rev(), replace: self.is_untouched_blank() && self.password.is_none() };
            // Only listed copies: never one an open document keeps.
            let listed = self.recovery_documents();
            let known = |id: Option<&str>, what: &str| -> Result<String, CmdError> {
                let id = id.ok_or_else(|| CmdError::Params(format!("{what} must be a recovery id")))?;
                if listed.iter().any(|d| d.id == id) { Ok(id.to_string()) } else { Err(CmdError::Failed("no such recovery copy".into())) }
            };
            let r = self.recovery.as_mut().ok_or_else(|| CmdError::Disabled("local recovery is not enabled in this host".into()))?;
            if let Some(id) = restore {
                r.restore(&known(id.as_str(), "restore")?, request).map_err(CmdError::Failed)?;
            } else if let Some(id) = discard {
                r.discard(&known(id.as_str(), "discard")?).map_err(CmdError::Failed)?;
            } else if v.get("refresh").and_then(Value::as_bool) == Some(true) {
                r.refresh().map_err(CmdError::Failed)?;
            } else {
                return Err(CmdError::Params("refresh must be true".into()));
            }
        }
        Ok(
            json!({"enabled": self.recovery_ready(), "busy": self.recovery_busy(), "documents": self.recovery_documents(), "error": self.recovery_error()}),
        )
    }
}
