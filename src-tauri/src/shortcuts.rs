use std::collections::HashMap;

use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

use crate::state::AppState;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalShortcutOpResp {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl GlobalShortcutOpResp {
    fn ok() -> Self {
        Self {
            ok: true,
            message: None,
        }
    }

    fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: Some(msg.into()),
        }
    }
}

fn split_accelerator_tokens(raw: &str) -> Vec<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    // Preserve trailing literal `+` (e.g. `Control++` or `+`) without losing it to `.split('+')`.
    if trimmed == "+" {
        return vec!["+"];
    }
    if let Some(prefix) = trimmed.strip_suffix("++") {
        let mut parts: Vec<&str> = prefix
            .split('+')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        parts.push("+");
        return parts;
    }
    trimmed
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_modifier_token(lower: &str) -> Option<Modifiers> {
    match lower {
        "control" | "ctrl" => Some(Modifiers::CONTROL),
        "commandorcontrol" | "cmdorctrl" => {
            if cfg!(target_os = "macos") {
                Some(Modifiers::SUPER)
            } else {
                Some(Modifiers::CONTROL)
            }
        }
        "command" | "cmd" | "super" | "meta" | "win" => Some(Modifiers::SUPER),
        "alt" | "option" | "altgr" => Some(Modifiers::ALT),
        "shift" => Some(Modifiers::SHIFT),
        _ => None,
    }
}

