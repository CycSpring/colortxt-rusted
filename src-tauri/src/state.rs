use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use colortxt_core::document::DocumentStore;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use tauri_plugin_global_shortcut::Shortcut;
use uuid::Uuid;

pub const DEFAULT_TOGGLE_VISIBILITY_ACCELERATOR: &str = "Control+`";

pub struct GlobalShortcutRuntimeState {
    pub all_windows_hidden: bool,
    pub minimized_snapshot: HashMap<String, bool>,
    pub current_accelerator: String,
    pub registered_shortcut: Option<Shortcut>,
    pub suspended_for_recording: bool,
}

impl Default for GlobalShortcutRuntimeState {
    fn default() -> Self {
        Self {
            all_windows_hidden: false,
            minimized_snapshot: HashMap::new(),
            current_accelerator: DEFAULT_TOGGLE_VISIBILITY_ACCELERATOR.to_string(),
            registered_shortcut: None,
            suspended_for_recording: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawSystemFontFace {
    pub family: String,
    pub style: String,
    pub postscript_name: String,
    pub local_names: Vec<String>,
    pub weight: u16,
    pub italic: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
}

#[derive(Default)]
pub struct LocalMediaRegistry {
    path_by_ref: HashMap<String, PathBuf>,
    ref_by_path_key: HashMap<String, String>,
}

impl LocalMediaRegistry {
    fn normalize_key(path: &Path) -> String {
        path.to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase()
    }

    pub fn register_path(&mut self, file_path: &Path) -> Option<String> {
        let meta = std::fs::metadata(file_path).ok()?;
        if !meta.is_file() {
            return None;
        }
        let canonical =
            std::fs::canonicalize(file_path).unwrap_or_else(|_| file_path.to_path_buf());
        let key = Self::normalize_key(&canonical);
        let id = if let Some(existing) = self.ref_by_path_key.get(&key) {
            existing.clone()
        } else {
            let new_id = Uuid::new_v4().to_string();
            self.ref_by_path_key.insert(key, new_id.clone());
            self.path_by_ref.insert(new_id.clone(), canonical);
            new_id
        };
        Some(Self::format_url(&id))
    }

    pub fn resolve_ref(&self, id: &str) -> Option<PathBuf> {
        self.path_by_ref.get(id).cloned()
    }

    #[cfg(target_os = "windows")]
    fn format_url(id: &str) -> String {
        format!("http://colortxt-local.localhost/resource/{id}")
    }

    #[cfg(not(target_os = "windows"))]
    fn format_url(id: &str) -> String {
        format!("colortxt-local://localhost/resource/{id}")
    }
}

pub struct AppState {
    pub doc_store: Arc<DocumentStore>,
    window_docs: Mutex<HashMap<String, HashSet<u64>>>,
    pub meta_db_path: PathBuf,
    pub meta_db: Mutex<Option<Connection>>,
    media_registry: RwLock<LocalMediaRegistry>,
    stream_seq: Mutex<HashMap<String, u64>>,
    watch_seq: Mutex<HashMap<String, u64>>,
    pub cached_fonts: Mutex<Option<Vec<RawSystemFontFace>>>,
    pub pending_open_path: Mutex<Option<String>>,
    pub window_counter: AtomicU64,
    pub global_shortcut: Mutex<GlobalShortcutRuntimeState>,
}

impl AppState {
    pub fn new(meta_db_path: PathBuf, pending_open_path: Option<String>) -> Self {
        Self {
            doc_store: Arc::new(DocumentStore::new()),
            window_docs: Mutex::new(HashMap::new()),
            meta_db_path,
            meta_db: Mutex::new(None),
            media_registry: RwLock::new(LocalMediaRegistry::default()),
            stream_seq: Mutex::new(HashMap::new()),
            watch_seq: Mutex::new(HashMap::new()),
            cached_fonts: Mutex::new(None),
            pending_open_path: Mutex::new(pending_open_path),
            window_counter: AtomicU64::new(1),
            global_shortcut: Mutex::new(GlobalShortcutRuntimeState::default()),
        }
    }

    pub fn track_doc(&self, window_label: &str, doc_id: u64) {
        if let Ok(mut guard) = self.window_docs.lock() {
            guard
                .entry(window_label.to_string())
                .or_default()
                .insert(doc_id);
        }
    }

    pub fn untrack_doc(&self, doc_id: u64) {
        if let Ok(mut guard) = self.window_docs.lock() {
            guard.retain(|_, set| {
                set.remove(&doc_id);
                !set.is_empty()
            });
        }
    }

    /// Release all opened documents and cancel active stream/watch loops owned by `window_label`.
    pub fn release_window(&self, window_label: &str) {
        let doc_ids: Vec<u64> = if let Ok(mut guard) = self.window_docs.lock() {
            guard
                .remove(window_label)
                .map(|s| s.into_iter().collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        for doc_id in doc_ids {
            let _ = self.doc_store.close_document(doc_id);
        }
        let _ = self.next_stream_seq(window_label);
        let _ = self.next_watch_seq(window_label);
    }

    pub fn close_all_docs(&self) {
        let all_ids: Vec<u64> = if let Ok(mut guard) = self.window_docs.lock() {
            let ids: HashSet<u64> = guard.values().flat_map(|s| s.iter().copied()).collect();
            guard.clear();
            ids.into_iter().collect()
        } else {
            Vec::new()
        };
        for doc_id in all_ids {
            let _ = self.doc_store.close_document(doc_id);
        }
    }

    pub fn next_stream_seq(&self, window_label: &str) -> u64 {
        if let Ok(mut guard) = self.stream_seq.lock() {
            let entry = guard.entry(window_label.to_string()).or_insert(0);
            *entry = entry.saturating_add(1);
            *entry
        } else {
            1
        }
    }

    pub fn is_stream_seq_current(&self, window_label: &str, seq: u64) -> bool {
        self.stream_seq
            .lock()
            .ok()
            .and_then(|g| g.get(window_label).copied())
            == Some(seq)
    }

    pub fn next_watch_seq(&self, window_label: &str) -> u64 {
        if let Ok(mut guard) = self.watch_seq.lock() {
            let entry = guard.entry(window_label.to_string()).or_insert(0);
            *entry = entry.saturating_add(1);
            *entry
        } else {
            1
        }
    }

    pub fn is_watch_seq_current(&self, window_label: &str, seq: u64) -> bool {
        self.watch_seq
            .lock()
            .ok()
            .and_then(|g| g.get(window_label).copied())
            == Some(seq)
    }

    pub fn register_local_media(&self, file_path: &str) -> Option<String> {
        let trimmed = file_path.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut guard = self.media_registry.write().ok()?;
        guard.register_path(Path::new(trimmed))
    }

    pub fn resolve_local_media(&self, id: &str) -> Option<PathBuf> {
        let guard = self.media_registry.read().ok()?;
        guard.resolve_ref(id)
    }

    pub fn next_window_label(&self) -> String {
        let n = self.window_counter.fetch_add(1, Ordering::Relaxed);
        format!("reader-{n}")
    }
}
