# Phase 3 Architecture Plan: Tauri 2 Migration & Rust Core Reuse

This document describes how ColorTxt's Phase 1–2 Rust refactor (`rust/colortxt-core` and `rust/colortxt-epub`) is intentionally structured for zero-rewrite reuse in a future **Tauri 2** desktop shell, and maps every remaining Electron main-process subsystem to its Tauri 2 migration path.

---

## 1. Layered Architecture (Why Zero Rewrite Works)

```
┌──────────────────────────────────────────────────────────────────────┐
│                   Vue 3 + TypeScript + Monaco UI                     │
│  Calls abstract bridge (Electron: window.colorTxt / Tauri: invoke)   │
└──────────────┬───────────────────────────────────────┬───────────────┘
               │ Phase 1-2 (Electron)                  │ Phase 3 (Tauri 2)
               ▼                                       ▼
┌──────────────────────────────┐        ┌──────────────────────────────┐
│  Electron Main + Preload     │        │  src-tauri (Tauri 2 Rust)    │
│  - src/main/nativeCore.ts    │        │  - #[tauri::command]         │
│  - src/main/rustDocIpc.ts    │        │  - tauri::State<AppState>    │
│  - rust/colortxt-native      │        │  (Direct Rust crate calls,   │
│    (thin napi-rs wrapper)    │        │   no Node-API/IPC JSON copy) │
└──────────────┬───────────────┘        └──────────────┬───────────────┘
               │                                       │
               └──────────────────┬────────────────────┘
                                  ▼
         ┌─────────────────────────────────────────────────┐
         │      PURE RUST CRATES (Zero Node/Electron)      │
         │  - rust/colortxt-core  (encoding, doc, search,  │
         │                         highlight, reformat)    │
         │  - rust/colortxt-epub  (EPUB 2/3 -> Markdown)   │
         └─────────────────────────────────────────────────┘
```

Both `colortxt-core` and `colortxt-epub` have **zero dependency** on `napi`, Node.js, or Electron. In Phase 3, `src-tauri/Cargo.toml` simply adds path dependencies:

```toml
[dependencies]
colortxt-core = { path = "../rust/colortxt-core" }
colortxt-epub = { path = "../rust/colortxt-epub" }
tauri = { version = "2", features = ["protocol-asset"] }
serde = { version = "1", features = ["derive"] }
rusqlite = { version = "0.32", features = ["bundled"] }
```

---

## 2. Direct Mapping: Electron IPC → Tauri 2 `#[tauri::command]`

Every channel defined in `src/shared/rustDocIpc.ts` maps 1:1 to a Tauri 2 command sharing the exact same TypeScript request/response contracts.

| Electron IPC Channel (`src/shared/rustDocIpc.ts`) | Preload API (`window.colorTxt.*`) | Rust Core Function | Tauri 2 Command (`#[tauri::command]`) |
| --- | --- | --- | --- |
| `doc:status` | `rustDoc.status()` | `DocumentStore::active_count()` | `doc_status(state: State<'_, AppState>)` |
| `doc:open` | `rustDoc.open(req)` | `DocumentStore::open_file(...)` | `async fn doc_open(window: Window, state: State<'_, AppState>, req: DocOpenReq)` |
| `doc:getSlice` | `rustDoc.getSlice(req)` | `DocumentStore::get_display_slice(...)` | `fn doc_get_slice(state: State<'_, AppState>, req: DocSliceReq)` |
| `doc:getPhysicalSlice` | `rustDoc.getPhysicalSlice(req)` | `DocumentStore::get_physical_slice(...)` | `fn doc_get_physical_slice(state: State<'_, AppState>, req: DocSliceReq)` |
| `doc:getFullText` | `rustDoc.getFullText(req)` | `DocumentStore::get_full_text(...)` | `async fn doc_get_full_text(state: State<'_, AppState>, req: DocFullTextReq)` |
| `doc:reformat` | `rustDoc.reformat(req)` | `DocumentStore::reformat_document(...)` | `async fn doc_reformat(state: State<'_, AppState>, req: DocReformatReq)` |
| `doc:search` | `rustDoc.search(req)` | `DocumentStore::search(...)` | `async fn doc_search(state: State<'_, AppState>, req: DocSearchReq)` |
| `doc:highlightSlice` | `rustDoc.highlightSlice(req)` | `DocumentStore::highlight_slice(...)` | `fn doc_highlight_slice(state: State<'_, AppState>, req: DocHighlightSliceReq)` |
| `doc:mapLine` | `rustDoc.mapLine(req)` | `DocumentStore::map_line(...)` | `fn doc_map_line(state: State<'_, AppState>, req: DocMapLineReq)` |
| `doc:close` | `rustDoc.close(docId)` | `DocumentStore::close_document(doc_id)` | `fn doc_close(state: State<'_, AppState>, doc_id: u64)` |
| `epub:convertNative` | `convertEpubNative(req)` | `colortxt_epub::convert_epub_file_to_markdown(...)` | `async fn epub_convert_native(req: NativeEpubConvertReq)` |
| `metaStore:get` / `set` / `getAll` / `delete` | `metaStore.*` | `rusqlite` (`colortxt-ui-meta.db`, WAL) | `meta_store_get` / `set` / `get_all` / `delete` |