fn parse_key_token(raw: &str) -> Option<Code> {
    match raw.to_ascii_lowercase().as_str() {
        "`" | "~" | "backquote" => Some(Code::Backquote),
        "-" | "_" | "minus" => Some(Code::Minus),
        "=" | "+" | "equal" | "plus" => Some(Code::Equal),
        "[" | "{" | "bracketleft" => Some(Code::BracketLeft),
        "]" | "}" | "bracketright" => Some(Code::BracketRight),
        "\\" | "|" | "backslash" => Some(Code::Backslash),
        ";" | ":" | "semicolon" => Some(Code::Semicolon),
        "'" | "\"" | "quote" => Some(Code::Quote),
        "," | "<" | "comma" => Some(Code::Comma),
        "." | ">" | "period" => Some(Code::Period),
        "/" | "?" | "slash" => Some(Code::Slash),
        "space" | " " => Some(Code::Space),
        "tab" => Some(Code::Tab),
        "enter" | "return" => Some(Code::Enter),
        "escape" | "esc" => Some(Code::Escape),
        "backspace" => Some(Code::Backspace),
        "delete" | "del" => Some(Code::Delete),
        "insert" | "ins" => Some(Code::Insert),
        "home" => Some(Code::Home),
        "end" => Some(Code::End),
        "pageup" | "pgup" => Some(Code::PageUp),
        "pagedown" | "pgdn" => Some(Code::PageDown),
        "up" | "arrowup" => Some(Code::ArrowUp),
        "down" | "arrowdown" => Some(Code::ArrowDown),
        "left" | "arrowleft" => Some(Code::ArrowLeft),
        "right" | "arrowright" => Some(Code::ArrowRight),
        "0" | "digit0" => Some(Code::Digit0),
        "1" | "digit1" => Some(Code::Digit1),
        "2" | "digit2" => Some(Code::Digit2),
        "3" | "digit3" => Some(Code::Digit3),
        "4" | "digit4" => Some(Code::Digit4),
        "5" | "digit5" => Some(Code::Digit5),
        "6" | "digit6" => Some(Code::Digit6),
        "7" | "digit7" => Some(Code::Digit7),
        "8" | "digit8" => Some(Code::Digit8),
        "9" | "digit9" => Some(Code::Digit9),
        "a" | "keya" => Some(Code::KeyA),
        "b" | "keyb" => Some(Code::KeyB),
        "c" | "keyc" => Some(Code::KeyC),
        "d" | "keyd" => Some(Code::KeyD),
        "e" | "keye" => Some(Code::KeyE),
        "f" | "keyf" => Some(Code::KeyF),
        "g" | "keyg" => Some(Code::KeyG),
        "h" | "keyh" => Some(Code::KeyH),
        "i" | "keyi" => Some(Code::KeyI),
        "j" | "keyj" => Some(Code::KeyJ),
        "k" | "keyk" => Some(Code::KeyK),
        "l" | "keyl" => Some(Code::KeyL),
        "m" | "keym" => Some(Code::KeyM),
        "n" | "keyn" => Some(Code::KeyN),
        "o" | "keyo" => Some(Code::KeyO),
        "p" | "keyp" => Some(Code::KeyP),
        "q" | "keyq" => Some(Code::KeyQ),
        "r" | "keyr" => Some(Code::KeyR),
        "s" | "keys" => Some(Code::KeyS),
        "t" | "keyt" => Some(Code::KeyT),
        "u" | "keyu" => Some(Code::KeyU),
        "v" | "keyv" => Some(Code::KeyV),
        "w" | "keyw" => Some(Code::KeyW),
        "x" | "keyx" => Some(Code::KeyX),
        "y" | "keyy" => Some(Code::KeyY),
        "z" | "keyz" => Some(Code::KeyZ),
        "f1" => Some(Code::F1),
        "f2" => Some(Code::F2),
        "f3" => Some(Code::F3),
        "f4" => Some(Code::F4),
        "f5" => Some(Code::F5),
        "f6" => Some(Code::F6),
        "f7" => Some(Code::F7),
        "f8" => Some(Code::F8),
        "f9" => Some(Code::F9),
        "f10" => Some(Code::F10),
        "f11" => Some(Code::F11),
        "f12" => Some(Code::F12),
        "f13" => Some(Code::F13),
        "f14" => Some(Code::F14),
        "f15" => Some(Code::F15),
        "f16" => Some(Code::F16),
        "f17" => Some(Code::F17),
        "f18" => Some(Code::F18),
        "f19" => Some(Code::F19),
        "f20" => Some(Code::F20),
        "f21" => Some(Code::F21),
        "f22" => Some(Code::F22),
        "f23" => Some(Code::F23),
        "f24" => Some(Code::F24),
        "num0" | "numpad0" => Some(Code::Numpad0),
        "num1" | "numpad1" => Some(Code::Numpad1),
        "num2" | "numpad2" => Some(Code::Numpad2),
        "num3" | "numpad3" => Some(Code::Numpad3),
        "num4" | "numpad4" => Some(Code::Numpad4),
        "num5" | "numpad5" => Some(Code::Numpad5),
        "num6" | "numpad6" => Some(Code::Numpad6),
        "num7" | "numpad7" => Some(Code::Numpad7),
        "num8" | "numpad8" => Some(Code::Numpad8),
        "num9" | "numpad9" => Some(Code::Numpad9),
        "numadd" | "numpadadd" => Some(Code::NumpadAdd),
        "numsub" | "numpadsubtract" => Some(Code::NumpadSubtract),
        "nummult" | "numpadmultiply" => Some(Code::NumpadMultiply),
        "numdiv" | "numpaddivide" => Some(Code::NumpadDivide),
        "numdec" | "numpaddecimal" => Some(Code::NumpadDecimal),
        "numenter" | "numpadenter" => Some(Code::NumpadEnter),
        _ => None,
    }
}

/// Parse an Electron accelerator string (e.g. `"Control+`"`, `"CommandOrControl+Shift+H"`,
/// `"Alt+Space"`) into a `tauri_plugin_global_shortcut::Shortcut`.
pub fn parse_electron_accelerator(raw: &str) -> Result<Shortcut, String> {
    let tokens = split_accelerator_tokens(raw);
    if tokens.is_empty() {
        return Err("快捷键不能为空".to_string());
    }

    let mut mods = Modifiers::empty();
    let mut key_code: Option<Code> = None;

    for token in tokens {
        let lower = token.to_ascii_lowercase();
        if let Some(m) = parse_modifier_token(&lower) {
            mods |= m;
        } else if let Some(code) = parse_key_token(token) {
            if key_code.is_some() {
                return Err(format!("快捷键包含多个主键：{raw}"));
            }
            key_code = Some(code);
        } else {
            return Err(format!("不支持的快捷键按键：{token}"));
        }
    }

    let Some(code) = key_code else {
        return Err("快捷键缺少主键".to_string());
    };

    let mods_opt = if mods.is_empty() { None } else { Some(mods) };
    Ok(Shortcut::new(mods_opt, code))
}

