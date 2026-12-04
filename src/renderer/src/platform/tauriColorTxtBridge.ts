/**
 * Tauri 2 Runtime Bridge for ColorTxt (`window.colorTxt` adapter).
 *
 * When running inside Electron, `window.colorTxt` is already injected by
 * `src/preload/index.ts` and `"__TAURI_INTERNALS__" in window` is false, so
 * `initTauriColorTxtBridge()` returns immediately with zero runtime overhead.
 *
 * When running inside Tauri 2 WebView2, this module:
 *  1. Pre-fetches `app_get_paths` and any pending CLI open path so synchronous
 *     getters (`getUserDataPath`, `getDefaultEbookConvertOutputDir`,
 *     `getInitialWindowLoadIntent`, etc.) work identically to Electron preload.
 *  2. Maps all core TXT + EPUB reading, Rust document engine, SQLite metaStore,
 *     FS/stream/watch, dialog, font, local-media, shell, and window APIs 1:1
 *     to Tauri 2 commands & window APIs.
 *  3. Provides safe, non-crashing stubs for Electron-only non-MVP subsystems
 *     (AI assistant, Legado book sources, TTS, WebDAV, stealth reader, etc.).
 */

import type {
  ColorTxtApi,
  DirListTxtScanPayload,
  StreamChunkPayload,
  StreamEnd,
  StreamError,
  StreamStart,
} from "../../../preload";
import { EBOOK_CONVERT_DEFAULT_SUBDIR } from "@shared/ebookConvertPaths";
import { CHARACTER_PORTRAIT_DEFAULT_SUBDIR } from "@shared/characterPortraitPaths";
import {
  defaultAiDataCacheRoot,
  defaultBuiltinModelCacheRoot,
} from "@shared/aiDataPaths";
import { APP_DISPLAY_NAME } from "@shared/packageDerived";
import {
  READER_BACKGROUND_IMAGE_EXTS,
  READER_BACKGROUND_MAX_BYTES,
  READER_BACKGROUND_SUBDIR,
  type ReaderBackgroundDeleteResult,
  type ReaderBackgroundImportBytesPayload,
  type ReaderBackgroundImportResult,
  type ReaderBackgroundInstallFilePayload,
  type ReaderBackgroundInstallFileResult,
} from "@shared/readerBackground";
import {
  defaultAIConfig,
  defaultTxt2ImgConfig,
  type AIConfig,
} from "@shared/aiTypes";
import type { RawSystemFontFace } from "@shared/systemFontFace";
import type {
  ColorTxtOpenDialogOptions,
  ColorTxtOpenDialogResult,
  ColorTxtSaveDialogOptions,
  ColorTxtSaveDialogResult,
} from "@shared/colorTxtOpenSaveDialog";
import type {
  ColorTxtShowMessageBoxOptions,
  ColorTxtShowMessageBoxResult,
} from "@shared/colorTxtShowMessageBox";
import type {
  MetaStoreDeleteResult,
  MetaStoreGetAllResult,
  MetaStoreGetResult,
  MetaStorePreloadApi,
  MetaStoreSetResult,
  NativeEpubConvertRequest,
  NativeEpubConvertResult,
  RustDocCloseResult,
  RustDocFullTextRequest,
  RustDocFullTextResult,
  RustDocHighlightLinesRequest,
  RustDocHighlightSliceRequest,
  RustDocHighlightSliceResult,
  RustDocMapLineRequest,
  RustDocMapLineResult,
  RustDocOpenRequest,
  RustDocOpenResult,
  RustDocPhysicalSliceResult,
  RustDocPreloadApi,
  RustDocReformatRequest,
  RustDocReformatResult,
  RustDocSearchRequest,
  RustDocSearchResult,
  RustDocSliceRequest,
  RustDocSliceResult,
  RustDocStatusResult,
} from "@shared/rustDocIpc";
import type { BookSourceCheckConfig } from "@shared/bookSource/ipc";
import { appAlert } from "../services/appDialog";

export const TAURI_MVP_UNSUPPORTED_MESSAGE =
  "该功能暂仅在 Electron 完整版可用（Tauri 2 极速版当前聚焦本地 TXT/EPUB 阅读）";

export type TauriNativeDragDropEvent =
  | { type: "enter"; paths: string[]; x: number; y: number }
  | { type: "over"; x: number; y: number }
  | { type: "drop"; paths: string[]; x: number; y: number }
  | { type: "leave" };

type NormalizeIpcUnsub<T> = T extends (...args: infer A) => () => infer R
  ? R extends { send: unknown; invoke: unknown }
    ? (...args: A) => () => void
    : T
  : T extends (...args: never[]) => unknown
    ? T
    : T extends Record<string, unknown>
      ? { [K in keyof T]: NormalizeIpcUnsub<T[K]> }
      : T;

type TauriColorTxtApi = NormalizeIpcUnsub<ColorTxtApi>;

type AppPathsDto = {
  userData: string;
  home: string;
  appData: string;
  temp: string;
  documents: string;
  downloads: string;
  defaultEbookConvertDir: string;
  defaultUnpackedBooksDir: string;
  defaultPortraitCacheDir: string;
  platform: string;
  appVersion: string;
};

const dragDropListeners = new Set<(ev: TauriNativeDragDropEvent) => void>();

/**
 * Subscribe to Tauri 2 native window file drag-and-drop events (logical CSS coords).
 * No-op in Electron where standard HTML5 DataTransfer + `webUtils.getPathForFile` is used.
 */
export function onTauriDragDrop(
  cb: (ev: TauriNativeDragDropEvent) => void,
): () => void {
  dragDropListeners.add(cb);
  return () => {
    dragDropListeners.delete(cb);
  };
}

/** True when executing inside a Tauri 2 WebView. */
export function isTauriRuntime(): boolean {
  return (
    typeof window !== "undefined" &&
    "__TAURI_INTERNALS__" in window &&
    Boolean((window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__)
  );
}

function joinSubdir(basePath: string, segment: string): string {
  const base = basePath.replace(/[/\\]+$/, "");
  if (!base) return "";
  const sep = base.includes("\\") ? "\\" : "/";
  const cleanSeg = segment.replace(/^[/\\]+|[/\\]+$/g, "");
  return `${base}${sep}${cleanSeg}`;
}

function toErrorMessage(err: unknown): string {
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === "string" && err.trim()) return err;
  try {
    return JSON.stringify(err);
  } catch {
    return String(err);
  }
}

