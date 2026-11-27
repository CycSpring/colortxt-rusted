use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use tauri::State;

use crate::state::AppState;

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum MetaStoreGetResult {
    Ok {
        ok: bool,
        value: Option<String>,
        #[serde(rename = "updatedAt", skip_serializing_if = "Option::is_none")]
        updated_at: Option<i64>,
    },
    Err {
        ok: bool,
        error: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum MetaStoreSetResult {
    Ok { ok: bool },
    Err { ok: bool, error: String },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum MetaStoreGetAllResult {
    Ok {
        ok: bool,
        entries: HashMap<String, String>,
    },
    Err {
        ok: bool,
        error: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum MetaStoreDeleteResult {
    Ok { ok: bool, deleted: bool },
    Err { ok: bool, error: String },
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn open_meta_connection(db_path: &Path) -> Result<Connection, String> {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let conn = Connection::open(db_path).map_err(|e| e.to_string())?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;
         CREATE TABLE IF NOT EXISTS ui_meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL,
             updated_at INTEGER NOT NULL
         );",
    )
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

fn with_meta_conn<T, F>(state: &AppState, f: F) -> Result<T, String>
where
    F: FnOnce(&Connection) -> Result<T, String>,
{
    let mut guard = state
        .meta_db
        .lock()
        .map_err(|_| "metaStore lock poisoned".to_string())?;
    if guard.is_none() {
        let conn = open_meta_connection(&state.meta_db_path)?;
        *guard = Some(conn);
    }
    match guard.as_ref() {
        Some(conn) => f(conn),
        None => Err("metaStore connection unavailable".to_string()),
    }
}

pub fn meta_get_inner(state: &AppState, key: &str) -> MetaStoreGetResult {
    let clean = key.trim();
    if clean.is_empty() {
        return MetaStoreGetResult::Err {
            ok: false,
            error: "metaStore key is empty".to_string(),
        };
    }
    match with_meta_conn(state, |conn| {
        conn.query_row(
            "SELECT value, updated_at FROM ui_meta WHERE key = ?1",
            params![clean],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())
    }) {
        Ok(Some((value, updated_at))) => MetaStoreGetResult::Ok {
            ok: true,
            value: Some(value),
            updated_at: Some(updated_at),
        },
        Ok(None) => MetaStoreGetResult::Ok {
            ok: true,
            value: None,
            updated_at: None,
        },
        Err(error) => MetaStoreGetResult::Err { ok: false, error },
    }
}

pub fn meta_set_inner(state: &AppState, key: &str, value: &str) -> MetaStoreSetResult {
    let clean = key.trim();
    if clean.is_empty() {
        return MetaStoreSetResult::Err {
            ok: false,
            error: "metaStore key is empty".to_string(),
        };
    }
    let ts = now_epoch_ms();
    match with_meta_conn(state, |conn| {
        conn.execute(
            "INSERT INTO ui_meta (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![clean, value, ts],
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }) {
        Ok(()) => MetaStoreSetResult::Ok { ok: true },
        Err(error) => MetaStoreSetResult::Err { ok: false, error },
    }
}

pub fn meta_get_all_inner(state: &AppState) -> MetaStoreGetAllResult {
    match with_meta_conn(state, |conn| {
        let mut stmt = conn
            .prepare("SELECT key, value FROM ui_meta")
            .map_err(|e| e.to_string())?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        let mut entries = HashMap::new();
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let k: String = row.get(0).map_err(|e| e.to_string())?;
            let v: String = row.get(1).map_err(|e| e.to_string())?;
            entries.insert(k, v);
        }
        Ok(entries)
    }) {
        Ok(entries) => MetaStoreGetAllResult::Ok { ok: true, entries },
        Err(error) => MetaStoreGetAllResult::Err { ok: false, error },
    }
}

pub fn meta_delete_inner(state: &AppState, key: &str) -> MetaStoreDeleteResult {
    let clean = key.trim();
    if clean.is_empty() {
        return MetaStoreDeleteResult::Err {
            ok: false,
            error: "metaStore key is empty".to_string(),
        };
    }
    match with_meta_conn(state, |conn| {
        conn.execute("DELETE FROM ui_meta WHERE key = ?1", params![clean])
            .map(|n| n > 0)
            .map_err(|e| e.to_string())
    }) {
        Ok(deleted) => MetaStoreDeleteResult::Ok { ok: true, deleted },
        Err(error) => MetaStoreDeleteResult::Err { ok: false, error },
    }
}

#[tauri::command]
pub fn meta_store_get(state: State<'_, AppState>, key: String) -> MetaStoreGetResult {
    meta_get_inner(&state, &key)
}

#[tauri::command]
pub fn meta_store_set(
    state: State<'_, AppState>,
    key: String,
    value: String,
) -> MetaStoreSetResult {
    meta_set_inner(&state, &key, &value)
}

#[tauri::command]
pub fn meta_store_get_all(state: State<'_, AppState>) -> MetaStoreGetAllResult {
    meta_get_all_inner(&state)
}

#[tauri::command]
pub fn meta_store_delete(state: State<'_, AppState>, key: String) -> MetaStoreDeleteResult {
    meta_delete_inner(&state, &key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_meta_store_crud_and_wal_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("colortxt-ui-meta.db");
        let state = AppState::new(db_path.clone(), None);

        match meta_set_inner(&state, "colorTxt.session", r#"{"file":"a.txt"}"#) {
            MetaStoreSetResult::Ok { ok } => assert!(ok),
            MetaStoreSetResult::Err { error, .. } => panic!("set failed: {error}"),
        }

        match meta_get_inner(&state, "colorTxt.session") {
            MetaStoreGetResult::Ok {
                ok,
                value,
                updated_at,
            } => {
                assert!(ok);
                assert_eq!(value.as_deref(), Some(r#"{"file":"a.txt"}"#));
                assert!(updated_at.unwrap_or(0) > 0);
            }
            MetaStoreGetResult::Err { error, .. } => panic!("get failed: {error}"),
        }

        match meta_get_all_inner(&state) {
            MetaStoreGetAllResult::Ok { ok, entries } => {
                assert!(ok);
                assert_eq!(entries.len(), 1);
            }
            MetaStoreGetAllResult::Err { error, .. } => panic!("get_all failed: {error}"),
        }

        match meta_delete_inner(&state, "colorTxt.session") {
            MetaStoreDeleteResult::Ok { ok, deleted } => {
                assert!(ok);
                assert!(deleted);
            }
            MetaStoreDeleteResult::Err { error, .. } => panic!("delete failed: {error}"),
        }

        assert!(db_path.exists());
    }
}
