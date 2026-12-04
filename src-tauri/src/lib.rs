#![deny(clippy::all)]

pub mod doc_commands;
pub mod fs_commands;
pub mod meta_store;
pub mod shortcuts;
pub mod state;
pub mod sys_commands;

use std::path::Path;

use tauri::{Manager, RunEvent, WindowEvent};

use crate::fs_commands::is_supported_book_filename;
use crate::state::AppState;
use crate::sys_commands::handle_colortxt_local_protocol;

fn detect_cli_open_book_path() -> Option<String> {
    for arg in std::env::args().skip(1) {
        let trimmed = arg.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            continue;
        }
        let p = Path::new(trimmed);
        if p.is_file() && is_supported_book_filename(trimmed) {
            let resolved = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            return Some(resolved.to_string_lossy().into_owned());
        }
    }
    None
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let cli_book_path = detect_cli_open_book_path();

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_opener::init())
        .register_uri_scheme_protocol("colortxt-local", |ctx, req| {
            let state = ctx.app_handle().state::<AppState>();
            handle_colortxt_local_protocol(&state, &req.uri().to_string())
        })
        .setup(move |app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("colortxt-tauri"));
            let meta_db_path = data_dir.join("colortxt-ui-meta.db");
            app.manage(AppState::new(meta_db_path, cli_book_path));
            shortcuts::register_default_global_shortcut(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::Destroyed = event {
                let state = window.app_handle().state::<AppState>();
                state.release_window(window.label());
            }
        })
        .invoke_handler(tauri::generate_handler![
            // Document engine + EPUB
            doc_commands::doc_status,
            doc_commands::doc_open,
            doc_commands::doc_get_slice,
            doc_commands::doc_get_physical_slice,
            doc_commands::doc_get_full_text,
            doc_commands::doc_reformat,
            doc_commands::doc_search,
            doc_commands::doc_highlight_slice,
            doc_commands::doc_highlight_lines,
            doc_commands::doc_map_line,
            doc_commands::doc_close,
            doc_commands::epub_convert_native,
            // SQLite meta store
            meta_store::meta_store_get,
            meta_store::meta_store_set,
            meta_store::meta_store_get_all,
            meta_store::meta_store_delete,
            // FS / Encoding / Streaming / Watch
            fs_commands::fs_stat,
            fs_commands::fs_exists,
            fs_commands::fs_detect_encoding,
            fs_commands::fs_read_text,
            fs_commands::fs_write_text,
            fs_commands::fs_read_binary,
            fs_commands::fs_write_binary,
            fs_commands::fs_mkdir,
            fs_commands::fs_empty_dir,
            fs_commands::fs_delete,
            fs_commands::fs_rename,
            fs_commands::fs_list_files_recursive,
            fs_commands::fs_list_books_in_dir,
            fs_commands::fs_stream_file,
            fs_commands::fs_watch_current_file,
            // Dialogs / Paths / Shell / Fonts / Media Protocol / Window
            sys_commands::dialog_open_files,
            sys_commands::dialog_open_dir,
            sys_commands::dialog_save_file,
            sys_commands::dialog_message_box,
            sys_commands::app_get_paths,
            sys_commands::app_consume_pending_open_path,
            sys_commands::app_quit,
            sys_commands::window_new,
            sys_commands::shell_open_path,
            sys_commands::shell_show_in_folder,
            sys_commands::shell_open_external,
            sys_commands::system_list_fonts,
            sys_commands::local_media_register,
            sys_commands::local_media_register_batch,
            // Global shortcuts
            shortcuts::global_shortcut_get,
            shortcuts::global_shortcut_validate,
            shortcuts::global_shortcut_set,
            shortcuts::global_shortcut_suspend,
            shortcuts::global_shortcut_resume,
        ]);

    match builder.build(tauri::generate_context!()) {
        Ok(app) => {
            app.run(|app_handle, event| {
                if let RunEvent::Exit = event {
                    shortcuts::unregister_all_global_shortcuts(app_handle);
                    let state = app_handle.state::<AppState>();
                    state.close_all_docs();
                }
            });
        }
        Err(err) => {
            eprintln!("Failed to build ColorTxt Tauri 2 application: {err}");
        }
    }
}
