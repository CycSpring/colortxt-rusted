<h1>
  <p align="center">
    <img src="./resources/icon.png" width="32"> ColorTxt Rusted <span style="color: orange">Rust Core</span> × <span style="color: orange">Dual-Shell</span>
  </p>
</h1>

<p align="center">
  <a href="./README.md">简体中文</a> ｜ <strong>English</strong>
</p>

<p align="center">
  <img alt="Upstream" src="https://img.shields.io/badge/Upstream-ssnangua%2FColorTxt_v3.8.14-brightgreen">
  <img alt="License" src="https://img.shields.io/badge/License-MPL--2.0-blue">
  <img alt="Rust" src="https://img.shields.io/badge/Core-Rust_(napi--rs_%2B_Tauri_2)-orange">
  <img alt="PC" src="https://img.shields.io/badge/PC-Windows%EF%BD%9CmacOS%EF%BD%9CLinux-purple">
</p>

<p align="center">
  <strong>A high-performance Rust-accelerated fork of <a href="https://github.com/ssnangua/ColorTxt">ColorTxt (彩读)</a> focused on eliminating UI jank on huge TXT &amp; EPUB novels.</strong><br />
  One zero-dependency pure Rust core powering both the <strong>Electron 35 Full Edition</strong> and a lightweight <strong>Tauri 2 Fast Reader MVP</strong>.
</p>

<p align="center">
  <img src="./images/章节列表.jpg" width="600">
</p>

---

## Upstream Attribution & License

