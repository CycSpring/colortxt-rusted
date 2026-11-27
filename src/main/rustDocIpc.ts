import { app, ipcMain, type WebContents } from "electron";
import { mkdir } from "node:fs/promises";
import path from "node:path";
import { performance } from "node:perf_hooks";
import {
  NATIVE_EPUB_IPC,
  RUST_DOC_IPC,
  type NativeEpubConvertRequest,
  type NativeEpubConvertResult,
  type RustDocCloseResult,
  type RustDocFormatOptions,
  type RustDocFullTextRequest,
  type RustDocFullTextResult,
  type RustDocHighlightSliceResult,
  type RustDocHighlightSpan,
  type RustDocHighlightTerm,
  type RustDocMapLineRequest,
  type RustDocMapLineResult,
  type RustDocOpenRequest,
  type RustDocOpenResult,
  type RustDocPhysicalSliceResult,
  type RustDocReformatRequest,
  type RustDocReformatResult,
  type RustDocSearchRequest,
  type RustDocSearchResult,
  type RustDocSliceRequest,
  type RustDocSliceResult,
  type RustDocStatusResult,
} from "@shared/rustDocIpc";
import {
  getNativeCore,
  getNativeCoreLoadError,
  normalizeNativeFormatOptions,
  type NativeDocumentFormatOptions,
  type NativeHighlightLineSpans,
} from "./nativeCore";

const docIdsBySenderId = new Map<number, Set<number>>();
const hookedSenders = new WeakSet<WebContents>();

function releaseDocsForSender(senderId: number): void {
  const ids = docIdsBySenderId.get(senderId);
  if (!ids || ids.size === 0) {
    docIdsBySenderId.delete(senderId);
    return;
  }
  docIdsBySenderId.delete(senderId);
  const native = getNativeCore();
  if (!native) return;
  for (const docId of ids) {
    try {
      native.closeDocument(docId);
    } catch {
      // ignore cleanup errors
    }
  }
}

function trackDocForSender(sender: WebContents, docId: number): void {
  const senderId = sender.id;
  let set = docIdsBySenderId.get(senderId);
  if (!set) {
    set = new Set<number>();
    docIdsBySenderId.set(senderId, set);
  }
  set.add(docId);

  if (!hookedSenders.has(sender)) {
    hookedSenders.add(sender);
    sender.once("destroyed", () => {
      releaseDocsForSender(senderId);
    });
    sender.on("render-process-gone", () => {
      releaseDocsForSender(senderId);
    });
    sender.on(
      "did-start-navigation",
      (_event, _url, isInPlace, isMainFrame) => {
        if (isMainFrame && !isInPlace) {
          releaseDocsForSender(senderId);
        }
      },
    );
  }
}

function untrackDoc(docId: number): void {
  for (const [senderId, set] of docIdsBySenderId) {
    if (set.delete(docId) && set.size === 0) {
      docIdsBySenderId.delete(senderId);
    }
  }
}

/** Releases all open Rust documents across all windows (call during app shutdown). */
export function closeAllRustDocs(): void {
  const native = getNativeCore();
  const allIds = new Set<number>();
  for (const set of docIdsBySenderId.values()) {
    for (const id of set) allIds.add(id);
  }
  docIdsBySenderId.clear();
  if (!native) return;
  for (const docId of allIds) {
    try {
      native.closeDocument(docId);
    } catch {
      // ignore
    }
  }
}

function toPositiveInt(v: unknown): number | null {
  if (typeof v !== "number" || !Number.isFinite(v)) return null;
  const n = Math.floor(v);
  return n >= 1 ? n : null;
}

function toNonNegativeInt(v: unknown, fallback = 0): number {
  if (typeof v !== "number" || !Number.isFinite(v)) return fallback;
  return Math.max(0, Math.floor(v));
}

function normalizeFormatOptions(
  opts?: RustDocFormatOptions | null,
): NativeDocumentFormatOptions {
  return normalizeNativeFormatOptions(opts, app.getLocale());
}

function flattenHighlightLines(
  grouped: NativeHighlightLineSpans[],
): RustDocHighlightSpan[] {
  const out: RustDocHighlightSpan[] = [];
  for (const row of grouped) {
    if (!row || !Array.isArray(row.spans)) continue;
    const lineNumber = row.lineNumber;
    for (const s of row.spans) {
      out.push({
        lineNumber,
        startColumn: s.startColumn,
        endColumn: s.endColumn,
        colorIndex: s.colorIndex,
      });
    }
  }
  return out;
}