function clonePlain<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T;
}

function uint8ArrayToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const slice = bytes.subarray(i, Math.min(i + chunkSize, bytes.length));
    binary += String.fromCharCode(...slice);
  }
  return btoa(binary);
}

function pathToFileUrlLocal(filePath: string): string | null {
  const trimmed = filePath.trim();
  if (!trimmed) return null;
  const normalized = trimmed.replace(/\\/g, "/");
  // Encode path segments without breaking drive letter colons (e.g. C:) or slashes.
  const encoded = normalized
    .split("/")
    .map((seg, idx) =>
      idx === 0 && /^[a-zA-Z]:$/.test(seg) ? seg : encodeURIComponent(seg),
    )
    .join("/");
  if (/^[a-zA-Z]:\//.test(encoded)) {
    return `file:///${encoded}`;
  }
  if (encoded.startsWith("/")) {
    return `file://${encoded}`;
  }
  return `file:///${encoded}`;
}

function extractFileNameAndExt(rawPath: string): {
  stem: string;
  ext: string;
} {
  const clean = rawPath.replace(/\\/g, "/");
  const base = clean.slice(clean.lastIndexOf("/") + 1);
  const dot = base.lastIndexOf(".");
  if (dot <= 0) {
    return { stem: base || "background", ext: "" };
  }
  return {
    stem: base.slice(0, dot) || "background",
    ext: base.slice(dot).toLowerCase(),
  };
}

function normalizeImageExt(ext: string): string {
  const lower = ext.trim().toLowerCase();
  const withDot = lower.startsWith(".") ? lower : `.${lower}`;
  if (
    (READER_BACKGROUND_IMAGE_EXTS as readonly string[]).includes(withDot)
  ) {
    return withDot;
  }
  return ".png";
}

