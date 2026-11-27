use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use colortxt_core::encoding::{
    decode_bytes, detect_file_encoding, normalize_encoding_name, resolve_encoding,
};
use serde::Serialize;
use tauri::ipc::Response as IpcResponse;
use tauri::{Emitter, Manager, State, Window};

use crate::state::AppState;

const SUPPORTED_BOOK_EXTS: &[&str] = &[
    ".txt", ".md", ".ctz", ".ctzx", ".epub", ".mobi", ".azw3", ".fb2", ".fbz", ".pdf", ".chm",
];

pub fn is_supported_book_filename(file_name: &str) -> bool {
    let lower = file_name.trim().to_ascii_lowercase();
    SUPPORTED_BOOK_EXTS.iter().any(|ext| lower.ends_with(ext))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsStatResp {
    pub size: u64,
    pub mtime_ms: f64,
    pub is_file: bool,
    pub is_directory: bool,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum FsReadTextResp {
    Ok {
        ok: bool,
        text: String,
        encoding: String,
    },
    Err {
        ok: bool,
        message: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum FsWriteResp {
    Ok { ok: bool },
    Err { ok: bool, message: String },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsSimpleOkResp {
    pub ok: bool,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum FsRenameResp {
    Ok {
        ok: bool,
        path: String,
        size: u64,
    },
    Err {
        ok: bool,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsListFilesRecursiveResp {
    pub ok: bool,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookDirFileItem {
    pub name: String,
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsListBooksResp {
    pub dir_path: String,
    pub files: Vec<BookDirFileItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
enum DirListScanEvent {
    Start {
        #[serde(rename = "dirPath")]
        dir_path: String,
    },
    Progress {
        name: String,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StreamStartPayload {
    request_id: u64,
    file_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_file_path: Option<String>,
    encoding: String,
    total_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StreamChunkPayload {
    request_id: u64,
    file_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_file_path: Option<String>,
    text: String,
    read_bytes: u64,
    total_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StreamEndPayload {
    request_id: u64,
    file_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_file_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StreamErrorPayload {
    request_id: u64,
    file_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_file_path: Option<String>,
    message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DiskChangedPayload {
    path: String,
    mtime_ms: f64,
}

fn system_time_to_ms(t: std::io::Result<std::time::SystemTime>) -> f64 {
    t.ok()
        .and_then(|st| st.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

/// Encode text using the requested encoding name (`utf8`, `gb18030`, `utf16le`, `utf16be`, etc.).
pub fn encode_text_bytes(content: &str, encoding_name: &str) -> Vec<u8> {
    let normalized = normalize_encoding_name(encoding_name);
    match normalized.as_str() {
        "utf8" => content.as_bytes().to_vec(),
        "utf16le" => {
            let mut out = Vec::with_capacity(content.len() * 2 + 2);
            for unit in content.encode_utf16() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
            out
        }
        "utf16be" => {
            let mut out = Vec::with_capacity(content.len() * 2 + 2);
            for unit in content.encode_utf16() {
                out.extend_from_slice(&unit.to_be_bytes());
            }
            out
        }
        _ => {
            let enc = resolve_encoding(&normalized).unwrap_or(encoding_rs::UTF_8);
            let (cow, _, _) = enc.encode(content);
            cow.into_owned()
        }
    }
}

pub fn scan_books_under_dir<F>(root_dir: &Path, mut on_progress: F) -> Vec<BookDirFileItem>
where
    F: FnMut(&str, &Path),
{
    let mut files = Vec::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut stack: Vec<PathBuf> = vec![root_dir.to_path_buf()];

    while let Some(current_dir) = stack.pop() {
        let Ok(canon) = fs::canonicalize(&current_dir) else {
            continue;
        };
        if !visited_dirs.insert(canon) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&current_dir) else {
            continue;
        };

        let mut subdirs: Vec<PathBuf> = Vec::new();
        for entry_res in entries {
            let Ok(entry) = entry_res else {
                continue;
            };
            let full_path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let file_name = entry.file_name().to_string_lossy().into_owned();

            if ft.is_dir() {
                subdirs.push(full_path);
                continue;
            }
            if ft.is_symlink() {
                if let Ok(meta) = fs::metadata(&full_path) {
                    if meta.is_dir() {
                        subdirs.push(full_path);
                    } else if meta.is_file() && is_supported_book_filename(&file_name) {
                        let rel = full_path
                            .strip_prefix(root_dir)
                            .unwrap_or(&full_path)
                            .to_string_lossy()
                            .replace('\\', "/");
                        on_progress(&rel, &full_path);
                        files.push(BookDirFileItem {
                            name: rel,
                            path: full_path.to_string_lossy().into_owned(),
                            size: meta.len(),
                        });
                    }
                }
                continue;
            }
            if !ft.is_file() || !is_supported_book_filename(&file_name) {
                continue;
            }
            let Ok(meta) = fs::metadata(&full_path) else {
                continue;
            };
            let rel = full_path
                .strip_prefix(root_dir)
                .unwrap_or(&full_path)
                .to_string_lossy()
                .replace('\\', "/");
            on_progress(&rel, &full_path);
            files.push(BookDirFileItem {
                name: rel,
                path: full_path.to_string_lossy().into_owned(),
                size: meta.len(),
            });
        }

        for sub in subdirs.into_iter().rev() {
            stack.push(sub);
        }
    }

    files.sort_by_key(|a| a.name.to_lowercase());
    files
}

fn walk_files_recursive_inner(root: &Path, current: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(current) else {
        return;
    };
    for entry_res in entries {
        let Ok(entry) = entry_res else {
            continue;
        };
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            walk_files_recursive_inner(root, &path, out);
        } else if ft.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
}

#[tauri::command]
pub fn fs_stat(path: String) -> Result<FsStatResp, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Ok(FsStatResp {
            size: 0,
            mtime_ms: 0.0,
            is_file: false,
            is_directory: false,
        });
    }
    match fs::metadata(trimmed) {
        Ok(m) => Ok(FsStatResp {
            size: m.len(),
            mtime_ms: system_time_to_ms(m.modified()),
            is_file: m.is_file(),
            is_directory: m.is_dir(),
        }),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(FsStatResp {
            size: 0,
            mtime_ms: 0.0,
            is_file: false,
            is_directory: false,
        }),
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command]
pub fn fs_exists(path: String) -> bool {
    let trimmed = path.trim();
    !trimmed.is_empty() && Path::new(trimmed).exists()
}

#[tauri::command]
pub async fn fs_detect_encoding(path: String, locale: Option<String>) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let loc = locale.as_deref().unwrap_or("zh-CN");
        detect_file_encoding(Path::new(path.trim()), Some(loc)).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn fs_read_text(path: String, locale: Option<String>) -> Result<FsReadTextResp, String> {
    tokio::task::spawn_blocking(move || {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return FsReadTextResp::Err {
                ok: false,
                message: "路径为空".to_string(),
            };
        }
        let p = Path::new(trimmed);
        match fs::metadata(p) {
            Ok(m) if m.is_file() => {}
            Ok(_) => {
                return FsReadTextResp::Err {
                    ok: false,
                    message: "路径不是可读文件".to_string(),
                }
            }
            Err(e) => {
                return FsReadTextResp::Err {
                    ok: false,
                    message: e.to_string(),
                }
            }
        }
        let loc = locale.as_deref().unwrap_or("zh-CN");
        let encoding = match detect_file_encoding(p, Some(loc)) {
            Ok(enc) => enc,
            Err(e) => {
                return FsReadTextResp::Err {
                    ok: false,
                    message: e.to_string(),
                }
            }
        };
        match fs::read(p) {
            Ok(raw) => {
                let text = decode_bytes(&raw, &encoding);
                FsReadTextResp::Ok {
                    ok: true,
                    text,
                    encoding,
                }
            }
            Err(e) => FsReadTextResp::Err {
                ok: false,
                message: e.to_string(),
            },
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn fs_write_text(
    path: String,
    content: String,
    encoding: Option<String>,
) -> Result<FsWriteResp, String> {
    tokio::task::spawn_blocking(move || {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return FsWriteResp::Err {
                ok: false,
                message: "路径为空".to_string(),
            };
        }
        let target = Path::new(trimmed);
        if let Some(parent) = target.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                return FsWriteResp::Err {
                    ok: false,
                    message: e.to_string(),
                };
            }
        }
        let enc = encoding.as_deref().unwrap_or("utf8");
        let bytes = encode_text_bytes(&content, enc);
        match fs::write(target, bytes) {
            Ok(()) => FsWriteResp::Ok { ok: true },
            Err(e) => FsWriteResp::Err {
                ok: false,
                message: e.to_string(),
            },
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn fs_read_binary(path: String) -> Result<IpcResponse, String> {
    let bytes = tokio::task::spawn_blocking(move || fs::read(path.trim()))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    Ok(IpcResponse::new(bytes))
}

#[tauri::command]
pub async fn fs_write_binary(path: String, base64: String) -> Result<FsWriteResp, String> {
    tokio::task::spawn_blocking(move || {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return FsWriteResp::Err {
                ok: false,
                message: "路径为空".to_string(),
            };
        }
        let bytes = match BASE64_STANDARD.decode(base64.trim()) {
            Ok(b) => b,
            Err(e) => {
                return FsWriteResp::Err {
                    ok: false,
                    message: format!("base64 decode error: {e}"),
                }
            }
        };
        let target = Path::new(trimmed);
        if let Some(parent) = target.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                return FsWriteResp::Err {
                    ok: false,
                    message: e.to_string(),
                };
            }
        }
        match fs::write(target, bytes) {
            Ok(()) => FsWriteResp::Ok { ok: true },
            Err(e) => FsWriteResp::Err {
                ok: false,
                message: e.to_string(),
            },
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn fs_mkdir(path: String) -> Result<FsSimpleOkResp, String> {
    tokio::task::spawn_blocking(move || fs::create_dir_all(path.trim()))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    Ok(FsSimpleOkResp { ok: true })
}

#[tauri::command]
pub async fn fs_empty_dir(path: String) -> Result<FsSimpleOkResp, String> {
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        let target = Path::new(path.trim());
        if target.exists() {
            if target.is_dir() {
                fs::remove_dir_all(target)?;
            } else {
                fs::remove_file(target)?;
            }
        }
        fs::create_dir_all(target)?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    Ok(FsSimpleOkResp { ok: true })
}

#[tauri::command]
pub async fn fs_delete(path: String) -> Result<FsSimpleOkResp, String> {
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        let target = Path::new(path.trim());
        match fs::symlink_metadata(target) {
            Ok(meta) => {
                if meta.is_dir() {
                    fs::remove_dir_all(target)?;
                } else {
                    fs::remove_file(target)?;
                }
                Ok(())
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    Ok(FsSimpleOkResp { ok: true })
}

#[tauri::command]
pub async fn fs_rename(from_path: String, to_path: String) -> Result<FsRenameResp, String> {
    tokio::task::spawn_blocking(move || {
        let from = from_path.trim();
        let to = to_path.trim();
        if from.is_empty() || to.is_empty() {
            return FsRenameResp::Err {
                ok: false,
                message: "路径不能为空".to_string(),
                code: Some("EINVAL".to_string()),
            };
        }
        match fs::rename(from, to) {
            Ok(()) => {
                let size = fs::metadata(to)
                    .ok()
                    .filter(|m| m.is_file())
                    .map(|m| m.len())
                    .unwrap_or(0);
                FsRenameResp::Ok {
                    ok: true,
                    path: to.to_string(),
                    size,
                }
            }
            Err(e) => FsRenameResp::Err {
                ok: false,
                message: e.to_string(),
                code: Some(format!("{:?}", e.kind())),
            },
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn fs_list_files_recursive(path: String) -> Result<FsListFilesRecursiveResp, String> {
    let files = tokio::task::spawn_blocking(move || {
        let root = Path::new(path.trim());
        let mut out = Vec::new();
        if root.is_dir() {
            walk_files_recursive_inner(root, root, &mut out);
        }
        out
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(FsListFilesRecursiveResp { ok: true, files })
}

#[tauri::command]
pub async fn fs_list_books_in_dir(
    window: Window,
    dir_path: String,
) -> Result<FsListBooksResp, String> {
    let trimmed = dir_path.trim().to_string();
    let _ = window.emit(
        "dir:listTxtFiles:scan",
        DirListScanEvent::Start {
            dir_path: trimmed.clone(),
        },
    );
    let win_for_scan = window.clone();
    let dir_clone = trimmed.clone();
    let files = tokio::task::spawn_blocking(move || {
        scan_books_under_dir(Path::new(&dir_clone), |rel, _| {
            let _ = win_for_scan.emit(
                "dir:listTxtFiles:scan",
                DirListScanEvent::Progress {
                    name: rel.to_string(),
                },
            );
        })
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(FsListBooksResp {
        dir_path: trimmed,
        files,
    })
}

#[tauri::command]
pub async fn fs_stream_file(
    window: Window,
    state: State<'_, AppState>,
    file_path: String,
    session_file_path: Option<String>,
    locale: Option<String>,
) -> Result<u64, String> {
    let label = window.label().to_string();
    let request_id = state.next_stream_seq(&label);
    let clean_session = session_file_path
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let app_handle = window.app_handle().clone();

    tokio::task::spawn_blocking(move || {
        let state_ref = app_handle.state::<AppState>();
        let trimmed = file_path.trim().to_string();
        let path = Path::new(&trimmed);

        let total_bytes = match fs::metadata(path) {
            Ok(m) if m.is_file() => m.len(),
            Ok(_) => {
                let _ = window.emit(
                    "file:stream-error",
                    StreamErrorPayload {
                        request_id,
                        file_path: trimmed,
                        session_file_path: clean_session,
                        message: "路径不是可读文件".to_string(),
                    },
                );
                return;
            }
            Err(e) => {
                let _ = window.emit(
                    "file:stream-error",
                    StreamErrorPayload {
                        request_id,
                        file_path: trimmed,
                        session_file_path: clean_session,
                        message: e.to_string(),
                    },
                );
                return;
            }
        };

        let loc = locale.as_deref().unwrap_or("zh-CN");
        let encoding = match detect_file_encoding(path, Some(loc)) {
            Ok(enc) => enc,
            Err(e) => {
                let _ = window.emit(
                    "file:stream-error",
                    StreamErrorPayload {
                        request_id,
                        file_path: trimmed,
                        session_file_path: clean_session,
                        message: e.to_string(),
                    },
                );
                return;
            }
        };

        let mut file = match File::open(path) {
            Ok(f) => f,
            Err(e) => {
                let _ = window.emit(
                    "file:stream-error",
                    StreamErrorPayload {
                        request_id,
                        file_path: trimmed,
                        session_file_path: clean_session,
                        message: e.to_string(),
                    },
                );
                return;
            }
        };

        if !state_ref.is_stream_seq_current(&label, request_id) {
            return;
        }

        let _ = window.emit(
            "file:stream-start",
            StreamStartPayload {
                request_id,
                file_path: trimmed.clone(),
                session_file_path: clean_session.clone(),
                encoding: encoding.clone(),
                total_bytes,
            },
        );

        let enc = resolve_encoding(&encoding).unwrap_or(encoding_rs::UTF_8);
        let mut decoder = enc.new_decoder_with_bom_removal();
        let mut buf = vec![0u8; 256 * 1024];
        let mut read_bytes = 0u64;

        loop {
            if !state_ref.is_stream_seq_current(&label, request_id) {
                return;
            }
            match file.read(&mut buf) {
                Ok(0) => {
                    let mut tail = String::with_capacity(64);
                    let _ = decoder.decode_to_string(&[], &mut tail, true);
                    if !tail.is_empty() {
                        let _ = window.emit(
                            "file:stream-chunk",
                            StreamChunkPayload {
                                request_id,
                                file_path: trimmed.clone(),
                                session_file_path: clean_session.clone(),
                                text: tail,
                                read_bytes,
                                total_bytes,
                            },
                        );
                    }
                    let _ = window.emit(
                        "file:stream-end",
                        StreamEndPayload {
                            request_id,
                            file_path: trimmed,
                            session_file_path: clean_session,
                        },
                    );
                    return;
                }
                Ok(n) => {
                    read_bytes = read_bytes.saturating_add(n as u64);
                    let cap = decoder
                        .max_utf8_buffer_length(n)
                        .unwrap_or(n.saturating_mul(4));
                    let mut text = String::with_capacity(cap);
                    let _ = decoder.decode_to_string(&buf[..n], &mut text, false);
                    let _ = window.emit(
                        "file:stream-chunk",
                        StreamChunkPayload {
                            request_id,
                            file_path: trimmed.clone(),
                            session_file_path: clean_session.clone(),
                            text,
                            read_bytes,
                            total_bytes,
                        },
                    );
                }
                Err(e) => {
                    let _ = window.emit(
                        "file:stream-error",
                        StreamErrorPayload {
                            request_id,
                            file_path: trimmed,
                            session_file_path: clean_session,
                            message: e.to_string(),
                        },
                    );
                    return;
                }
            }
        }
    });

    Ok(request_id)
}

#[tauri::command]
pub async fn fs_watch_current_file(
    window: Window,
    state: State<'_, AppState>,
    file_path: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let seq = state.next_watch_seq(&label);
    let Some(raw) = file_path else {
        return Ok(());
    };
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        return Ok(());
    }
    let initial_mtime = match fs::metadata(&trimmed) {
        Ok(m) if m.is_file() => system_time_to_ms(m.modified()),
        _ => return Ok(()),
    };

    let app_handle = window.app_handle().clone();
    tokio::spawn(async move {
        let mut last_mtime = initial_mtime;
        let mut ticker = tokio::time::interval(Duration::from_millis(1500));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let state_ref = app_handle.state::<AppState>();
            if !state_ref.is_watch_seq_current(&label, seq) {
                break;
            }
            if let Ok(m) = tokio::fs::metadata(&trimmed).await {
                if m.is_file() {
                    let cur = system_time_to_ms(m.modified());
                    if cur > last_mtime + 0.5 {
                        last_mtime = cur;
                        let _ = window.emit(
                            "file:disk-changed",
                            DiskChangedPayload {
                                path: trimmed.clone(),
                                mtime_ms: cur,
                            },
                        );
                    }
                }
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_utf8_gb18030_and_utf16_cleanly() {
        let s = "第一章 完美世界";
        assert_eq!(decode_bytes(&encode_text_bytes(s, "utf8"), "utf8"), s);
        assert_eq!(decode_bytes(&encode_text_bytes(s, "gb18030"), "gb18030"), s);
        assert_eq!(decode_bytes(&encode_text_bytes(s, "utf16le"), "utf16le"), s);
        assert_eq!(decode_bytes(&encode_text_bytes(s, "utf16be"), "utf16be"), s);
    }

    #[test]
    fn scans_supported_books_in_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("a.txt"), "hello").expect("write txt");
        fs::write(dir.path().join("b.epub"), "zip").expect("write epub");
        fs::write(dir.path().join("ignore.jpg"), "img").expect("write jpg");
        let sub = dir.path().join("sub");
        fs::create_dir_all(&sub).expect("mkdir");
        fs::write(sub.join("c.md"), "# hi").expect("write md");

        let books = scan_books_under_dir(dir.path(), |_, _| {});
        let names: Vec<&str> = books.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, vec!["a.txt", "b.epub", "sub/c.md"]);
    }
}