> [!IMPORTANT]
> This project is derived from **[ssnangua/ColorTxt](https://github.com/ssnangua/ColorTxt)** (upstream `v3.8.14`) and remains licensed under the **[Mozilla Public License 2.0 (MPL-2.0)](./LICENSE)**.
> Huge credit to the original author [@ssnangua](https://github.com/ssnangua) for creating ColorTxt's thoughtful novel-reading UI, syntax coloring, annotations, AI assistant, TTS, dictionary, and Legado book-source ecosystem. This repository focuses on **Rust core acceleration, windowed Monaco rendering, UI jank elimination, and a dual-shell Tauri 2 architecture**.

---

## Key Optimizations

Opening 20+ MB Chinese novels (300k+ lines) or large EPUBs previously suffered from slow loads, sluggish chapter jumps, multi-second stalls when toggling custom highlight words or "Advanced Wrapping Strategy", and high memory usage. We addressed these in three architectural phases:

### 1. Pure Rust Document & Search Core (`rust/colortxt-core`)
Zero Node.js / Electron dependencies — shared verbatim by both Electron (`napi-rs`) and Tauri 2:
- **Fast Encoding & Decoding**: Replaces JS `jschardet` + `iconv-lite` with `chardetng` + `encoding_rs` while preserving Chinese GB18030/UTF-8 heuristics.
- **Single-Pass In-Memory `DocumentStore`**: Reads disk, decodes, splits physical lines, applies formatting (blank-line compression, full-width lead indent, non-`@js:` replace rules), and extracts chapters in one Rust pass. Only one copy stays in Rust memory, eliminating multi-copy JS string arrays and heavy IPC transfers.
- **Parallel Full-Text Search**: Multi-core `rayon` + `memchr` / `regex` search off the UI thread with exact UTF-16 offset parity.
- **Aho-Corasick Custom Highlighter**: `LeftmostLongest` single-pass scanning with exact tie-breaking (longer phrase first, then smaller color index), eliminating multi-second Monarch full-document retokenization when editing highlight terms.

### 2. Pure Rust Native EPUB 2/3 Converter (`rust/colortxt-epub`)
- Uses `zip` + `roxmltree` (fast XHTML path) / `scraper` (lenient HTML fallback) + `encoding_rs` off the renderer thread to emit ColorTxt-compatible Markdown and extract images.
- Preserves `nav.xhtml` / `toc.ncx` TOC anchors, compacted footnote links, and image assets with transparent fallback to `parseEpub.ts`.

### 3. Renderer Windowed Monaco & UI Jank Fixes (`src/renderer/`)
- **800-Line Sliding Window**: Large TXT files (>1,500 lines) only feed an 800-line window into read-only Monaco, seamlessly auto-sliding near edges while accurately mapping global line numbers for chapters, progress, bookmarks, annotations, and search jumps. Edit mode transitions smoothly to full text.
- **Eliminated Control & Sidebar Stutters**:
  - Removed 3× redundant synchronous DOM rewraps and 2× redundant `layout()`/`render()` calls when toggling "Advanced Wrapping Strategy";
  - Fixed 48-frame rAF polling loops on sidebar collapse/tab switch and synchronous layout thrash in `onDidLayoutChange` / `window.resize`;
  - Made typography/wrap `updateOptions` calls idempotent, switched chapter/line lookups to $O(\log N)$ binary search, hoisted per-line `new RegExp` out of the JS search loop, and debounced `localStorage` writes with async **SQLite (WAL)** mirroring.

### 4. Dual-Shell Architecture: Electron 35 Full + Tauri 2 Fast Reader MVP (`src-tauri/`)
- Reuses `rust/colortxt-core`, `rust/colortxt-epub`, and the Vue 3 UI without breaking any Electron workflow.
- The Tauri 2 MVP delivers native TXT/EPUB reading (`rusqlite` WAL, `fontdb` system fonts, `colortxt-local` image protocol, WebView2 drag-and-drop) in a single 47.5 MiB executable, with safe notices for Electron-only extensions. See [docs/phase3-tauri2-plan.md](./docs/phase3-tauri2-plan.md) for the full Phase 3 roadmap.

---

## Verified Benchmarks

Measured on Windows x64 against a real **21.6 MB Chinese TXT novel (387,621 lines, 7.87M chars, 2,101 chapters)** and a **200-chapter Chinese EPUB** using [`scripts/bench-colortxt.mjs`](./scripts/bench-colortxt.mjs) (**20/20 behavioral equivalence checks passed**):

| Workload | Before (JS / Renderer Main Thread) | After (Rust Native + Windowed) | Improvement |
|---|---:|---:|---|
| Encoding detect (64KB UTF-8 / GB18030) | 0.66 ms / 11.99 ms | **0.20 ms / 6.01 ms** | **3.3× / 2.0×** |
| Open 21.6 MB TXT (decode + format + 2,101 chaps + slice) | 247.46 ms (+ 387k-line Monaco load) | **32.73 ms** (async, 800-line window) | **7.6×, 0 ms UI block** |
| Format toggle (compress blanks + lead indent) | 160.01 ms (+ 199k-line reset) | **35.32 ms** (in-memory Rust) | **4.5×** |
| Clean process peak memory (JS Heap / RSS) | 128.7–144.8 MB / 309–331 MB | **17.7 MB / 120.3 MB** | **-86% heap / -62% RSS** |
| Active chapter lookup (10k scroll probes) | 16.85 ms (linear) | **0.73 ms** (binary search) | **23.1×** |
| Full-text search (56 hits / full-miss scan) | 26.45 ms / 37.45 ms (sync freeze) | **4.86 ms / 9.47 ms** (async `rayon`) | **5.4× / 4.0×, non-blocking** |
| Custom highlight scan (50 terms) | 65.90 ms window (**~7,080 ms** full retokenize) | **1.24 ms** (800-line slice **0.51 ms**) | **53×–5,700×** |
| 200-chapter Chinese EPUB → Markdown + images | 66.81 ms (renderer JS) | **13.28 ms** (native Rust) | **5.0×** |

Reproduce on your own book:
```bash
node scripts/bench-colortxt.mjs --book "/path/to/your-novel.txt" --mode both
```

### Dual-Shell Footprint Comparison (Windows x64)

| Artifact | Electron 35 + Rust Full | Tauri 2 Fast Reader MVP | Reduction |
|---|---:|---:|---:|
| Unpacked / Installed size | 449.04 MiB (`win-unpacked`) | **47.51 MiB** (single exe) | **-89.4% (9.5× smaller)** |
| Portable single `.exe` | 131.75 MiB (self-extracting) | **47.51 MiB** (instant start) | **-63.9% (2.8× smaller)** |
| NSIS Installer `.exe` | 132.15 MiB | **35.40 MiB** | **-73.2% (3.7× smaller)** |

---

## Choosing a Build (Releases)

Check **[Releases](https://github.com/CycSpring/colortxt-rusted/releases)** for both editions:
- **Electron 35 + Rust Full Edition**: Best daily driver if you want every original ColorTxt feature (Legado book sources, AI assistant, TTS, offline dictionaries, WebDAV, stealth window, all ebook formats) plus the full Rust acceleration and 800-line windowed reader.
- **Tauri 2 Fast Reader MVP (`target-tauri`)**: Best if you primarily read local **TXT / EPUB** books and want a 47 MiB standalone binary with lower startup latency and memory footprint.

---

## Building from Source

### Prerequisites
- **Node.js** `>= 20`
- **Rust toolchain** (`rustc` / `cargo`; MSVC Build Tools on Windows)
- **WebView2 Runtime** on Windows (pre-installed on Windows 10/11)

```bash
# 1. Install JS dependencies & build the Rust N-API addon
npm install
npm run build:rust

# 2. Run or package the Electron 35 + Rust Full Edition
npm run dev
npm run build

# 3. Run or package the Tauri 2 Fast Reader MVP
npm run dev:tauri
npm run build:tauri

# 4. Verify tests & typecheck
npm run typecheck
npm test
cargo test --manifest-path rust/Cargo.toml --workspace --release
cd src-tauri && cargo test --release
```

For full feature documentation and screenshots, see [README.md](./README.md), [IMAGES.md](./IMAGES.md), and [DOCS.md](./DOCS.md).
