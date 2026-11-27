import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";

/**
 * NOTE on napi-rs v2 `Option<T>` interop:
 * Rust `#[napi(object)]` fields and `#[napi]` optional parameters typed as
 * `Option<T>` accept `undefined` or omitted keys, and REJECT `null` with
 * `StringExpected` / `BooleanExpected` / `NumberExpected`.
 * Therefore all input option types below strictly use optional (`?: T`, never `| null`).
 */

export type NativeDecodeHttpOptions = {
  charset?: string;
  contentType?: string;
  locale?: string;
};

export type NativeChapterRuleInput = {
  pattern: string;
  enabled?: boolean;
};

export type NativeReplaceRuleInput = {
  id?: number;
  name?: string;
  pattern: string;
  replacement?: string;
  isRegex?: boolean;
  isEnabled?: boolean;
  scope?: string;
  excludeScope?: string;
  scopeTitle?: boolean;
  scopeContent?: boolean;
  timeoutMillisecond?: number;
  order?: number;
};

export type NativeDocumentFormatOptions = {
  encoding?: string;
  locale?: string;
  compressBlankLines?: boolean;
  compressBlankKeepOneBlank?: boolean;
  chapterTitleBlankMode?: "before1" | "before1After1" | "before2After1";
  leadIndentFullWidth?: boolean;
  minCharCount?: number;
  skipBlanksBeforeFirstChapterTitle?: boolean;
  chapterRulePatterns?: string[];
  chapterRules?: NativeChapterRuleInput[];
  replaceRules?: NativeReplaceRuleInput[];
  replaceRuleBookName?: string;
  replaceRuleBookOrigin?: string;
  letterConvert?: "off" | "full-to-half" | "half-to-full";
  digitConvert?: "off" | "full-to-half" | "half-to-full";
};

export type NativeChapterInfo = {
  title: string;
  lineNumber: number;
  physicalLine: number;
  charCount: number;
  headingLevel?: number;
};

export type NativeOpenDocumentResult = {
  docId: number;
  encoding: string;
  totalBytes: number;
  physicalLineCount: number;
  displayLineCount: number;
  totalCharCount: number;
  chapters: NativeChapterInfo[];
  hasJsReplaceRules: boolean;
  skippedJsRuleIds: number[];
};

export type NativeReformatDocumentResult = {
  physicalLineCount: number;
  displayLineCount: number;
  totalCharCount: number;
  chapters: NativeChapterInfo[];
  hasJsReplaceRules: boolean;
  skippedJsRuleIds: number[];
};

export type NativeDocumentSliceResult = {
  startLine: number;
  lines: string[];
  physicalLines: number[];
  totalLines: number;
  totalPhysicalLines?: number;
};

export type NativePhysicalSliceResult = {
  startLine: number;
  lines: string[];
  totalPhysicalLines: number;
};

export type NativeLineMapResult = {
  physicalLine: number;
  displayLine: number;
  firstDisplayLine: number;
  lastDisplayLine: number;
};

export type NativeDocStoreStatus = {
  openDocCount: number;
  openDocIds: number[];
  nativeVersion: string;
  epubSupported: boolean;
};

export type NativeSearchOptions = {
  query: string;
  caseSensitive?: boolean;
  wholeWord?: boolean;
  useRegex?: boolean;
  editMode?: boolean;
  limit?: number;
};

export type NativeSearchHit = {
  physicalLine: number;
  displayLine: number;
  text: string;
  start: number;
  end: number;
  physicalStartColumn: number;
};

export type NativeSearchResult = {
  hits: NativeSearchHit[];
  truncated: boolean;
  invalidRegex: boolean;
  errorMessage?: string | null;
};

export type NativeHighlightTerm = {
  phrase: string;
  colorIndex: number;
};

export type NativeHighlightLineSpans = {
  lineNumber: number;
  spans: Array<{
    startColumn: number;
    endColumn: number;
    colorIndex: number;
  }>;
};

export type NativeApplyReplaceRulesResult = {
  text: string;
  hasJsReplaceRules: boolean;
  skippedJsRuleIds: number[];
};

export type NativeEpubConvertBindingResult = {
  outputMdPath?: string;
  title?: string | null;
  author?: string | null;
  imageCount?: number;
  chapterCount?: number;
  elapsedMs?: number;
};