/// Toggle visibility of all webview windows (1:1 parity with `src/main/globalShortcuts.ts`).
pub fn toggle_all_windows_visibility(app: &AppHandle) {
    let windows = app.webview_windows();
    if windows.is_empty() {
        return;
    }

    let state = app.state::<AppState>();
    let should_hide = match state.global_shortcut.lock() {
        Ok(guard) => !guard.all_windows_hidden,
        Err(_) => return,
    };

    if should_hide {
        let mut snapshot: HashMap<String, bool> = HashMap::with_capacity(windows.len());
        for (label, win) in &windows {
            let is_min = win.is_minimized().unwrap_or(false);
            snapshot.insert(label.clone(), is_min);
            let _ = win.set_skip_taskbar(true);
            let _ = win.hide();
        }
        if let Ok(mut guard) = state.global_shortcut.lock() {
            guard.minimized_snapshot = snapshot;
            guard.all_windows_hidden = true;
        }
    } else {
        let snapshot = if let Ok(mut guard) = state.global_shortcut.lock() {
            guard.all_windows_hidden = false;
            std::mem::take(&mut guard.minimized_snapshot)
        } else {
            HashMap::new()
        };

        // Prefer focusing the primary "main" window first if visible, otherwise first non-minimized.
        let mut focus_candidate: Option<String> = None;
        for (label, win) in &windows {
            let was_minimized = snapshot.get(label).copied().unwrap_or(false);
            let _ = win.set_skip_taskbar(false);
            let _ = win.show();
            if was_minimized {
                let _ = win.minimize();
            } else if focus_candidate.is_none() || label == "main" {
                focus_candidate = Some(label.clone());
            }
        }
        if let Some(target_label) = focus_candidate {
            if let Some(win) = windows.get(&target_label) {
                let _ = win.unminimize();
                let _ = win.set_focus();
            }
        }
    }
}

fn register_toggle_shortcut_on_os(app: &AppHandle, shortcut: Shortcut) -> Result<(), String> {
    app.global_shortcut()
        .on_shortcut(shortcut, move |app_handle, _shortcut, event| {
            if event.state() == ShortcutState::Pressed {
                toggle_all_windows_visibility(app_handle);
            }
        })
        .map_err(|e| e.to_string())
}

/// Register the default global toggle-visibility shortcut during `setup(...)`.
/// Never panics or aborts startup if the OS or another app already occupies the key.
pub fn register_default_global_shortcut(app: &AppHandle) {
    let state = app.state::<AppState>();
    let accel = match state.global_shortcut.lock() {
        Ok(guard) => guard.current_accelerator.clone(),
        Err(_) => return,
    };
    let shortcut = match parse_electron_accelerator(&accel) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("[global-shortcut] invalid default accelerator '{accel}': {err}");
            return;
        }
    };
    match register_toggle_shortcut_on_os(app, shortcut) {
        Ok(()) => {
            if let Ok(mut guard) = state.global_shortcut.lock() {
                guard.registered_shortcut = Some(shortcut);
            }
        }
        Err(err) => {
            eprintln!(
                "[global-shortcut] failed to register default shortcut '{accel}' (may be occupied by OS/another app): {err}"
            );
        }
    }
}

/// Cleanly unregister all registered global shortcuts on app exit.
pub fn unregister_all_global_shortcuts(app: &AppHandle) {
    let state = app.state::<AppState>();
    if let Ok(mut guard) = state.global_shortcut.lock() {
        guard.registered_shortcut = None;
    }
    let _ = app.global_shortcut().unregister_all();
}

// ---------- 5 Tauri Commands (1:1 with `src/main/globalShortcuts.ts`) ----------

#[tauri::command]
pub fn global_shortcut_get(state: State<'_, AppState>) -> String {
    state
        .global_shortcut
        .lock()
        .map(|g| g.current_accelerator.clone())
        .unwrap_or_default()
}