function countLines(text: string): number {
  if (text.length === 0) return 0;
  let count = 1;
  for (let i = 0; i < text.length; i++) {
    if (text.charCodeAt(i) === 10) count += 1;
  }
  return count;
}

function normalizeHighlightTerms(raw: unknown): RustDocHighlightTerm[] {
  if (!Array.isArray(raw)) return [];
  const out: RustDocHighlightTerm[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const o = item as Record<string, unknown>;
    if (typeof o.phrase !== "string" || o.phrase.length === 0) continue;
    if (typeof o.colorIndex !== "number" || !Number.isFinite(o.colorIndex)) {
      continue;
    }
    out.push({
      phrase: o.phrase,
      colorIndex: Math.floor(o.colorIndex),
    });
  }
  return out;
}

export function registerRustDocIpcHandlers(): void {
  ipcMain.removeHandler(RUST_DOC_IPC.status);
  ipcMain.handle(RUST_DOC_IPC.status, async (): Promise<RustDocStatusResult> => {
    const native = getNativeCore();
    if (!native) {
      return {
        available: false,
        epubAvailable: false,
        activeDocs: 0,
        error: getNativeCoreLoadError() ?? "native addon unavailable",
      };
    }
    try {
      const st = native.getDocStoreStatus();
      return {
        available: true,
        epubAvailable:
          Boolean(st.epubSupported) &&
          typeof native.convertEpubToMarkdownNative === "function",
        activeDocs: st.openDocCount,
        version: st.nativeVersion,
      };
    } catch (err) {
      return {
        available: false,
        epubAvailable: false,
        activeDocs: 0,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  });

  ipcMain.removeHandler(RUST_DOC_IPC.open);
  ipcMain.handle(
    RUST_DOC_IPC.open,
    async (evt, rawReq: unknown): Promise<RustDocOpenResult> => {
      const native = getNativeCore();
      if (!native) {
        return {
          ok: false,
          error: getNativeCoreLoadError() ?? "native addon unavailable",
        };
      }
      if (!rawReq || typeof rawReq !== "object") {
        return { ok: false, error: "invalid doc:open request" };
      }
      const req = rawReq as RustDocOpenRequest;
      const nativeOpts = normalizeFormatOptions(req.options);
      try {
        const res =
          typeof req.sourceText === "string"
            ? await native.openDocumentFromText(req.sourceText, nativeOpts)
            : await native.openDocument(
                path.resolve(String(req.filePath ?? "").trim()),
                nativeOpts,
              );
        if (evt.sender.isDestroyed()) {
          try {
            native.closeDocument(res.docId);
          } catch {
            // ignore
          }
          return { ok: false, error: "sender destroyed during doc:open" };
        }
        trackDocForSender(evt.sender, res.docId);
        return {
          ok: true,
          docId: res.docId,
          encoding: res.encoding,
          totalBytes: res.totalBytes,
          physicalLineCount: res.physicalLineCount,
          displayLineCount: res.displayLineCount,
          totalCharCount: res.totalCharCount,
          chapters: res.chapters,
          hasJsReplaceRules: res.hasJsReplaceRules,
          skippedJsRuleIds: res.skippedJsRuleIds,
        };
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        console.warn("[rustDocIpc] doc:open failed:", message);
        return {
          ok: false,
          error: message,
        };
      }
    },
  );

  ipcMain.removeHandler(RUST_DOC_IPC.getSlice);
  ipcMain.handle(
    RUST_DOC_IPC.getSlice,
    async (_evt, rawReq: unknown): Promise<RustDocSliceResult> => {
      const native = getNativeCore();
      if (!native) {
        return {
          ok: false,
          error: getNativeCoreLoadError() ?? "native addon unavailable",
        };
      }
      if (!rawReq || typeof rawReq !== "object") {
        return { ok: false, error: "invalid doc:getSlice request" };
      }
      const req = rawReq as RustDocSliceRequest;
      const docId = toPositiveInt(req.docId);
      const startLine = toPositiveInt(req.startLine) ?? 1;
      const lineCount = toNonNegativeInt(req.lineCount, 0);
      if (docId == null) {
        return { ok: false, error: "invalid docId" };
      }
      try {
        const res = native.getDisplaySlice(docId, startLine, lineCount);
        return {
          ok: true,
          startLine: res.startLine,
          lines: res.lines,
          physicalLines: res.physicalLines,
          totalDisplayLines: res.totalLines,
          totalPhysicalLines: res.totalPhysicalLines ?? res.totalLines,
        };
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        console.warn("[rustDocIpc] doc:getSlice failed:", message);
        return {
          ok: false,
          error: message,
        };
      }
    },
  );

  ipcMain.removeHandler(RUST_DOC_IPC.getPhysicalSlice);
  ipcMain.handle(
    RUST_DOC_IPC.getPhysicalSlice,
    async (_evt, rawReq: unknown): Promise<RustDocPhysicalSliceResult> => {
      const native = getNativeCore();
      if (!native) {
        return {
          ok: false,
          error: getNativeCoreLoadError() ?? "native addon unavailable",
        };
      }
      if (!rawReq || typeof rawReq !== "object") {
        return { ok: false, error: "invalid doc:getPhysicalSlice request" };
      }
      const req = rawReq as RustDocSliceRequest;
      const docId = toPositiveInt(req.docId);
      const startLine = toPositiveInt(req.startLine) ?? 1;
      const lineCount = toNonNegativeInt(req.lineCount, 0);
      if (docId == null) {
        return { ok: false, error: "invalid docId" };
      }
      try {
        const res = native.getPhysicalSlice(docId, startLine, lineCount);
        return {
          ok: true,
          startLine: res.startLine,
          lines: res.lines,
          totalPhysicalLines: res.totalPhysicalLines,
        };
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        console.warn("[rustDocIpc] doc:getPhysicalSlice failed:", message);
        return {
          ok: false,
          error: message,
        };
      }
    },
  );

  ipcMain.removeHandler(RUST_DOC_IPC.getFullText);
  ipcMain.handle(
    RUST_DOC_IPC.getFullText,
    async (_evt, rawReq: unknown): Promise<RustDocFullTextResult> => {
      const native = getNativeCore();
      if (!native) {
        return {
          ok: false,
          error: getNativeCoreLoadError() ?? "native addon unavailable",
        };
      }
      if (!rawReq || typeof rawReq !== "object") {
        return { ok: false, error: "invalid doc:getFullText request" };
      }
      const req = rawReq as RustDocFullTextRequest;
      const docId = toPositiveInt(req.docId);
      if (docId == null) {
        return { ok: false, error: "invalid docId" };
      }
      try {
        const text =
          req.mode === "display"
            ? await native.getFullDisplayText(docId)
            : await native.getFullPhysicalText(docId);
        return {
          ok: true,
          text,
          lineCount: countLines(text),
        };
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        console.warn("[rustDocIpc] doc:getFullText failed:", message);
        return {
          ok: false,
          error: message,
        };
      }
    },
  );

  ipcMain.removeHandler(RUST_DOC_IPC.reformat);
  ipcMain.handle(
    RUST_DOC_IPC.reformat,
    async (_evt, rawReq: unknown): Promise<RustDocReformatResult> => {
      const native = getNativeCore();
      if (!native) {
        return {
          ok: false,
          error: getNativeCoreLoadError() ?? "native addon unavailable",
        };
      }
      if (!rawReq || typeof rawReq !== "object") {
        return { ok: false, error: "invalid doc:reformat request" };
      }
      const req = rawReq as RustDocReformatRequest;
      const docId = toPositiveInt(req.docId);
      if (docId == null) {
        return { ok: false, error: "invalid docId" };
      }
      try {
        const res = await native.reformatDocument(
          docId,
          normalizeFormatOptions(req.options),
        );
        return {
          ok: true,
          displayLineCount: res.displayLineCount,
          physicalLineCount: res.physicalLineCount,
          totalCharCount: res.totalCharCount,
          chapters: res.chapters,
          hasJsReplaceRules: res.hasJsReplaceRules,
          skippedJsRuleIds: res.skippedJsRuleIds,
        };
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        console.warn("[rustDocIpc] doc:reformat failed:", message);
        return {
          ok: false,
          error: message,
        };
      }
    },
  );

  ipcMain.removeHandler(RUST_DOC_IPC.search);
  ipcMain.handle(
    RUST_DOC_IPC.search,
    async (_evt, rawReq: unknown): Promise<RustDocSearchResult> => {
      const native = getNativeCore();
      if (!native) {
        return {
          ok: false,
          error: getNativeCoreLoadError() ?? "native addon unavailable",
        };
      }
      if (!rawReq || typeof rawReq !== "object") {
        return { ok: false, error: "invalid doc:search request" };
      }
      const req = rawReq as RustDocSearchRequest;
      const docId = toPositiveInt(req.docId);
      if (docId == null) {
        return { ok: false, error: "invalid docId" };
      }
      const query = typeof req.query === "string" ? req.query : "";
      if (!query) {
        return { ok: true, hits: [], truncated: false };
      }
      try {
        const res = await native.searchDocument(docId, {
          query,
          caseSensitive: req.caseSensitive === true,
          wholeWord: req.wholeWord === true,
          useRegex: req.useRegex === true,
          editMode: req.editMode === true,
          limit:
            typeof req.limit === "number" && Number.isFinite(req.limit)
              ? Math.max(1, Math.floor(req.limit))
              : 20000,
        });
        if (res.invalidRegex) {
          return {
            ok: false,
            error: res.errorMessage ?? "invalid regular expression",
            invalidRegex: true,
          };
        }
        return {
          ok: true,
          hits: res.hits,
          truncated: res.truncated,
        };
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        console.warn("[rustDocIpc] doc:search failed:", message);
        return {
          ok: false,
          error: message,
        };
      }
    },
  );

  ipcMain.removeHandler(RUST_DOC_IPC.highlightSlice);
  ipcMain.handle(
    RUST_DOC_IPC.highlightSlice,
    async (_evt, rawReq: unknown): Promise<RustDocHighlightSliceResult> => {
      const native = getNativeCore();
      if (!native) {
        return {
          ok: false,
          error: getNativeCoreLoadError() ?? "native addon unavailable",
        };
      }
      if (!rawReq || typeof rawReq !== "object") {
        return { ok: false, error: "invalid doc:highlightSlice request" };
      }
      const reqObj = rawReq as Record<string, unknown>;
      const terms = normalizeHighlightTerms(reqObj.terms);
      if (terms.length === 0) {
        return { ok: true, spans: [] };
      }
      const startLine =
        toPositiveInt(reqObj.startLine ?? reqObj.startLineNumber) ?? 1;
      try {
        if (Array.isArray(reqObj.lines)) {
          const lines = reqObj.lines.filter(
            (l): l is string => typeof l === "string",
          );
          const grouped = native.highlightLines(lines, startLine, terms);
          return { ok: true, spans: flattenHighlightLines(grouped) };
        }
        const docId = toPositiveInt(reqObj.docId);
        if (docId == null) {
          return { ok: false, error: "invalid docId" };
        }
        const lineCount = toNonNegativeInt(reqObj.lineCount, 0);
        if (lineCount === 0) {
          return { ok: true, spans: [] };
        }
        const grouped = await native.highlightDocumentSlice(
          docId,
          startLine,
          lineCount,
          terms,
          reqObj.editMode === true,
        );
        return { ok: true, spans: flattenHighlightLines(grouped) };
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        console.warn("[rustDocIpc] doc:highlightSlice failed:", message);
        return {
          ok: false,
          error: message,
        };
      }
    },
  );

  ipcMain.removeHandler(RUST_DOC_IPC.mapLine);
  ipcMain.handle(
    RUST_DOC_IPC.mapLine,
    async (_evt, rawReq: unknown): Promise<RustDocMapLineResult> => {
      const native = getNativeCore();
      if (!native) {
        return {
          ok: false,
          error: getNativeCoreLoadError() ?? "native addon unavailable",
        };
      }
      if (!rawReq || typeof rawReq !== "object") {
        return { ok: false, error: "invalid doc:mapLine request" };
      }
      const req = rawReq as RustDocMapLineRequest;
      const docId = toPositiveInt(req.docId);
      const line = toPositiveInt(req.line);
      if (docId == null || line == null) {
        return { ok: false, error: "invalid docId or line" };
      }
      try {
        if (req.direction === "physicalToDisplay") {
          const wantTitle =
            typeof req.wantTitle === "string" ? req.wantTitle : undefined;
          const mapped = native.mapPhysicalToDisplay(docId, line, wantTitle);
          return {
            ok: true,
            line: mapped.displayLine,
            firstDisplayLine: mapped.firstDisplayLine,
            lastDisplayLine: mapped.lastDisplayLine,
          };
        }
        if (req.direction === "displayToPhysical") {
          const mapped = native.mapDisplayToPhysical(docId, line);
          return { ok: true, line: mapped };
        }
        return { ok: false, error: "invalid mapLine direction" };
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        console.warn("[rustDocIpc] doc:mapLine failed:", message);
        return {
          ok: false,
          error: message,
        };
      }
    },
  );

  ipcMain.removeHandler(RUST_DOC_IPC.close);
  ipcMain.handle(
    RUST_DOC_IPC.close,
    async (_evt, rawDocId: unknown): Promise<RustDocCloseResult> => {
      const docId = toPositiveInt(rawDocId);
      if (docId == null) {
        return { ok: false, error: "invalid docId" };
      }
      untrackDoc(docId);
      const native = getNativeCore();
      if (!native) {
        return { ok: true, closed: false };
      }
      try {
        const closed = native.closeDocument(docId);
        return { ok: true, closed };
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        console.warn("[rustDocIpc] doc:close failed:", message);
        return {
          ok: false,
          error: message,
        };
      }
    },
  );

  ipcMain.removeHandler(NATIVE_EPUB_IPC.convertNative);
  ipcMain.handle(
    NATIVE_EPUB_IPC.convertNative,
    async (_evt, rawReq: unknown): Promise<NativeEpubConvertResult> => {
      const native = getNativeCore();
      if (!native || typeof native.convertEpubToMarkdownNative !== "function") {
        return {
          ok: false,
          error:
            getNativeCoreLoadError() ??
            "native EPUB converter is unavailable",
          fallbackRecommended: true,
        };
      }
      if (!rawReq || typeof rawReq !== "object") {
        return {
          ok: false,
          error: "invalid epub:convertNative request",
          fallbackRecommended: true,
        };
      }
      const req = rawReq as NativeEpubConvertRequest;
      const epubPath =
        typeof req.epubPath === "string" && req.epubPath.trim()
          ? path.resolve(req.epubPath.trim())
          : "";
      const outputMdPath =
        typeof req.outputMdPath === "string" && req.outputMdPath.trim()
          ? path.resolve(req.outputMdPath.trim())
          : "";
      const assetsDir =
        typeof req.assetsDir === "string" && req.assetsDir.trim()
          ? path.resolve(req.assetsDir.trim())
          : "";
      const assetsRelPrefix =
        typeof req.assetsRelPrefix === "string" ? req.assetsRelPrefix : "";

      if (!epubPath || !outputMdPath || !assetsDir) {
        return {
          ok: false,
          error: "epubPath, outputMdPath, and assetsDir are required",
          fallbackRecommended: true,
        };
      }

      const started = performance.now();
      try {
        await mkdir(path.dirname(outputMdPath), { recursive: true });
        const res = await native.convertEpubToMarkdownNative(
          epubPath,
          outputMdPath,
          assetsDir,
          assetsRelPrefix,
        );
        const elapsedMs =
          typeof res?.elapsedMs === "number" && Number.isFinite(res.elapsedMs)
            ? res.elapsedMs
            : Math.round(performance.now() - started);
        return {
          ok: true,
          outputMdPath: res?.outputMdPath || outputMdPath,
          title: res?.title ?? undefined,
          author: res?.author ?? undefined,
          imageCount:
            typeof res?.imageCount === "number" &&
            Number.isFinite(res.imageCount)
              ? res.imageCount
              : 0,
          chapterCount:
            typeof res?.chapterCount === "number" &&
            Number.isFinite(res.chapterCount)
              ? res.chapterCount
              : 0,
          elapsedMs,
        };
      } catch (err) {
        return {
          ok: false,
          error: err instanceof Error ? err.message : String(err),
          fallbackRecommended: true,
        };
      }
    },
  );
}