export interface ColorTxtNativeAddon {
  detectEncodingFromSample(sample: Buffer, locale?: string): string;
  detectTextFileEncoding(filePath: string, locale?: string): Promise<string>;
  decodeBytes(raw: Buffer, encoding: string): string;
  decodeHttpResponseBody(
    raw: Buffer,
    opts?: NativeDecodeHttpOptions,
  ): string;

  openDocument(
    filePath: string,
    options?: NativeDocumentFormatOptions,
  ): Promise<NativeOpenDocumentResult>;
  openDocumentFromText(
    text: string,
    options?: NativeDocumentFormatOptions,
  ): Promise<NativeOpenDocumentResult>;
  reformatDocument(
    docId: number,
    options?: NativeDocumentFormatOptions,
  ): Promise<NativeReformatDocumentResult>;
  getDisplaySlice(
    docId: number,
    startLine: number,
    lineCount: number,
  ): NativeDocumentSliceResult;
  getPhysicalSlice(
    docId: number,
    startLine: number,
    lineCount: number,
  ): NativePhysicalSliceResult;
  getFullDisplayText(docId: number): Promise<string>;
  getFullPhysicalText(docId: number): Promise<string>;
  mapPhysicalToDisplay(
    docId: number,
    physicalLine: number,
    wantTitle?: string,
  ): NativeLineMapResult;
  mapDisplayToPhysical(docId: number, displayLine: number): number;
  closeDocument(docId: number): boolean;
  getDocStoreStatus(): NativeDocStoreStatus;

  searchDocument(
    docId: number,
    options: NativeSearchOptions,
  ): Promise<NativeSearchResult>;

  highlightDocumentSlice(
    docId: number,
    startLine: number,
    lineCount: number,
    terms: NativeHighlightTerm[],
    editMode?: boolean,
  ): Promise<NativeHighlightLineSpans[]>;
  highlightLines(
    lines: string[],
    startLineNumber: number,
    terms: NativeHighlightTerm[],
  ): NativeHighlightLineSpans[];

  applyReplaceRules(
    text: string,
    rules: NativeReplaceRuleInput[],
    bookName?: string,
    bookOrigin?: string,
  ): NativeApplyReplaceRulesResult;

  convertEpubToMarkdownNative?: (
    epubPath: string,
    outputMdPath: string,
    assetsDir: string,
    assetsRelPrefix: string,
  ) => Promise<NativeEpubConvertBindingResult>;
}

/**
 * Normalizes arbitrary HTTP decode options into a napi-rs-safe object
 * (never emits `null` for Rust `Option<String>` fields).
 */
export function normalizeNativeDecodeHttpOptions(opts?: {
  charset?: string | null;
  contentType?: string | null;
  locale?: string | null;
}): NativeDecodeHttpOptions {
  const out: NativeDecodeHttpOptions = {};
  if (typeof opts?.charset === "string" && opts.charset.trim()) {
    out.charset = opts.charset.trim();
  }
  if (typeof opts?.contentType === "string" && opts.contentType.trim()) {
    out.contentType = opts.contentType.trim();
  }
  if (typeof opts?.locale === "string" && opts.locale.trim()) {
    out.locale = opts.locale.trim();
  }
  return out;
}

export type FormatOptionsInput = {
  encoding?: string | null;
  locale?: string | null;
  compressBlankLines?: boolean;
  compressBlankKeepOneBlank?: boolean;
  chapterTitleBlankMode?: "before1" | "before1After1" | "before2After1";
  leadIndentFullWidth?: boolean;
  minCharCount?: number;
  skipBlanksBeforeFirstChapterTitle?: boolean;
  chapterRules?: Array<{ pattern: string; enabled?: boolean }>;
  chapterRulePatterns?: string[];
  replaceRules?: Array<{
    id?: number;
    name?: string;
    pattern: string;
    replacement?: string;
    isRegex?: boolean;
    isEnabled?: boolean;
    scope?: string | null;
    excludeScope?: string | null;
    scopeTitle?: boolean;
    scopeContent?: boolean;
    timeoutMillisecond?: number;
    order?: number;
  }>;
  replaceRuleBookName?: string | null;
  replaceRuleBookOrigin?: string | null;
  letterConvert?: "off" | "full-to-half" | "half-to-full";
  digitConvert?: "off" | "full-to-half" | "half-to-full";
};