#[tauri::command]
pub fn global_shortcut_validate(
    app: AppHandle,
    state: State<'_, AppState>,
    accelerator: String,
) -> GlobalShortcutOpResp {
    let trimmed = accelerator.trim();
    if trimmed.is_empty() {
        return GlobalShortcutOpResp::err("快捷键不能为空");
    }
    let parsed = match parse_electron_accelerator(trimmed) {
        Ok(s) => s,
        Err(msg) => return GlobalShortcutOpResp::err(msg),
    };

    let already_ours = state
        .global_shortcut
        .lock()
        .map(|g| !g.suspended_for_recording && g.registered_shortcut == Some(parsed))
        .unwrap_or(false);
    if already_ours {
        return GlobalShortcutOpResp::ok();
    }

    let gs = app.global_shortcut();
    if gs.is_registered(parsed) {
        return GlobalShortcutOpResp::err("该快捷键不可用，可能被系统或其他程序占用");
    }

    match gs.register(parsed) {
        Ok(()) => {
            let _ = gs.unregister(parsed);
            GlobalShortcutOpResp::ok()
        }
        Err(_) => GlobalShortcutOpResp::err("该快捷键不可用，可能被系统或其他程序占用"),
    }
}

#[tauri::command]
pub fn global_shortcut_set(
    app: AppHandle,
    state: State<'_, AppState>,
    accelerator: String,
) -> GlobalShortcutOpResp {
    let trimmed = accelerator.trim();
    if trimmed.is_empty() {
        return GlobalShortcutOpResp::err("快捷键不能为空");
    }
    let next_shortcut = match parse_electron_accelerator(trimmed) {
        Ok(s) => s,
        Err(msg) => return GlobalShortcutOpResp::err(msg),
    };

    let (prev_accel, prev_registered, suspended) = match state.global_shortcut.lock() {
        Ok(g) => (
            g.current_accelerator.clone(),
            g.registered_shortcut,
            g.suspended_for_recording,
        ),
        Err(_) => return GlobalShortcutOpResp::err("内部状态锁异常"),
    };

    // If same parsed shortcut is already active, just update stored string and succeed.
    if !suspended && prev_registered == Some(next_shortcut) {
        if let Ok(mut g) = state.global_shortcut.lock() {
            g.current_accelerator = trimmed.to_string();
        }
        return GlobalShortcutOpResp::ok();
    }

    // If currently suspended (during recording), validate OS availability then persist string
    // without keeping it registered until resume.
    if suspended {
        let gs = app.global_shortcut();
        if !gs.is_registered(next_shortcut) {
            if gs.register(next_shortcut).is_err() {
                return GlobalShortcutOpResp::err("该快捷键不可用，可能被系统或其他程序占用");
            }
            let _ = gs.unregister(next_shortcut);
        }
        if let Ok(mut g) = state.global_shortcut.lock() {
            g.current_accelerator = trimmed.to_string();
        }
        return GlobalShortcutOpResp::ok();
    }

    let gs = app.global_shortcut();
    if let Some(prev_sc) = prev_registered {
        let _ = gs.unregister(prev_sc);
    }

    match register_toggle_shortcut_on_os(&app, next_shortcut) {
        Ok(()) => {
            if let Ok(mut g) = state.global_shortcut.lock() {
                g.current_accelerator = trimmed.to_string();
                g.registered_shortcut = Some(next_shortcut);
            }
            GlobalShortcutOpResp::ok()
        }
        Err(_) => {
            // Roll back to previous binding so global boss-key functionality is not lost.
            let mut restored = None;
            if let Some(prev_sc) = prev_registered {
                if register_toggle_shortcut_on_os(&app, prev_sc).is_ok() {
                    restored = Some(prev_sc);
                }
            } else if let Ok(prev_parsed) = parse_electron_accelerator(&prev_accel) {
                if register_toggle_shortcut_on_os(&app, prev_parsed).is_ok() {
                    restored = Some(prev_parsed);
                }
            }
            if let Ok(mut g) = state.global_shortcut.lock() {
                g.registered_shortcut = restored;
            }
            GlobalShortcutOpResp::err("该快捷键不可用，可能被系统或其他程序占用")
        }
    }
}