function generateUuid(): string {
  if (
    typeof crypto !== "undefined" &&
    typeof crypto.randomUUID === "function"
  ) {
    return crypto.randomUUID();
  }
  return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function makeDisabledAiConfig(): AIConfig {
  const cfg = structuredClone(defaultAIConfig);
  cfg.aiEnabled = false;
  cfg.embeddingEnabled = false;
  cfg.txt2img = {
    ...structuredClone(defaultTxt2ImgConfig),
    enabled: false,
  };
  return cfg;
}

const DEFAULT_BOOK_SOURCE_CHECK_CONFIG: BookSourceCheckConfig = {
  keyword: "我的",
  timeout: 30_000,
  concurrency: 4,
  checkSearch: true,
  checkDiscovery: false,
  checkInfo: true,
  checkCategory: true,
  checkContent: true,
};

let initPromise: Promise<void> | null = null;

/**
 * Initialize `window.colorTxt` adapter when running inside Tauri 2.
 * Must be awaited in `main.ts` before mounting Vue (`App.vue`).
 */
export function initTauriColorTxtBridge(): Promise<void> {
  if (!isTauriRuntime() || typeof window.colorTxt !== "undefined") {
    return Promise.resolve();
  }
  if (!initPromise) {
    initPromise = bootstrapTauriBridge();
  }
  return initPromise;
}

async function bootstrapTauriBridge(): Promise<void> {
  const [{ invoke }, { listen }, { getCurrentWindow }] = await Promise.all([
    import("@tauri-apps/api/core"),
    import("@tauri-apps/api/event"),
    import("@tauri-apps/api/window"),
  ]);

  const currentWin = getCurrentWindow();
  const isMainWindow = currentWin.label === "main";

  // Pre-fetch synchronous startup metadata before Vue mounts.
  const emptyPaths: AppPathsDto = {
    userData: "",
    home: "",
    appData: "",
    temp: "",
    documents: "",
    downloads: "",
    defaultEbookConvertDir: "",
    defaultUnpackedBooksDir: "",
    defaultPortraitCacheDir: "",
    platform: "win32",
    appVersion: "0.0.0",
  };

  const [paths, initialPendingOpenPath, initialFullscreen] = await Promise.all([
    invoke<AppPathsDto>("app_get_paths").catch(() => emptyPaths),
    invoke<string | null>("app_consume_pending_open_path").catch(() => null),
    currentWin.isFullscreen().catch(() => false),
  ]);

  let bufferedPendingOpenPath: string | null =
    typeof initialPendingOpenPath === "string" && initialPendingOpenPath.trim()
      ? initialPendingOpenPath.trim()
      : null;
  const hadInitialPendingOpenPath = bufferedPendingOpenPath !== null;

  // Synchronous listener sets backed by pre-registered Tauri event listeners.
  const streamStartCbs = new Set<(payload: StreamStart) => void>();
  const streamChunkCbs = new Set<(payload: StreamChunkPayload) => void>();
  const streamEndCbs = new Set<(payload: StreamEnd) => void>();
  const streamErrorCbs = new Set<(payload: StreamError) => void>();
  const diskChangedCbs = new Set<
    (payload: { path: string; mtimeMs: number }) => void
  >();
  const dirListScanCbs = new Set<(payload: DirListTxtScanPayload) => void>();
  const fullscreenChangedCbs = new Set<
    (payload: { isFullscreen: boolean }) => void
  >();
  const themeSyncCbs = new Set<(theme: string) => void>();
  const windowRequestCloseCbs = new Set<() => void>();

  const openTxtFromShellQueue: string[] = [];
  const openTxtFromShellCbs = new Set<(filePath: string) => void>();

  function flushOpenTxtFromShellQueue(): void {
    if (
      openTxtFromShellCbs.size === 0 ||
      openTxtFromShellQueue.length === 0
    ) {
      return;
    }
    const batch = openTxtFromShellQueue.splice(0, openTxtFromShellQueue.length);
    for (const filePath of batch) {
      for (const cb of openTxtFromShellCbs) cb(filePath);
    }
  }

  function dispatchOpenTxtFromShell(filePath: string): void {
    if (!filePath.trim()) return;
    openTxtFromShellQueue.push(filePath);
    flushOpenTxtFromShellQueue();
  }

  let lastKnownFullscreen = Boolean(initialFullscreen);
  function emitFullscreenChanged(isFullscreen: boolean): void {
    if (isFullscreen === lastKnownFullscreen) return;
    lastKnownFullscreen = isFullscreen;
    for (const cb of fullscreenChangedCbs) {
      cb({ isFullscreen });
    }
  }

  let allowImmediateClose = false;

  // Register all Tauri event listeners before Vue mounts to eliminate any race.
  await Promise.all([
    listen<StreamStart>("file:stream-start", (ev) => {
      for (const cb of streamStartCbs) cb(ev.payload);
    }),
    listen<StreamChunkPayload>("file:stream-chunk", (ev) => {
      for (const cb of streamChunkCbs) cb(ev.payload);
    }),
    listen<StreamEnd>("file:stream-end", (ev) => {
      for (const cb of streamEndCbs) cb(ev.payload);
    }),
    listen<StreamError>("file:stream-error", (ev) => {
      for (const cb of streamErrorCbs) cb(ev.payload);
    }),
    listen<{ path: string; mtimeMs: number }>("file:disk-changed", (ev) => {
      for (const cb of diskChangedCbs) cb(ev.payload);
    }),
    listen<DirListTxtScanPayload>("dir:listTxtFiles:scan", (ev) => {
      for (const cb of dirListScanCbs) cb(ev.payload);
    }),
    listen<string>("app:open-txt-path", (ev) => {
      if (typeof ev.payload === "string" && ev.payload.trim()) {
        dispatchOpenTxtFromShell(ev.payload.trim());
      }
    }),
    currentWin
      .onCloseRequested((event) => {
        if (allowImmediateClose || windowRequestCloseCbs.size === 0) {
          return;
        }
        event.preventDefault();
        for (const cb of windowRequestCloseCbs) {
          cb();
        }
      })
      .catch(() => {}),
    currentWin
      .onResized(() => {
        void currentWin
          .isFullscreen()
          .then((fs) => emitFullscreenChanged(Boolean(fs)))
          .catch(() => {});
      })
      .catch(() => {}),
    currentWin
      .onDragDropEvent((event) => {
        if (dragDropListeners.size === 0) return;
        const payload = event.payload;
        const dpr = window.devicePixelRatio || 1;
        if (payload.type === "enter") {
          const mapped: TauriNativeDragDropEvent = {
            type: "enter",
            paths: payload.paths,
            x: payload.position.x / dpr,
            y: payload.position.y / dpr,
          };
          for (const cb of dragDropListeners) cb(mapped);
        } else if (payload.type === "over") {
          const mapped: TauriNativeDragDropEvent = {
            type: "over",
            x: payload.position.x / dpr,
            y: payload.position.y / dpr,
          };
          for (const cb of dragDropListeners) cb(mapped);
        } else if (payload.type === "drop") {
          const mapped: TauriNativeDragDropEvent = {
            type: "drop",
            paths: payload.paths,
            x: payload.position.x / dpr,
            y: payload.position.y / dpr,
          };
          for (const cb of dragDropListeners) cb(mapped);
        } else if (payload.type === "leave") {
          const mapped: TauriNativeDragDropEvent = { type: "leave" };
          for (const cb of dragDropListeners) cb(mapped);
        }
      })
      .catch(() => {}),
  ]);

  const noopUnsub = (): (() => void) => () => {};
  const unsupportedError = () =>
    Promise.resolve({
      ok: false as const,
      error: TAURI_MVP_UNSUPPORTED_MESSAGE,
    });
  const unsupportedMessage = () =>
    Promise.resolve({
      ok: false as const,
      message: TAURI_MVP_UNSUPPORTED_MESSAGE,
    });

  const getReaderBackgroundDir = () =>
    paths.userData ? joinSubdir(paths.userData, READER_BACKGROUND_SUBDIR) : "";

  async function readBinaryAsArrayBuffer(
    filePath: string,
  ): Promise<ArrayBuffer> {
    const raw = await invoke<ArrayBuffer | Uint8Array | number[]>(
      "fs_read_binary",
      { path: filePath },
    );
    if (raw instanceof ArrayBuffer) {
      return raw;
    }
    if (raw instanceof Uint8Array) {
      return raw.buffer.slice(
        raw.byteOffset,
        raw.byteOffset + raw.byteLength,
      ) as ArrayBuffer;
    }
    if (Array.isArray(raw)) {
      return new Uint8Array(raw).buffer;
    }
    return new ArrayBuffer(0);
  }

  const rustDocApi: RustDocPreloadApi = {
    status: async () => {
      try {
        return await invoke<RustDocStatusResult>("doc_status");
      } catch (err) {
        return {
          available: false,
          epubAvailable: false,
          activeDocs: 0,
          error: toErrorMessage(err),
        };
      }
    },
    open: async (req: RustDocOpenRequest) => {
      try {
        return await invoke<RustDocOpenResult>("doc_open", {
          req: clonePlain(req),
        });
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
    getSlice: async (req: RustDocSliceRequest) => {
      try {
        return await invoke<RustDocSliceResult>("doc_get_slice", { req });
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
    getPhysicalSlice: async (req: RustDocSliceRequest) => {
      try {
        return await invoke<RustDocPhysicalSliceResult>(
          "doc_get_physical_slice",
          { req },
        );
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
    getFullText: async (req: RustDocFullTextRequest) => {
      try {
        return await invoke<RustDocFullTextResult>("doc_get_full_text", {
          req,
        });
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
    reformat: async (req: RustDocReformatRequest) => {
      try {
        return await invoke<RustDocReformatResult>("doc_reformat", {
          req: clonePlain(req),
        });
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
    search: async (req: RustDocSearchRequest) => {
      try {
        return await invoke<RustDocSearchResult>("doc_search", {
          req: clonePlain(req),
        });
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
    highlightSlice: async (req: RustDocHighlightSliceRequest) => {
      try {
        return await invoke<RustDocHighlightSliceResult>(
          "doc_highlight_slice",
          { req: clonePlain(req) },
        );
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
    highlightLines: async (req: RustDocHighlightLinesRequest) => {
      try {
        return await invoke<RustDocHighlightSliceResult>(
          "doc_highlight_lines",
          { req: clonePlain(req) },
        );
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
    mapLine: async (req: RustDocMapLineRequest) => {
      try {
        return await invoke<RustDocMapLineResult>("doc_map_line", { req });
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
    close: async (docId: number) => {
      try {
        return await invoke<RustDocCloseResult>("doc_close", { docId });
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
  };

  const metaStoreApi: MetaStorePreloadApi = {
    get: async (key: string) => {
      try {
        return await invoke<MetaStoreGetResult>("meta_store_get", { key });
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
    set: async (key: string, value: string) => {
      try {
        return await invoke<MetaStoreSetResult>("meta_store_set", {
          key,
          value,
        });
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
    getAll: async () => {
      try {
        return await invoke<MetaStoreGetAllResult>("meta_store_get_all");
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
    delete: async (key: string) => {
      try {
        return await invoke<MetaStoreDeleteResult>("meta_store_delete", {
          key,
        });
      } catch (err) {
        return { ok: false, error: toErrorMessage(err) };
      }
    },
  };

  const api = {
    showOpenDialog: async (options: ColorTxtOpenDialogOptions) => {
      const props = options?.properties ?? [];
      const isDirOnly =
        props.includes("openDirectory") && !props.includes("openFile");
      return invoke<ColorTxtOpenDialogResult>(
        isDirOnly ? "dialog_open_dir" : "dialog_open_files",
        { options },
      );
    },
    showSaveDialog: (options: ColorTxtSaveDialogOptions) =>
      invoke<ColorTxtSaveDialogResult>("dialog_save_file", { options }),
    showMessageBox: (options: ColorTxtShowMessageBoxOptions) =>
      invoke<ColorTxtShowMessageBoxResult>("dialog_message_box", { options }),
    alert: (message: string) =>
      invoke<ColorTxtShowMessageBoxResult>("dialog_message_box", {
        options: {
          type: "info",
          title: APP_DISPLAY_NAME,
          message,
          buttons: ["确定"],
          defaultId: 0,
          noLink: true,
        } satisfies ColorTxtShowMessageBoxOptions,
      }).then(() => {}),
    confirm: (message: string) =>
      invoke<ColorTxtShowMessageBoxResult>("dialog_message_box", {
        options: {
          type: "question",
          title: APP_DISPLAY_NAME,
          message,
          buttons: ["取消", "确定"],
          defaultId: 1,
          cancelId: 0,
          noLink: true,
        } satisfies ColorTxtShowMessageBoxOptions,
      }).then((r) => r.response === 1),

    // --- Voice Read (Electron-only stub) ---
    voiceReadEdgeTts: () => unsupportedError(),
    voiceReadSynthesize: () => unsupportedError(),
    voiceReadCancelSynthesis: async () => ({ ok: true as const }),
    voiceReadListVoices: () => unsupportedError(),
    voiceReadHealthCheck: () => unsupportedError(),
    voiceReadAttributeSpeakers: () => unsupportedError(),

    // --- Directory & FS ---
    listTxtFilesInDirectory: (dirPath: string) =>
      invoke<{
        dirPath: string;
        files: Array<{ name: string; path: string; size: number }>;
      }>("fs_list_books_in_dir", { dirPath }),
    onDirListTxtScan: (cb: (payload: DirListTxtScanPayload) => void) => {
      dirListScanCbs.add(cb);
      return () => {
        dirListScanCbs.delete(cb);
      };
    },
    stat: (filePath: string) =>
      invoke<{
        size: number;
        mtimeMs: number;
        isFile: boolean;
        isDirectory: boolean;
      }>("fs_stat", { path: filePath }),
    getPath: async (name: string) => {
      switch (name) {
        case "userData":
          return paths.userData || null;
        case "home":
          return paths.home || null;
        case "appData":
          return paths.appData || null;
        case "temp":
          return paths.temp || null;
        case "documents":
          return paths.documents || null;
        case "downloads":
          return paths.downloads || null;
        default:
          return null;
      }
    },
    getUserDataPath: () => paths.userData,
    getDefaultEbookConvertOutputDir: () =>
      paths.defaultEbookConvertDir ||
      joinSubdir(paths.userData, EBOOK_CONVERT_DEFAULT_SUBDIR),
    getDefaultCharacterPortraitCacheDir: () =>
      paths.defaultPortraitCacheDir ||
      joinSubdir(paths.userData, CHARACTER_PORTRAIT_DEFAULT_SUBDIR),
    getDefaultAiDataCacheDir: () =>
      paths.userData ? defaultAiDataCacheRoot(paths.userData) : "",
    getDefaultBuiltinModelCacheDir: () =>
      paths.userData ? defaultBuiltinModelCacheRoot(paths.userData) : "",

    // --- Secrets (Electron-only stub) ---
    secrets: {
      isEncryptionAvailable: async () => ({
        ok: true as const,
        available: false,
        backend: "unavailable" as const,
      }),
      getDeprecated: () => unsupportedError(),
      getVoiceReadProfileKeys: async () => ({ ok: true as const, keys: "" }),
      setVoiceReadProfileKeys: async () => ({ ok: true as const }),
      setVoiceReadSecrets: () => unsupportedError(),
      getWebDavPassword: async () => ({ ok: true as const, password: "" }),
      setWebDavPassword: async () => ({ ok: true as const }),
      getTranslationProviderKeys: async () => ({ ok: true as const, keys: "" }),
      setTranslationSecrets: () => unsupportedError(),
    },

    // --- WebDAV (Electron-only stub) ---
    webdav: {
      test: () => unsupportedError(),
      ensureLayout: () => unsupportedError(),
      list: () => unsupportedError(),
      getText: () => unsupportedError(),
      getToFile: () => unsupportedError(),
      putText: () => unsupportedError(),
      putFile: () => unsupportedError(),
      mkdir: () => unsupportedError(),
      delete: () => unsupportedError(),
      onTransferProgress: noopUnsub,
      abortTransfer: () => unsupportedError(),
    },

    // --- Local media & FS read/write ---
    pathToFileUrl: async (filePath: string) => pathToFileUrlLocal(filePath),
    pathToReadableLocalUrl: (filePath: string) =>
      invoke<string | null>("local_media_register", { filePath }).catch(
        () => null,
      ),
    readFileAsArrayBuffer: readBinaryAsArrayBuffer,
    writeUtf8File: async (filePath: string, utf8: string) => {
      const res = await invoke<{ ok: true } | { ok: false; message: string }>(
        "fs_write_text",
        { path: filePath, content: utf8, encoding: "utf8" },
      );
      if (!res.ok) throw new Error(res.message);
      return { ok: true as const };
    },
    readWholeTextFile: (filePath: string) =>
      invoke<
        | { ok: true; text: string; encoding: string }
        | { ok: false; message: string }
      >("fs_read_text", {
        path: filePath,
        locale:
          typeof navigator !== "undefined" && navigator.language
            ? navigator.language
            : undefined,
      }),
    writeTextFile: (filePath: string, content: string, encoding: string) =>
      invoke<{ ok: true } | { ok: false; message: string }>("fs_write_text", {
        path: filePath,
        content,
        encoding,
      }),
    writeBinaryFile: async (filePath: string, base64: string) => {
      const res = await invoke<{ ok: true } | { ok: false; message: string }>(
        "fs_write_binary",
        { path: filePath, base64 },
      );
      if (!res.ok) throw new Error(res.message);
      return { ok: true as const };
    },
    emptyDir: (dirPath: string) =>
      invoke<{ ok: true }>("fs_empty_dir", { path: dirPath }),
    removePath: (targetPath: string) =>
      invoke<{ ok: true }>("fs_delete", { path: targetPath }),
    mkdir: (dirPath: string) =>
      invoke<{ ok: true }>("fs_mkdir", { path: dirPath }),
    listFilesRecursive: (dirPath: string) =>
      invoke<{ ok: true; files: string[] }>("fs_list_files_recursive", {
        path: dirPath,
      }),
    renamePath: (fromPath: string, toPath: string) =>
      invoke<
        | { ok: true; path: string; size: number }
        | { ok: false; message: string; code?: string }
      >("fs_rename", { fromPath, toPath }),

    // --- Character Portrait (Electron-only stub) ---
    characterPortrait: {
      migrateCacheRoot: () => unsupportedError(),
      copyFileTo: () => unsupportedError(),
    },

    // --- Reader Background (implemented directly over Tauri FS commands) ---
    readerBackground: {
      importFromPath: async (
        sourcePath: string,
      ): Promise<ReaderBackgroundImportResult> => {
        try {
          const bgDir = getReaderBackgroundDir();
          if (!bgDir) return { ok: false, error: "无法定位用户数据目录" };
          const buf = await readBinaryAsArrayBuffer(sourcePath);
          if (buf.byteLength > READER_BACKGROUND_MAX_BYTES) {
            return { ok: false, error: "背景图体积超过 12 MB 上限" };
          }
          const { stem, ext } = extractFileNameAndExt(sourcePath);
          const safeExt = normalizeImageExt(ext);
          const id = generateUuid();
          const fileName = `${id}${safeExt}`;
          await invoke("fs_mkdir", { path: bgDir });
          const dest = joinSubdir(bgDir, fileName);
          const res = await invoke<
            { ok: true } | { ok: false; message: string }
          >("fs_write_binary", {
            path: dest,
            base64: uint8ArrayToBase64(new Uint8Array(buf)),
          });
          if (!res.ok) return { ok: false, error: res.message };
          return { ok: true, id, name: stem, fileName };
        } catch (err) {
          return { ok: false, error: toErrorMessage(err) };
        }
      },
      importFromBytes: async (
        payload: ReaderBackgroundImportBytesPayload,
      ): Promise<ReaderBackgroundImportResult> => {
        try {
          const bgDir = getReaderBackgroundDir();
          if (!bgDir) return { ok: false, error: "无法定位用户数据目录" };
          const bytes =
            payload.bytes instanceof Uint8Array
              ? payload.bytes
              : new Uint8Array(payload.bytes);
          if (bytes.byteLength > READER_BACKGROUND_MAX_BYTES) {
            return { ok: false, error: "背景图体积超过 12 MB 上限" };
          }
          const safeExt = normalizeImageExt(payload.ext);
          const id = generateUuid();
          const fileName = `${id}${safeExt}`;
          await invoke("fs_mkdir", { path: bgDir });
          const dest = joinSubdir(bgDir, fileName);
          const res = await invoke<
            { ok: true } | { ok: false; message: string }
          >("fs_write_binary", {
            path: dest,
            base64: uint8ArrayToBase64(bytes),
          });
          if (!res.ok) return { ok: false, error: res.message };
          return {
            ok: true,
            id,
            name: payload.name?.trim() || "background",
            fileName,
          };
        } catch (err) {
          return { ok: false, error: toErrorMessage(err) };
        }
      },
      installFile: async (
        payload: ReaderBackgroundInstallFilePayload,
      ): Promise<ReaderBackgroundInstallFileResult> => {
        try {
          const bgDir = getReaderBackgroundDir();
          if (!bgDir) return { ok: false, error: "无法定位用户数据目录" };
          const safeName = payload.fileName.replace(/[/\\]/g, "");
          if (!safeName || safeName.includes("..")) {
            return { ok: false, error: "非法文件名" };
          }
          await invoke("fs_mkdir", { path: bgDir });
          const dest = joinSubdir(bgDir, safeName);
          const exists = await invoke<boolean>("fs_exists", { path: dest });
          if (exists) {
            return {
              ok: true,
              id: payload.id,
              fileName: safeName,
              existed: true,
            };
          }
          const bytes =
            payload.bytes instanceof Uint8Array
              ? payload.bytes
              : new Uint8Array(payload.bytes);
          if (bytes.byteLength > READER_BACKGROUND_MAX_BYTES) {
            return { ok: false, error: "背景图体积超过 12 MB 上限" };
          }
          const res = await invoke<
            { ok: true } | { ok: false; message: string }
          >("fs_write_binary", {
            path: dest,
            base64: uint8ArrayToBase64(bytes),
          });
          if (!res.ok) return { ok: false, error: res.message };
          return {
            ok: true,
            id: payload.id,
            fileName: safeName,
            existed: false,
          };
        } catch (err) {
          return { ok: false, error: toErrorMessage(err) };
        }
      },
      deleteFile: async (
        fileName: string,
      ): Promise<ReaderBackgroundDeleteResult> => {
        try {
          const bgDir = getReaderBackgroundDir();
          if (!bgDir) return { ok: false, error: "无法定位用户数据目录" };
          const safeName = fileName.replace(/[/\\]/g, "");
          if (!safeName || safeName.includes("..")) {
            return { ok: false, error: "非法文件名" };
          }
          await invoke("fs_delete", { path: joinSubdir(bgDir, safeName) });
          return { ok: true };
        } catch (err) {
          return { ok: false, error: toErrorMessage(err) };
        }
      },
    },

    // --- Eyedropper & Stealth Reader (Electron-only stubs) ---
    eyedropperPick: async () => null,
    stealthReaderEnter: () => unsupportedMessage(),
    stealthReaderGetPayload: async () => null,
    stealthReaderUpdatePayload: () => unsupportedMessage(),
    stealthReaderGetPendingPayload: async () => null,
    stealthReaderOwnerChapterNav: () => {},
    stealthReaderChapterNavSettled: () => {},
    stealthReaderExit: () => {},
    stealthReaderPopupMenu: () => {},
    stealthReaderSetNavShortcuts: () => {},
    openStealthSettingsWindow: async () => {},
    closeStealthSettingsWindow: async () => {},
    stealthReaderGetBounds: async () => null,
    stealthReaderGetCursorScreenPoint: () => ({ x: 0, y: 0 }),
    stealthReaderSetBounds: () => {},
    stealthReaderSetPosition: () => {},
    stealthReaderSetMinSize: () => {},
    stealthReaderSetHoverCursor: () => {},
    stealthReaderBlur: () => {},
    stealthReaderRefreshTransparency: () => {},
    stealthReaderPrepareEyedropper: async () => {},
    stealthReaderRestoreEyedropper: async () => {},
    onStealthReaderCommand: noopUnsub,
    onStealthReaderMenuOpen: noopUnsub,
    onStealthOwnerProgress: noopUnsub,
    onStealthOwnerChapterNav: noopUnsub,
    eyedropperOnInit: noopUnsub,
    eyedropperReady: () => {},
    eyedropperSubmit: () => {},
    eyedropperCancel: () => {},
    eyedropperCopy: () => {},
    eyedropperSample: () => {},
    eyedropperOnCopied: noopUnsub,
    eyedropperToggleFormat: () => {},
    eyedropperOnFormat: noopUnsub,
    eyedropperOnPointer: noopUnsub,
    eyedropperHover: () => {},
    eyedropperOnInactive: noopUnsub,

    // --- Streaming & File Watcher ---
    streamFile: (
      filePath: string,
      options?: { sessionFilePath?: string },
    ) => {
      void invoke<number>("fs_stream_file", {
        filePath,
        sessionFilePath: options?.sessionFilePath,
        locale:
          typeof navigator !== "undefined" && navigator.language
            ? navigator.language
            : undefined,
      }).catch((err) => {
        const payload: StreamError = {
          requestId: -1,
          filePath,
          sessionFilePath: options?.sessionFilePath,
          message: toErrorMessage(err),
        };
        for (const cb of streamErrorCbs) cb(payload);
      });
    },
    watchCurrentFile: (filePath: string | null) =>
      invoke<void>("fs_watch_current_file", { filePath }).catch(() => {}),
    onCurrentFileDiskChanged: (
      cb: (payload: { path: string; mtimeMs: number }) => void,
    ) => {
      diskChangedCbs.add(cb);
      return () => {
        diskChangedCbs.delete(cb);
      };
    },

    // --- Window & Theme ---
    setWindowTitle: (title: string) => {
      void currentWin.setTitle(title).catch(() => {});
    },
    setFullscreen: async (value: boolean) => {
      try {
        await currentWin.setFullscreen(value);
        const actual = await currentWin.isFullscreen().catch(() => value);
        emitFullscreenChanged(Boolean(actual));
        return Boolean(actual);
      } catch {
        return lastKnownFullscreen;
      }
    },
    getWindowContentBounds: async () => {
      try {
        const [pos, size, scale] = await Promise.all([
          currentWin.innerPosition(),
          currentWin.innerSize(),
          currentWin.scaleFactor(),
        ]);
        const s = scale > 0 ? scale : 1;
        return {
          x: Math.round(pos.x / s),
          y: Math.round(pos.y / s),
          width: Math.round(size.width / s),
          height: Math.round(size.height / s),
        };
      } catch {
        return null;
      }
    },
    shouldRestoreSession: async () =>
      isMainWindow && !hadInitialPendingOpenPath,
    getInitialWindowLoadIntent: () => ({
      shouldRestoreSession: isMainWindow && !hadInitialPendingOpenPath,
      hasPendingOpenTxt: hadInitialPendingOpenPath,
      isFindBookWindow: false,
    }),
    consumePendingOpenTxtPath: async () => {
      if (bufferedPendingOpenPath !== null) {
        const out = bufferedPendingOpenPath;
        bufferedPendingOpenPath = null;
        return out;
      }
      return invoke<string | null>("app_consume_pending_open_path").catch(
        () => null,
      );
    },
    onOpenTxtFromShell: (cb: (filePath: string) => void) => {
      openTxtFromShellCbs.add(cb);
      flushOpenTxtFromShellQueue();
      return () => {
        openTxtFromShellCbs.delete(cb);
      };
    },
    setNativeTheme: (theme: string) => {
      const tauriTheme =
        theme === "vs-dark" || theme === "dark"
          ? "dark"
          : theme === "vs" || theme === "light"
            ? "light"
            : null;
      void currentWin.setTheme(tauriTheme).catch(() => {});
    },
    /** WebView2 HTML5 drag-drop lacks File.path; native Tauri onDragDropEvent is used instead. */
    getPathForFile: (_file: File) => "",

    // --- Fonts & Text Convert ---
    listSystemFonts: (opts?: { force?: boolean }) =>
      invoke<RawSystemFontFace[]>("system_list_fonts", {
        force: opts?.force === true,
      }).catch(() => []),
    registerFontFilePaths: (fontPaths: string[]) =>
      invoke<Record<string, string>>("local_media_register_batch", {
        paths: fontPaths,
      }).catch(() => ({})),
    getTerminalDefaultFontFace: async () => null,
    convertTextOpenCc: async (text: string, _config: string) => text,

    // --- Shell & Multi-window ---
    openExternal: (url: string) =>
      invoke<void>("shell_open_external", { url }).catch(() => {}),
    showItemInFolder: (filePath: string) =>
      invoke<void>("shell_show_in_folder", { path: filePath }).catch(() => {}),
    openPath: (dirPath: string) =>
      invoke<{ ok: true } | { ok: false; error: string }>("shell_open_path", {
        path: dirPath,
      }).catch((err) => ({ ok: false as const, error: toErrorMessage(err) })),
    openNewWindow: () => {
      void invoke<void>("window_new", {}).catch(() => {});
    },
    openFindBookWindow: () => {
      void appAlert(TAURI_MVP_UNSUPPORTED_MESSAGE, "Tauri 2 极速版");
    },
    openNewFindBookWindow: () => {
      void appAlert(TAURI_MVP_UNSUPPORTED_MESSAGE, "Tauri 2 极速版");
    },
    createFindBookDesktopShortcut: () => unsupportedError(),
    supportsFindBookDesktopShortcut: false,
    onFindBookActivateTab: noopUnsub,
    focusOrOpenMainWindow: async () => {
      try {
        await currentWin.setFocus();
      } catch {
        /* ignore */
      }
    },
    openFileInMainWindow: async (filePath: string) => {
      dispatchOpenTxtFromShell(filePath);
    },
    openFileInNewWindow: (filePath: string) => {
      void invoke<void>("window_new", { openFilePath: filePath }).catch(
        () => {},
      );
    },
    toggleDevTools: async () => {},

    // --- Global Shortcuts (backed by src-tauri/src/shortcuts.rs via tauri-plugin-global-shortcut) ---
    getGlobalShortcut: async () =>
      invoke<string>("global_shortcut_get").catch(() => "Control+`"),
    validateGlobalShortcut: async (accelerator: string) =>
      invoke<{ ok: boolean; message?: string }>("global_shortcut_validate", {
        accelerator,
      }).catch((err) => ({ ok: false, message: toErrorMessage(err) })),
    setGlobalShortcut: async (accelerator: string) =>
      invoke<{ ok: boolean; message?: string }>("global_shortcut_set", {
        accelerator,
      }).catch((err) => ({ ok: false, message: toErrorMessage(err) })),
    suspendGlobalShortcutsForRecording: async () => {
      await invoke<void>("global_shortcut_suspend").catch(() => {});
    },
    resumeGlobalShortcutsAfterRecording: async () => {
      await invoke<void>("global_shortcut_resume").catch(() => {});
    },

    // --- Lifecycle & Events ---
    quitApp: () => {
      allowImmediateClose = true;
      void invoke<void>("app_quit").catch(() => {
        void currentWin.destroy().catch(() => {});
      });
    },
    onWindowRequestClose: (cb: () => void) => {
      windowRequestCloseCbs.add(cb);
      return () => {
        windowRequestCloseCbs.delete(cb);
      };
    },
    proceedCloseWindow: () => {
      allowImmediateClose = true;
      void currentWin.destroy().catch(() => {
        void currentWin.close().catch(() => {
          void invoke<void>("app_quit").catch(() => {});
        });
      });
    },
    onStreamStart: (cb: (payload: StreamStart) => void) => {
      streamStartCbs.add(cb);
      return () => {
        streamStartCbs.delete(cb);
      };
    },
    onStreamChunk: (cb: (payload: StreamChunkPayload) => void) => {
      streamChunkCbs.add(cb);
      return () => {
        streamChunkCbs.delete(cb);
      };
    },
    onStreamEnd: (cb: (payload: StreamEnd) => void) => {
      streamEndCbs.add(cb);
      return () => {
        streamEndCbs.delete(cb);
      };
    },
    onStreamError: (cb: (payload: StreamError) => void) => {
      streamErrorCbs.add(cb);
      return () => {
        streamErrorCbs.delete(cb);
      };
    },
    onFullscreenChanged: (
      cb: (payload: { isFullscreen: boolean }) => void,
    ) => {
      fullscreenChangedCbs.add(cb);
      return () => {
        fullscreenChangedCbs.delete(cb);
      };
    },
    onThemeSync: (cb: (theme: string) => void) => {
      themeSyncCbs.add(cb);
      return () => {
        themeSyncCbs.delete(cb);
      };
    },
    isPackaged: async () => !import.meta.env.DEV,
    isWindowsPortable: async () => false,

    // --- Updater (Electron-only stub) ---
    checkForUpdates: async () => ({ skipped: true as const }),
    downloadUpdate: async () => ({ skipped: true as const }),
    quitAndInstall: async () => false,
    onUpdaterUpdateAvailable: noopUnsub,
    onUpdaterUpdateNotAvailable: noopUnsub,
    onUpdaterError: noopUnsub,
    onUpdaterDownloadProgress: noopUnsub,
    onUpdaterUpdateDownloaded: noopUnsub,

    // --- AI Assistant (Electron-only stub; aiEnabled=false hides AI/Portrait tabs cleanly) ---
    ai: {
      configGet: async () => makeDisabledAiConfig(),
      configSet: () => unsupportedError(),
      embed: async () => [],
      embedAbort: async () => ({ ok: true as const }),
      indexHasBook: async () => false,
      indexDeleteBook: async () => ({ ok: false }),
      indexDeleteAll: async () => ({ ok: false }),
      segmentDeleteBook: async () => ({ ok: false }),
      segmentRebuildBook: () => unsupportedError(),
      wordcloudRun: () => unsupportedError(),
      wordcloudAbort: async () => ({ ok: true as const }),
      indexReplaceChunks: async () => ({
        ok: false,
        error: TAURI_MVP_UNSUPPORTED_MESSAGE,
      }),
      indexSearch: async () => ({ error: TAURI_MVP_UNSUPPORTED_MESSAGE }),
      chatStart: () => unsupportedError(),
      agentStart: () => unsupportedError(),
      chatAbort: async () => ({ ok: true as const }),
      textFormatCleanup: () => unsupportedError(),
      textFormatAbort: async () => ({ ok: true as const }),
      modelsList: () => unsupportedError(),
      txt2imgInvoke: () => unsupportedError(),
      testChat: () => unsupportedError(),
      testEmbedding: () => unsupportedError(),
      embeddingProbeDimension: () => unsupportedError(),
      migrateDataCacheRoot: () => unsupportedError(),
      migrateBuiltinModelCacheRoot: () => unsupportedError(),
      openAiDataCacheDir: async () => {},
      openBuiltinModelCacheDir: async () => {},
      embeddingBuiltinList: async () => ({ ok: true as const, models: [] }),
      embeddingBuiltinStatus: async () => ({
        ok: true as const,
        loadedModelId: null,
        loaded: false,
      }),
      embeddingBuiltinIsCached: async () => ({
        ok: true as const,
        cached: false,
      }),
      embeddingBuiltinLoad: () => unsupportedError(),
      embeddingBuiltinClearCache: () => unsupportedError(),
      onEmbeddingLoadProgress: noopUnsub,
      onEmbeddingRetryStatus: noopUnsub,
      threadList: async () => [],
      threadCreate: async () => "",
      threadRename: async () => {},
      threadDelete: async () => {},
      threadDeleteAll: async () => {},
      threadDeleteEmptyForBook: async () => {},
      messageList: async () => [],
      messageAppend: async () => "",
      messageUpdateToolContent: async () => false,
      exportSave: () => unsupportedError(),
      portraitExtract: async () => ({ error: TAURI_MVP_UNSUPPORTED_MESSAGE }),
      portraitGoldenQuotes: async () => ({
        error: TAURI_MVP_UNSUPPORTED_MESSAGE,
      }),
      portraitTranslateSdPrompt: async () => ({
        error: TAURI_MVP_UNSUPPORTED_MESSAGE,
      }),
      portraitInferBookStyle: async () => ({
        error: TAURI_MVP_UNSUPPORTED_MESSAGE,
      }),
      portraitRetrieveAbort: async () => ({ ok: false as const }),
      portraitRetrieveSessionDispose: async () => ({ ok: false as const }),
      portraitTxt2ImgToPath: () => unsupportedError(),
      portraitTxt2ImgToPathAbort: async () => ({ ok: true as const }),
      onChatChunk: noopUnsub,
      onChatDone: noopUnsub,
      onChatError: noopUnsub,
      onAgentEvent: noopUnsub,
      onTextFormatProgress: noopUnsub,
    },
    onChapterPlainRequest: noopUnsub,
    replyChapterPlainText: () => {},

    // --- Legado Book Source (Electron-only stub) ---
    bookSourceList: async () => [],
    bookSourceGet: async () => null,
    bookSourceSave: () => unsupportedMessage(),
    bookSourceDelete: async () => ({ ok: false }),
    bookSourceToggle: async () => ({ ok: false }),
    bookSourceImportPreview: async () => [],
    bookSourceImportCommit: async () => ({ ok: false, added: 0, updated: 0 }),
    bookSourceFetchUrl: () => unsupportedMessage(),
    bookSourceFetchUrlAbort: async () => ({ ok: false }),
    bookSourceReadFile: () => unsupportedMessage(),
    bookSourceSearch: async () => ({ searchId: "" }),
    bookSourceSearchCancel: async () => {},
    bookSourceSearchLoadMore: async () => ({ ok: false }),
    onBookSourceSearchEvent: noopUnsub,
    bookSourceDownload: async () => ({ downloadId: "" }),
    bookSourceDownloadCancel: async () => {},
    onBookSourceDownloadEvent: noopUnsub,
    bookSourceGetLoginInfo: async () => ({}),
    bookSourceSetLoginInfo: async () => ({ ok: false }),
    bookSourceGetLoginUi: async () => ({
      rows: [],
      message: TAURI_MVP_UNSUPPORTED_MESSAGE,
    }),
    bookSourceBrowserLogin: () => unsupportedMessage(),
    bookSourceLogin: () => unsupportedMessage(),
    bookSourcePayAction: () => unsupportedMessage(),
    bookSourceGetLoginHeader: async () => "",
    bookSourceRemoveLoginHeader: async () => ({ ok: false }),
    bookSourceClearCookie: () => unsupportedMessage(),
    bookSourceReorder: async () => ({ ok: false }),
    bookSourceApplyCustomOrders: async () => ({ ok: false }),
    bookSourceExploreKinds: async () => ({
      kinds: [],
      message: TAURI_MVP_UNSUPPORTED_MESSAGE,
    }),
    bookSourceExploreBooks: async () => ({
      items: [],
      message: TAURI_MVP_UNSUPPORTED_MESSAGE,
    }),
    bookSourceExploreClearKindsCache: async () => ({ ok: false }),
    bookSourceGetBookInfo: async () => ({
      message: TAURI_MVP_UNSUPPORTED_MESSAGE,
    }),
    bookSourceResolveCoverDisplay: async () => ({
      message: TAURI_MVP_UNSUPPORTED_MESSAGE,
    }),
    bookSourceGetChapterList: async () => ({
      message: TAURI_MVP_UNSUPPORTED_MESSAGE,
    }),
    bookSourceGetChapterContent: async () => ({
      message: TAURI_MVP_UNSUPPORTED_MESSAGE,
    }),
    bookSourceChapterCacheStatus: async () => ({ cachedUrls: [] }),
    bookSourceSaveChapterCache: () => unsupportedMessage(),
    bookSourceClearChapterCache: () => unsupportedMessage(),
    bookSourceClearAllChapterCache: () => unsupportedMessage(),
    bookSourceGetSourceVariable: async () => "",
    bookSourceSetSourceVariable: async () => ({ ok: false }),
    bookSourceGetBookVariable: async () => "",
    bookSourceSetBookVariable: async () => ({ ok: false }),
    onBookSourceCaptchaRequest: noopUnsub,
    onBookSourceCaptchaDismiss: noopUnsub,
    onBookSourceToast: noopUnsub,
    bookSourceCaptchaReply: async () => ({ ok: false }),
    bookSourceCheckStart: () => unsupportedMessage(),
    bookSourceCheckCancel: async () => ({ ok: false }),
    bookSourceCheckGetConfig: async () => ({
      ...DEFAULT_BOOK_SOURCE_CHECK_CONFIG,
    }),
    bookSourceCheckSetConfig: async (
      patch: Partial<BookSourceCheckConfig>,
    ) => ({
      ...DEFAULT_BOOK_SOURCE_CHECK_CONFIG,
      ...patch,
    }),
    bookSourceSetHttpProxy: async () => ({ ok: false }),
    bookSourceGetHttpProxy: async () => null,
    bookSourceTestHttpProxy: () => unsupportedMessage(),
    onBookSourceCheckEvent: noopUnsub,

    // --- Sync Cache Dir Getters ---
    getDefaultBookSourceDownloadDir: () =>
      paths.userData ? joinSubdir(paths.userData, "DownloadedBooks") : "",
    getDefaultBookSourceChapterCacheDir: () =>
      paths.userData ? joinSubdir(paths.userData, "book_cache") : "",
    getDefaultDictionariesDir: () =>
      paths.userData ? joinSubdir(paths.userData, "dictionaries") : "",

    // --- Dictionary & Translation (Electron-only stubs) ---
    dictionaryLookup: () => unsupportedMessage(),
    dictionaryImport: () => unsupportedMessage(),
    dictionaryRemove: () => unsupportedMessage(),
    translate: () => unsupportedMessage(),

    // --- Core Rust Engines & SQLite MetaStore ---
    rustDoc: rustDocApi,
    convertEpubNative: async (req: NativeEpubConvertRequest) => {
      try {
        return await invoke<NativeEpubConvertResult>("epub_convert_native", {
          req: clonePlain(req),
        });
      } catch (err) {
        return {
          ok: false,
          error: toErrorMessage(err),
          fallbackRecommended: true,
        };
      }
    },
    metaStore: metaStoreApi,
  } satisfies TauriColorTxtApi;

  window.colorTxt = api as unknown as ColorTxtApi;
  window.__COLORTXT_PRELOAD__ = true;
}