function nonNegativeInt(v: unknown, fallback = 0): number {
  if (typeof v !== "number" || !Number.isFinite(v)) return fallback;
  return Math.max(0, Math.floor(v));
}

/**
 * Normalizes IPC format options into a napi-rs-safe `NativeDocumentFormatOptions`.
 * Critically omits absent optional fields rather than passing `null`, because
 * napi-rs v2 rejects `null` on `#[napi(object)]` `Option<T>` fields.
 */
export function normalizeNativeFormatOptions(
  opts?: FormatOptionsInput | null,
  fallbackLocale?: string,
): NativeDocumentFormatOptions {
  const out: NativeDocumentFormatOptions = {
    compressBlankLines: opts?.compressBlankLines === true,
    compressBlankKeepOneBlank: opts?.compressBlankKeepOneBlank === true,
    chapterTitleBlankMode: opts?.chapterTitleBlankMode ?? "before2After1",
    leadIndentFullWidth: opts?.leadIndentFullWidth === true,
    minCharCount: nonNegativeInt(opts?.minCharCount, 0),
    skipBlanksBeforeFirstChapterTitle:
      opts?.skipBlanksBeforeFirstChapterTitle === true,
  };

  if (typeof opts?.encoding === "string" && opts.encoding.trim()) {
    out.encoding = opts.encoding.trim();
  }

  const locale =
    typeof opts?.locale === "string" && opts.locale.trim()
      ? opts.locale.trim()
      : typeof fallbackLocale === "string" && fallbackLocale.trim()
        ? fallbackLocale.trim()
        : undefined;
  if (locale) {
    out.locale = locale;
  }

  if (Array.isArray(opts?.chapterRules)) {
    out.chapterRules = opts.chapterRules
      .filter(
        (r): r is { pattern: string; enabled?: boolean } =>
          Boolean(r) && typeof r.pattern === "string",
      )
      .map((r) => ({
        pattern: r.pattern,
        enabled: r.enabled !== false,
      }));
  } else if (Array.isArray(opts?.chapterRulePatterns)) {
    out.chapterRules = opts.chapterRulePatterns
      .filter((p): p is string => typeof p === "string" && p.trim() !== "")
      .map((pattern) => ({ pattern, enabled: true }));
  }

  if (Array.isArray(opts?.replaceRules)) {
    out.replaceRules = opts.replaceRules
      .filter(
        (r): r is NonNullable<typeof opts.replaceRules>[number] =>
          Boolean(r) && typeof r.pattern === "string",
      )
      .map((r) => {
        const rule: NativeReplaceRuleInput = {
          pattern: r.pattern,
          replacement: typeof r.replacement === "string" ? r.replacement : "",
          isRegex: r.isRegex === true,
          isEnabled: r.isEnabled !== false,
          scopeTitle: r.scopeTitle === true,
          scopeContent: r.scopeContent !== false,
        };
        if (typeof r.id === "number" && Number.isFinite(r.id)) {
          rule.id = Math.floor(r.id);
        }
        if (typeof r.name === "string") {
          rule.name = r.name;
        }
        if (typeof r.scope === "string") {
          rule.scope = r.scope;
        }
        if (typeof r.excludeScope === "string") {
          rule.excludeScope = r.excludeScope;
        }
        if (
          typeof r.timeoutMillisecond === "number" &&
          Number.isFinite(r.timeoutMillisecond)
        ) {
          rule.timeoutMillisecond = Math.floor(r.timeoutMillisecond);
        }
        if (typeof r.order === "number" && Number.isFinite(r.order)) {
          rule.order = Math.floor(r.order);
        }
        return rule;
      });
  }

  if (typeof opts?.replaceRuleBookName === "string") {
    out.replaceRuleBookName = opts.replaceRuleBookName;
  }
  if (typeof opts?.replaceRuleBookOrigin === "string") {
    out.replaceRuleBookOrigin = opts.replaceRuleBookOrigin;
  }
  if (typeof opts?.letterConvert === "string" && opts.letterConvert) {
    out.letterConvert = opts.letterConvert;
  }
  if (typeof opts?.digitConvert === "string" && opts.digitConvert) {
    out.digitConvert = opts.digitConvert;
  }

  return out;
}

const nativeRequire = createRequire(import.meta.url);

let loadAttempted = false;
let cachedAddon: ColorTxtNativeAddon | null = null;
let cachedLoadError: string | null = null;
let cachedLoadedPath: string | null = null;