#[tauri::command]
pub fn global_shortcut_suspend(app: AppHandle, state: State<'_, AppState>) {
    let to_unregister = match state.global_shortcut.lock() {
        Ok(mut g) => {
            if g.suspended_for_recording {
                return;
            }
            g.suspended_for_recording = true;
            g.registered_shortcut.take()
        }
        Err(_) => return,
    };
    if let Some(sc) = to_unregister {
        let _ = app.global_shortcut().unregister(sc);
    }
}

#[tauri::command]
pub fn global_shortcut_resume(app: AppHandle, state: State<'_, AppState>) {
    let accel = match state.global_shortcut.lock() {
        Ok(mut g) => {
            if !g.suspended_for_recording {
                return;
            }
            g.suspended_for_recording = false;
            g.current_accelerator.clone()
        }
        Err(_) => return,
    };
    if let Ok(sc) = parse_electron_accelerator(&accel) {
        let _ = app.global_shortcut().unregister(sc);
        if register_toggle_shortcut_on_os(&app, sc).is_ok() {
            if let Ok(mut g) = state.global_shortcut.lock() {
                g.registered_shortcut = Some(sc);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_control_backquote_and_aliases() {
        let sc = parse_electron_accelerator("Control+`").expect("Control+`");
        assert_eq!(sc, Shortcut::new(Some(Modifiers::CONTROL), Code::Backquote));

        let sc_alias = parse_electron_accelerator("Ctrl+Backquote").expect("Ctrl+Backquote");
        assert_eq!(sc_alias, sc);

        let sc_tilde = parse_electron_accelerator("Control+~").expect("Control+~");
        assert_eq!(sc_tilde, sc);
    }

    #[test]
    fn parses_multi_modifier_and_special_keys() {
        let sc1 = parse_electron_accelerator("Ctrl+Shift+H").expect("Ctrl+Shift+H");
        assert_eq!(
            sc1,
            Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyH)
        );

        let expected_cmd_or_ctrl = if cfg!(target_os = "macos") {
            Modifiers::SUPER
        } else {
            Modifiers::CONTROL
        };
        let sc2 = parse_electron_accelerator("CommandOrControl+Alt+F12")
            .expect("CommandOrControl+Alt+F12");
        assert_eq!(
            sc2,
            Shortcut::new(Some(expected_cmd_or_ctrl | Modifiers::ALT), Code::F12)
        );

        let sc3 = parse_electron_accelerator("Alt+Space").expect("Alt+Space");
        assert_eq!(sc3, Shortcut::new(Some(Modifiers::ALT), Code::Space));

        let sc4 = parse_electron_accelerator("Control+Plus").expect("Control+Plus");
        assert_eq!(sc4, Shortcut::new(Some(Modifiers::CONTROL), Code::Equal));

        let sc5 = parse_electron_accelerator("Control++").expect("Control++");
        assert_eq!(sc5, Shortcut::new(Some(Modifiers::CONTROL), Code::Equal));

        let sc6 = parse_electron_accelerator("Option+ArrowUp").expect("Option+ArrowUp");
        assert_eq!(sc6, Shortcut::new(Some(Modifiers::ALT), Code::ArrowUp));

        let sc7 = parse_electron_accelerator("Cmd+Shift+0").expect("Cmd+Shift+0");
        assert_eq!(
            sc7,
            Shortcut::new(Some(Modifiers::SUPER | Modifiers::SHIFT), Code::Digit0)
        );

        let sc8 = parse_electron_accelerator("Control+Shift+Escape").expect("Escape");
        assert_eq!(
            sc8,
            Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::Escape)
        );
    }

    #[test]
    fn rejects_empty_modifier_only_and_unknown_accelerators() {
        assert!(parse_electron_accelerator("").is_err());
        assert!(parse_electron_accelerator("   ").is_err());
        assert!(parse_electron_accelerator("Control+Shift").is_err());
        assert!(parse_electron_accelerator("Control+UnknownKeyXYZ").is_err());
        assert!(parse_electron_accelerator("Control+A+B").is_err());
    }
}