### Lifecycle & Memory Safety Parity
In Electron (`src/main/rustDocIpc.ts`), each `WebContents` tracks its owned `docId` set and releases all documents on `destroyed` and `did-start-navigation`. In Tauri 2, mirror this identically by tracking `HashMap<String /* window_label */, HashSet<u64>>` in `AppState` and hooking `WindowEvent::Destroyed` inside `.on_window_event(...)` to close all documents belonging to that window.

### Frontend Bridge Abstraction
Create a thin adapter (`src/renderer/src/platform/bridge.ts`) in Phase 3:
- When `window.__TAURI_INTERNALS__` is present, route `rustDoc.*`, `convertEpubNative`, and `metaStore.*` through `@tauri-apps/api/core`'s `invoke(...)`.
- When running under Electron, pass through to `window.colorTxt.*`.
- Because `src/shared/rustDocIpc.ts` uses pure JSON-serializable DTOs and UTF-16 offsets, zero Vue components or stores need to change.

---

## 3. Migration Matrix for Remaining Electron Main Subsystems

Below is the inventory of all remaining subsystems in `src/main/` and the recommended Phase 3 Tauri 2 transition strategy.

### Tier A — Built-in Tauri 2 Plugins / Pure Rust Replacements (Straightforward)

| Electron Module | Current Implementation | Phase 3 Tauri 2 Replacement | Notes |
| --- | --- | --- | --- |
| `src/main/detectTextEncoding.ts` | Rust `colortxt-core::encoding` (with `jschardet`/`iconv-lite` fallback) | Direct `colortxt-core::encoding` | Already pure Rust in Phase 1. |
| `src/main/metaStoreSqlite.ts` | `better-sqlite3` (`colortxt-ui-meta.db`, WAL) | `rusqlite` (or `tauri-plugin-sql`) opening the exact same SQLite schema | 100% file-compatible with existing user data. |
| `src/main/ipcHandlers.ts` (FS/dialogs/shell/watch) | `node:fs`, `dialog`, `shell`, `fs.watch` | `tauri-plugin-dialog`, `tauri-plugin-fs`, `tauri-plugin-opener`, `notify` crate | Keep path validation & atomic writes in Rust commands. |
| `src/main/colortxtLocalProtocol.ts` | `protocol.handle("colortxt-local", ...)` | `tauri::Builder::register_uri_scheme_protocol("colortxt-local", ...)` | Same UUID-to-path registry and range-stream support. |
| `src/main/secretStorage.ts` | Electron `safeStorage` | `keyring` crate (Windows Credential Manager / macOS Keychain / Linux Secret Service) | Migrate encrypted secrets on first launch. |
| `src/main/globalShortcuts.ts` | Electron `globalShortcut` | `tauri-plugin-global-shortcut` | Supports suspend/resume during shortcut recording. |
| `src/main/updater.ts` | `electron-updater` | `tauri-plugin-updater` | Signed GitHub Releases artifacts. |
| `src/main/webdav/` | Node HTTP WebDAV client | Rust `reqwest` + `quick-xml` WebDAV client | Smaller footprint, streaming uploads/downloads with progress events via `Channel`. |
| `src/main/voiceRead/` & `voiceReadEdgeTts.ts` | `ws` + HTTP TTS providers | `tokio-tungstenite` (Edge TTS WebSocket) + `reqwest` | Pure async Rust; keep DRM token logic in a shared Rust module. |
| `src/main/translation/` | HTTP translation providers | `reqwest` async commands | Reuses `keyring` secrets. |
| `src/main/windowFactory.ts`, `windowBounds.ts`, `windowCloseGuard.ts`, `launchTxtHandlers.ts` | `BrowserWindow`, `second-instance`, macOS `open-file` | `tauri::WebviewWindowBuilder`, `tauri-plugin-single-instance`, `tauri-plugin-window-state` | Preserve multi-window & Find-Book window launch flags (`--find-book`). |

### Tier B — Native C++/OS Bridges (Moderate Effort, Pure Rust Crates Available)