function resolveAsarUnpacked(filePath: string): string {
  const needle = `${path.sep}app.asar${path.sep}`;
  const repl = `${path.sep}app.asar.unpacked${path.sep}`;
  return filePath.includes(needle) ? filePath.split(needle).join(repl) : filePath;
}

function collectCandidatePaths(): string[] {
  const candidates: string[] = [];
  const pushUnique = (p: string | undefined | null) => {
    if (!p) return;
    const normalized = path.resolve(p);
    if (!candidates.includes(normalized)) {
      candidates.push(normalized);
    }
  };

  const envPath = process.env.COLORTXT_NATIVE_PATH?.trim();
  if (envPath) {
    pushUnique(envPath);
  }

  const resourcesPath = (
    process as NodeJS.Process & { resourcesPath?: string }
  ).resourcesPath;
  if (typeof resourcesPath === "string" && resourcesPath.trim()) {
    pushUnique(
      path.join(
        resourcesPath,
        "app.asar.unpacked",
        "rust",
        "colortxt-native",
        "index.cjs",
      ),
    );
    pushUnique(
      path.join(resourcesPath, "rust", "colortxt-native", "index.cjs"),
    );
  }

  let moduleDir = "";
  try {
    moduleDir = path.dirname(fileURLToPath(import.meta.url));
  } catch {
    moduleDir = process.cwd();
  }

  const unpackedDir = resolveAsarUnpacked(moduleDir);
  if (unpackedDir !== moduleDir) {
    pushUnique(
      path.resolve(unpackedDir, "../../rust/colortxt-native/index.cjs"),
    );
    pushUnique(
      path.resolve(unpackedDir, "../../../rust/colortxt-native/index.cjs"),
    );
  }

  // Works both from `src/main/` (tests/tsx/strip-types) and `dist/main/` (electron-vite).
  pushUnique(path.resolve(moduleDir, "../../rust/colortxt-native/index.cjs"));
  pushUnique(
    path.resolve(moduleDir, "../../../rust/colortxt-native/index.cjs"),
  );
  pushUnique(path.resolve(process.cwd(), "rust/colortxt-native/index.cjs"));

  return candidates;
}

function isValidNativeAddon(mod: unknown): mod is ColorTxtNativeAddon {
  if (!mod || typeof mod !== "object") return false;
  const o = mod as Record<string, unknown>;
  return (
    typeof o.detectEncodingFromSample === "function" &&
    typeof o.openDocument === "function" &&
    typeof o.getDisplaySlice === "function" &&
    typeof o.searchDocument === "function" &&
    typeof o.closeDocument === "function"
  );
}

/**
 * Lazily loads `rust/colortxt-native/index.cjs` (resolving dev and packaged
 * `app.asar.unpacked` paths). Returns `null` without throwing if the native
 * `.node` addon is unavailable so callers can fall back to JS cleanly.
 */
export function getNativeCore(): ColorTxtNativeAddon | null {
  if (loadAttempted) return cachedAddon;
  loadAttempted = true;

  const candidates = collectCandidatePaths();
  const errors: string[] = [];

  for (const candidate of candidates) {
    if (!existsSync(candidate)) continue;
    try {
      const loaded: unknown = nativeRequire(candidate);
      if (isValidNativeAddon(loaded)) {
        cachedAddon = loaded;
        cachedLoadedPath = candidate;
        cachedLoadError = null;
        return cachedAddon;
      }
      errors.push(`${candidate}: loaded module missing expected exports`);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      errors.push(`${candidate}: ${msg}`);
    }
  }

  cachedAddon = null;
  cachedLoadedPath = null;
  cachedLoadError =
    errors.length > 0
      ? errors.join("; ")
      : `colortxt-native loader not found in: ${candidates.join(", ")}`;
  return null;
}

export function isNativeCoreAvailable(): boolean {
  return getNativeCore() !== null;
}

export function getNativeCoreLoadError(): string | null {
  if (!loadAttempted) getNativeCore();
  return cachedLoadError;
}

export function getNativeCoreLoadedPath(): string | null {
  if (!loadAttempted) getNativeCore();
  return cachedLoadedPath;
}

/** Resets cached loader state (useful for tests or hot-reloading a newly built binary). */
export function resetNativeCoreCache(): void {
  loadAttempted = false;
  cachedAddon = null;
  cachedLoadError = null;
  cachedLoadedPath = null;
}
