use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::http::{header, Response as HttpResponse, StatusCode};
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_dialog::{DialogExt, FilePath, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_opener::OpenerExt;

use crate::state::{AppState, RawSystemFontFace};

// ---------- Dialog DTOs (1:1 with `src/shared/colorTxtOpenSaveDialog.ts` & `colorTxtShowMessageBox.ts`) ----------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogFilterDto {
    pub name: String,
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenDialogOptionsDto {
    pub title: Option<String>,
    pub default_path: Option<String>,
    pub filters: Option<Vec<DialogFilterDto>>,
    pub properties: Option<Vec<String>>,
    pub multi_selections: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenDialogResultDto {
    pub canceled: bool,
    pub file_paths: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveDialogOptionsDto {
    pub title: Option<String>,
    pub default_path: Option<String>,
    pub filters: Option<Vec<DialogFilterDto>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveDialogResultDto {
    pub canceled: bool,
    pub file_path: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageBoxOptionsDto {
    pub message: String,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub title: Option<String>,
    pub detail: Option<String>,
    pub buttons: Option<Vec<String>>,
    pub default_id: Option<usize>,
    pub cancel_id: Option<usize>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageBoxResultDto {
    pub response: usize,
    pub checkbox_checked: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppPathsResp {
    pub user_data: String,
    pub home: String,
    pub app_data: String,
    pub temp: String,
    pub documents: String,
    pub downloads: String,
    pub default_ebook_convert_dir: String,
    pub default_unpacked_books_dir: String,
    pub default_portrait_cache_dir: String,
    pub platform: String,
    pub app_version: String,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum ShellOpenPathResp {
    Ok { ok: bool },
    Err { ok: bool, error: String },
}

fn file_path_to_string(fp: FilePath) -> String {
    match fp.as_path() {
        Some(p) => p.to_string_lossy().into_owned(),
        None => fp.to_string(),
    }
}

fn apply_default_dir_and_name<R: tauri::Runtime>(
    mut builder: tauri_plugin_dialog::FileDialogBuilder<R>,
    default_path: Option<&str>,
    is_save: bool,
) -> tauri_plugin_dialog::FileDialogBuilder<R> {
    if let Some(raw) = default_path.map(str::trim).filter(|s| !s.is_empty()) {
        let p = Path::new(raw);
        if p.is_dir() {
            builder = builder.set_directory(p);
        } else {
            if let Some(parent) = p.parent() {
                if parent.is_dir() {
                    builder = builder.set_directory(parent);
                }
            }
            if is_save {
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    builder = builder.set_file_name(name);
                }
            }
        }
    }
    builder
}

#[tauri::command]
pub async fn dialog_open_files(
    app: AppHandle,
    options: Option<OpenDialogOptionsDto>,
) -> Result<OpenDialogResultDto, String> {
    let opts = options.unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        let mut builder = app.dialog().file();
        if let Some(title) = opts.title.as_deref().filter(|s| !s.trim().is_empty()) {
            builder = builder.set_title(title);
        }
        builder = apply_default_dir_and_name(builder, opts.default_path.as_deref(), false);
        if let Some(filters) = &opts.filters {
            for f in filters {
                let exts: Vec<&str> = f
                    .extensions
                    .iter()
                    .map(|e| e.trim().trim_start_matches('.'))
                    .filter(|e| !e.is_empty())
                    .collect();
                if !exts.is_empty() {
                    builder = builder.add_filter(&f.name, &exts);
                }
            }
        }
        let multi = opts.multi_selections.unwrap_or(false)
            || opts
                .properties
                .as_ref()
                .is_some_and(|p| p.iter().any(|x| x == "multiSelections"));

        if multi {
            match builder.blocking_pick_files() {
                Some(list) if !list.is_empty() => OpenDialogResultDto {
                    canceled: false,
                    file_paths: list.into_iter().map(file_path_to_string).collect(),
                },
                _ => OpenDialogResultDto {
                    canceled: true,
                    file_paths: Vec::new(),
                },
            }
        } else {
            match builder.blocking_pick_file() {
                Some(one) => OpenDialogResultDto {
                    canceled: false,
                    file_paths: vec![file_path_to_string(one)],
                },
                None => OpenDialogResultDto {
                    canceled: true,
                    file_paths: Vec::new(),
                },
            }
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn dialog_open_dir(
    app: AppHandle,
    options: Option<OpenDialogOptionsDto>,
) -> Result<OpenDialogResultDto, String> {
    let opts = options.unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        let mut builder = app.dialog().file();
        if let Some(title) = opts.title.as_deref().filter(|s| !s.trim().is_empty()) {
            builder = builder.set_title(title);
        }
        builder = apply_default_dir_and_name(builder, opts.default_path.as_deref(), false);
        let multi = opts.multi_selections.unwrap_or(false)
            || opts
                .properties
                .as_ref()
                .is_some_and(|p| p.iter().any(|x| x == "multiSelections"));

        if multi {
            match builder.blocking_pick_folders() {
                Some(list) if !list.is_empty() => OpenDialogResultDto {
                    canceled: false,
                    file_paths: list.into_iter().map(file_path_to_string).collect(),
                },
                _ => OpenDialogResultDto {
                    canceled: true,
                    file_paths: Vec::new(),
                },
            }
        } else {
            match builder.blocking_pick_folder() {
                Some(one) => OpenDialogResultDto {
                    canceled: false,
                    file_paths: vec![file_path_to_string(one)],
                },
                None => OpenDialogResultDto {
                    canceled: true,
                    file_paths: Vec::new(),
                },
            }
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn dialog_save_file(
    app: AppHandle,
    options: Option<SaveDialogOptionsDto>,
) -> Result<SaveDialogResultDto, String> {
    let opts = options.unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        let mut builder = app.dialog().file();
        if let Some(title) = opts.title.as_deref().filter(|s| !s.trim().is_empty()) {
            builder = builder.set_title(title);
        }
        builder = apply_default_dir_and_name(builder, opts.default_path.as_deref(), true);
        if let Some(filters) = &opts.filters {
            for f in filters {
                let exts: Vec<&str> = f
                    .extensions
                    .iter()
                    .map(|e| e.trim().trim_start_matches('.'))
                    .filter(|e| !e.is_empty())
                    .collect();
                if !exts.is_empty() {
                    builder = builder.add_filter(&f.name, &exts);
                }
            }
        }
        match builder.blocking_save_file() {
            Some(fp) => SaveDialogResultDto {
                canceled: false,
                file_path: file_path_to_string(fp),
            },
            None => SaveDialogResultDto {
                canceled: true,
                file_path: String::new(),
            },
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn dialog_message_box(
    app: AppHandle,
    options: MessageBoxOptionsDto,
) -> Result<MessageBoxResultDto, String> {
    tokio::task::spawn_blocking(move || {
        let body = match options.detail.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(detail) => format!("{}\n\n{detail}", options.message),
            None => options.message.clone(),
        };
        let kind = match options.kind.as_deref() {
            Some("error") => MessageDialogKind::Error,
            Some("warning") => MessageDialogKind::Warning,
            _ => MessageDialogKind::Info,
        };
        let buttons_list = options.buttons.unwrap_or_else(|| vec!["确定".to_string()]);
        let title = options
            .title
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "彩读".to_string());

        if buttons_list.len() >= 2 {
            let cancel_idx = options.cancel_id.unwrap_or(0).min(buttons_list.len() - 1);
            let ok_idx = options
                .default_id
                .filter(|&i| i != cancel_idx && i < buttons_list.len())
                .unwrap_or(if cancel_idx == 0 { 1 } else { 0 });
            let ok_label = buttons_list[ok_idx].clone();
            let cancel_label = buttons_list[cancel_idx].clone();
            let confirmed = app
                .dialog()
                .message(body)
                .title(title)
                .kind(kind)
                .buttons(MessageDialogButtons::OkCancelCustom(ok_label, cancel_label))
                .blocking_show();
            MessageBoxResultDto {
                response: if confirmed { ok_idx } else { cancel_idx },
                checkbox_checked: false,
            }
        } else {
            let ok_label = buttons_list
                .into_iter()
                .next()
                .unwrap_or_else(|| "确定".to_string());
            let _ = app
                .dialog()
                .message(body)
                .title(title)
                .kind(kind)
                .buttons(MessageDialogButtons::OkCustom(ok_label))
                .blocking_show();
            MessageBoxResultDto {
                response: 0,
                checkbox_checked: false,
            }
        }
    })
    .await
    .map_err(|e| e.to_string())
}

// ---------- App Paths, Lifecycle, Shell ----------

fn path_or_empty(res: tauri::Result<PathBuf>) -> String {
    res.map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn current_platform_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

#[tauri::command]
pub fn app_get_paths(app: AppHandle) -> AppPathsResp {
    let resolver = app.path();
    let user_data_pb = resolver
        .app_data_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("colortxt-tauri"));
    let user_data = user_data_pb.to_string_lossy().into_owned();
    let default_ebook_convert_dir = user_data_pb
        .join("ConvertedTxt")
        .to_string_lossy()
        .into_owned();
    let default_unpacked_books_dir = user_data_pb
        .join("UnpackedBooks")
        .to_string_lossy()
        .into_owned();
    let default_portrait_cache_dir = user_data_pb
        .join("CharacterPortrait")
        .to_string_lossy()
        .into_owned();

    AppPathsResp {
        user_data,
        home: path_or_empty(resolver.home_dir()),
        app_data: path_or_empty(resolver.data_dir()),
        temp: path_or_empty(resolver.temp_dir()),
        documents: path_or_empty(resolver.document_dir()),
        downloads: path_or_empty(resolver.download_dir()),
        default_ebook_convert_dir,
        default_unpacked_books_dir,
        default_portrait_cache_dir,
        platform: current_platform_name().to_string(),
        app_version: app.package_info().version.to_string(),
    }
}

#[tauri::command]
pub fn app_consume_pending_open_path(state: State<'_, AppState>) -> Option<String> {
    state
        .pending_open_path
        .lock()
        .ok()
        .and_then(|mut g| g.take())
}

#[tauri::command]
pub fn app_quit(app: AppHandle, state: State<'_, AppState>) {
    state.close_all_docs();
    app.exit(0);
}

#[tauri::command]
pub async fn window_new(
    app: AppHandle,
    state: State<'_, AppState>,
    open_file_path: Option<String>,
) -> Result<(), String> {
    if let Some(p) = open_file_path
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        if let Ok(mut guard) = state.pending_open_path.lock() {
            *guard = Some(p);
        }
    }
    let label = state.next_window_label();
    WebviewWindowBuilder::new(&app, label, WebviewUrl::App("index.html".into()))
        .title("彩读 (Tauri 2)")
        .inner_size(1280.0, 860.0)
        .min_inner_size(800.0, 600.0)
        .resizable(true)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn shell_open_path(app: AppHandle, path: String) -> ShellOpenPathResp {
    let trimmed = path.trim().to_string();
    if trimmed.is_empty() {
        return ShellOpenPathResp::Err {
            ok: false,
            error: "路径为空".to_string(),
        };
    }
    let p = Path::new(&trimmed);
    if !p.exists() {
        if let Err(e) = std::fs::create_dir_all(p) {
            return ShellOpenPathResp::Err {
                ok: false,
                error: e.to_string(),
            };
        }
    }
    match app.opener().open_path(&trimmed, None::<&str>) {
        Ok(()) => ShellOpenPathResp::Ok { ok: true },
        Err(e) => ShellOpenPathResp::Err {
            ok: false,
            error: e.to_string(),
        },
    }
}

#[tauri::command]
pub async fn shell_show_in_folder(app: AppHandle, path: String) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    app.opener()
        .reveal_item_in_dir(Path::new(trimmed))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn shell_open_external(app: AppHandle, url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    app.opener()
        .open_url(trimmed, None::<&str>)
        .map_err(|e| e.to_string())
}

// ---------- System Fonts (`fontdb`, zero subprocess) ----------

fn style_label_from_fontdb(weight: u16, italic: bool) -> String {
    let w = match weight {
        0..=150 => "Thin",
        151..=250 => "ExtraLight",
        251..=350 => "Light",
        351..=450 => "Regular",
        451..=550 => "Medium",
        551..=650 => "SemiBold",
        651..=750 => "Bold",
        751..=850 => "ExtraBold",
        _ => "Black",
    };
    if italic {
        if w == "Regular" {
            "Italic".to_string()
        } else {
            format!("{w} Italic")
        }
    } else {
        w.to_string()
    }
}

pub fn load_system_fonts_inner(state: &AppState) -> Vec<RawSystemFontFace> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();

    let mut seen: HashSet<(String, String, u16, bool)> = HashSet::new();
    let mut faces: Vec<RawSystemFontFace> = Vec::new();

    for face in db.faces() {
        let Some((family, _)) = face.families.first() else {
            continue;
        };
        let family_trimmed = family.trim();
        if family_trimmed.is_empty() || family_trimmed.starts_with('.') {
            continue;
        }
        let weight = face.weight.0;
        let italic = matches!(face.style, fontdb::Style::Italic | fontdb::Style::Oblique);
        let style = style_label_from_fontdb(weight, italic);
        let dedupe_key = (
            family_trimmed.to_string(),
            face.post_script_name.clone(),
            weight,
            italic,
        );
        if !seen.insert(dedupe_key) {
            continue;
        }

        let mut local_names: Vec<String> = Vec::new();
        for (fam, _) in &face.families {
            let t = fam.trim();
            if !t.is_empty() && t != family_trimmed && !local_names.iter().any(|x| x == t) {
                local_names.push(t.to_string());
            }
        }

        let (file_path, file_url) = match &face.source {
            fontdb::Source::File(p) | fontdb::Source::SharedFile(p, _) => {
                let s = p.to_string_lossy().into_owned();
                let url = state.register_local_media(&s);
                (Some(s), url)
            }
            fontdb::Source::Binary(_) => (None, None),
        };

        faces.push(RawSystemFontFace {
            family: family_trimmed.to_string(),
            style,
            postscript_name: face.post_script_name.clone(),
            local_names,
            weight,
            italic,
            file_url,
            file_path,
        });
    }

    faces
}

#[tauri::command]
pub async fn system_list_fonts(
    app: AppHandle,
    state: State<'_, AppState>,
    force: Option<bool>,
) -> Result<Vec<RawSystemFontFace>, String> {
    if !force.unwrap_or(false) {
        if let Ok(guard) = state.cached_fonts.lock() {
            if let Some(cached) = guard.as_ref() {
                if !cached.is_empty() {
                    return Ok(cached.clone());
                }
            }
        }
    }
    let handle = app.clone();
    tokio::task::spawn_blocking(move || {
        let st = handle.state::<AppState>();
        let loaded = load_system_fonts_inner(&st);
        if let Ok(mut guard) = st.cached_fonts.lock() {
            *guard = Some(loaded.clone());
        }
        loaded
    })
    .await
    .map_err(|e| e.to_string())
}

// ---------- `colortxt-local` Media Protocol & Registry ----------

#[tauri::command]
pub fn local_media_register(state: State<'_, AppState>, file_path: String) -> Option<String> {
    state.register_local_media(&file_path)
}

#[tauri::command]
pub fn local_media_register_batch(
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(url) = state.register_local_media(trimmed) {
            out.insert(trimmed.to_string(), url);
        }
    }
    out
}

fn mime_for_extension(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("ttc") => "font/collection",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

fn extract_resource_id(uri_str: &str) -> Option<&str> {
    let marker = "/resource/";
    let idx = uri_str.find(marker)?;
    let rest = &uri_str[idx + marker.len()..];
    let id = rest.split(['?', '#', '/']).next()?;
    if id.is_empty() {
        None
    } else {
        Some(id)
    }
}

fn build_status_response(status: StatusCode) -> HttpResponse<Vec<u8>> {
    HttpResponse::builder()
        .status(status)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Vec::new())
        .unwrap_or_else(|_| HttpResponse::new(Vec::new()))
}

pub fn handle_colortxt_local_protocol(
    state: &AppState,
    request_uri: &str,
) -> HttpResponse<Vec<u8>> {
    let Some(id) = extract_resource_id(request_uri) else {
        return build_status_response(StatusCode::NOT_FOUND);
    };
    let Some(fs_path) = state.resolve_local_media(id) else {
        return build_status_response(StatusCode::NOT_FOUND);
    };
    let Ok(bytes) = std::fs::read(&fs_path) else {
        return build_status_response(StatusCode::NOT_FOUND);
    };
    let ct = mime_for_extension(&fs_path);
    HttpResponse::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, ct)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::CACHE_CONTROL, "private, max-age=86400")
        .body(bytes)
        .unwrap_or_else(|_| build_status_response(StatusCode::INTERNAL_SERVER_ERROR))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_media_register_and_protocol_serve_image() {
        let dir = tempfile::tempdir().expect("tempdir");
        let img = dir.path().join("cover.png");
        let png_bytes = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        std::fs::write(&img, &png_bytes).expect("write png");

        let state = AppState::new(dir.path().join("meta.db"), None);
        let url = state
            .register_local_media(&img.to_string_lossy())
            .expect("registered url");
        assert!(url.contains("/resource/"));

        let resp = handle_colortxt_local_protocol(&state, &url);
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.body(), &png_bytes);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("image/png")
        );
    }

    #[test]
    fn fontdb_enumerates_system_fonts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(dir.path().join("meta.db"), None);
        let fonts = load_system_fonts_inner(&state);
        assert!(!fonts.is_empty(), "expected at least one system font");
    }
}