| Electron Module | Current Implementation | Phase 3 Tauri 2 Replacement | Notes |
| --- | --- | --- | --- |
| `src/main/textConvertOpenCc.ts` | `opencc` native C++ addon + JSON dicts | `opencc-rs` / `ferrocc` (or pure Rust trie converter loading the same OpenCC `.json`/`.ocd2` dictionaries) | Eliminates `electron-rebuild` completely. |
| `src/main/systemFontFaces.ts` & `terminalFont.ts` | `font-list` + OS scripts | `font-kit` / `fontdb` crate (+ Windows registry read via `winreg` for terminal font) | Faster and avoids spawning PowerShell/subprocesses. |
| `src/main/dictionary/` | `mdict-js` + `@caitun/speex` WASM | Rust MDict parser (`mdict` / custom LZO+zlib reader) + Speex decoder or keep WASM in webview | SQLite index cache stays compatible. |
| `src/main/eyedropper.ts` | Fullscreen transparent `BrowserWindow` + `desktopCapturer` | `screenshots` / `xcap` crate + frameless transparent Tauri overlay window | Capture frame natively in Rust and pass via custom protocol. |
| `src/main/stealthReader.ts`, `stealthSettingsWindow.ts`, `macNsCursor.ts` | Transparent always-on-top `BrowserWindow` + `koffi` AppKit `NSCursor` | Tauri transparent `WebviewWindow` + `objc2-app-kit` (macOS only, behind `#[cfg(target_os = "macos")]`) | Replaces `koffi` FFI with compile-time-checked `objc2`. |

### Tier C — Heavy JS/ML Runtimes (Recommended Phased Transition)

| Electron Module | Current Implementation | Phase 3 Strategy | Rationale |
| --- | --- | --- | --- |
| `src/main/bookSource/` (Legado book source engine) | `better-sqlite3`, `cheerio`, `jsonpath-plus`, `xpath`, `tough-cookie`, `legadoJavaShims`, `backstageWebView`, JS rule evaluation | **Option 1 (Fastest Phase 3 launch):** Package a lightweight embedded JS engine via **`rquickjs` (QuickJS)** or **`boa_engine`** in Rust for `@js:` rules + `scraper`/`sxd-xpath`/`serde_json_path`/`reqwest`+`cookie_store` for HTML/JSON/XPath rules + hidden Tauri `WebviewWindow` for `backstageWebView` & browser login.<br>**Option 2 (Zero-risk interim):** Run the existing Node-based Legado engine as a Tauri **sidecar** (`tauri-plugin-shell`) until QuickJS shims reach 100% Legado parity. | Legado sources execute arbitrary community JS snippets (`java.ajax`, `java.aesDecode`, Rhino/JS quirks). Sidecar-first lets Tauri 2 ship early without regressing community book sources, then progressively port rules to `rquickjs`. |
| `src/main/ai/` (RAG, embeddings, jieba, agent chat) | `better-sqlite3` + `sqlite-vec`, `@node-rs/jieba`, `@huggingface/transformers` (`onnxruntime-node`), OpenAI-compatible HTTP SSE | **Pure Rust stack:**<br>- Chat/Agent/SSE: `reqwest` + `eventsource-stream`<br>- Tokenizer & word segmentation: `jieba-rs` (same crate underlying `@node-rs/jieba`!)<br>- Vector DB: `rusqlite` + `sqlite-vec` static/dynamic extension (same `vector.sqlite` format!)<br>- Built-in local embeddings: `ort` (Rust ONNX Runtime bindings) + `tokenizers` crate (HuggingFace's own Rust tokenizer!) | Ironically, `@node-rs/jieba`, `sqlite-vec`, and `onnxruntime-node` are *already* native/Rust libraries wrapped for Node. Moving to Tauri 2 removes the Node binding overhead and shrinks installer size significantly. |

---

## 4. Recommended Phase 3 Rollout Sequence

1. **Step 3.1 — Bridge Interface Freeze**: Extract `window.colorTxt` calls behind a single `PlatformBridge` interface in `src/renderer/src/platform/`. Keep Electron as the default backend.
2. **Step 3.2 — Tauri 2 Core Reader MVP**: Stand up `src-tauri/` wired directly to `colortxt-core`, `colortxt-epub`, `rusqlite` (`colortxt-ui-meta.db`), `colortxt-local://`, dialogs, and file watcher. Validate 20+ MB TXT & EPUB reading on Windows/macOS/Linux.
3. **Step 3.3 — Tier A & B Parity**: Port system fonts (`fontdb`), OpenCC, WebDAV, Edge TTS, secrets (`keyring`), stealth window, and eyedropper to Rust crates.
4. **Step 3.4 — AI & Legado BookSource**: Port AI RAG to `rusqlite` + `sqlite-vec` + `jieba-rs` + `ort`; ship Legado via sidecar or `rquickjs` + hidden `WebviewWindow` once compatibility tests pass.
5. **Step 3.5 — Packaging Cutover**: Replace `electron-builder` + `prune-pack-deps.mjs` with `tauri build` (NSIS/MSI on Windows, DMG on macOS, AppImage/DEB on Linux), reducing cold-start memory and installer size dramatically.
