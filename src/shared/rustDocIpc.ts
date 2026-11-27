/**
 * Shared IPC contract between Electron main, preload (`window.colorTxt`), and renderer
 * for:
 *  1. Rust native document engine (`rust/colortxt-native` / `colortxt-core`)
 *  2. Rust native EPUB-to-Markdown converter (`rust/colortxt-epub`)
 *  3. Main-process SQLite UI metadata store (`better-sqlite3`, WAL mode)
 *
 * All line numbers are 1-based unless explicitly noted.
 * All column/character offsets are UTF-16 code units (matching JS `string.indexOf`
 * and Monaco `IRange` 1-based columns).
 */

export const RUST_DOC_IPC = {
  open: "doc:open",
  getSlice: "doc:getSlice",
  getPhysicalSlice: "doc:getPhysicalSlice",
  getFullText: "doc:getFullText",
  reformat: "doc:reformat",
  search: "doc:search",
  highlightSlice: "doc:highlightSlice",
  mapLine: "doc:mapLine",
  close: "doc:close",
  status: "doc:status",
} as const;

export const NATIVE_EPUB_IPC = {
  convertNative: "epub:convertNative",
} as const;

export const META_STORE_IPC = {
  get: "metaStore:get",
  set: "metaStore:set",
  getAll: "metaStore:getAll",
  delete: "metaStore:delete",
} as const;

export type RustChapterTitleBlankMode =
  | "before1"
  | "before1After1"
  | "before2After1";

export type RustWidthConvertMode = "off" | "full-to-half" | "half-to-full";

export type RustChapterRuleInput = {
  pattern: string;
  enabled?: boolean;
};

export type RustReplaceRuleInput = {
  id?: number;
  pattern: string;
  replacement: string;
  isRegex: boolean;
  isEnabled?: boolean;
  scope?: string;
  excludeScope?: string;
  scopeTitle?: boolean;
  scopeContent?: boolean;
  timeoutMillisecond?: number;
  order?: number;
};

export type RustDocFormatOptions = {
  compressBlankLines: boolean;
  compressBlankKeepOneBlank: boolean;
  chapterTitleBlankMode: RustChapterTitleBlankMode;
  leadIndentFullWidth: boolean;
  minCharCount?: number;
  isMarkdown?: boolean;
  skipBlanksBeforeFirstChapterTitle?: boolean;
  /** Enabled chapter matching rules; omit to use built-in defaults. */
  chapterRules?: RustChapterRuleInput[];
  /** Convenience shorthand: list of enabled regex patterns (used if `chapterRules` is omitted). */
  chapterRulePatterns?: string[];
  /** Replace rules (non-`@js:` rules executed in Rust; `@js:` rules reported via `skippedJsRuleIds`). */
  replaceRules?: RustReplaceRuleInput[];
  replaceRuleBookName?: string | null;
  replaceRuleBookOrigin?: string | null;
  letterConvert?: RustWidthConvertMode;
  digitConvert?: RustWidthConvertMode;
  /** Optional explicit encoding override; omit for automatic encoding detection. */
  encoding?: string;
  /** Optional locale hint for encoding detection (defaults to Electron `app.getLocale()`). */
  locale?: string;
};

export type RustDocChapter = {
  title: string;
  /** 1-based display line number in the formatted document. */
  lineNumber: number;
  /** 1-based physical line number in the source document. */
  physicalLine: number;
  /** Character count matching ColorTxt's chapter `charCount` semantics. */
  charCount: number;
  headingLevel?: number;
};

export type RustDocOpenRequest = {
  /** Absolute path on disk (omit only when supplying `sourceText`). */
  filePath?: string;
  /** Optional raw text to open in-memory instead of reading `filePath`. */
  sourceText?: string;
  options?: RustDocFormatOptions;
};

export type RustDocOpenResult =
  | {
      ok: true;
      docId: number;
      encoding: string;
      totalBytes: number;
      physicalLineCount: number;
      displayLineCount: number;
      totalCharCount: number;
      chapters: RustDocChapter[];
      /** True if any supplied replaceRules used `@js:` and require JS-side post-processing. */
      hasJsReplaceRules?: boolean;
      skippedJsRuleIds?: number[];
    }
  | { ok: false; error: string };

export type RustDocSliceRequest = {
  docId: number;
  /** 1-based inclusive starting line number. */
  startLine: number;
  /** Number of lines to return. */
  lineCount: number;
};

export type RustDocSliceResult =
  | {
      ok: true;
      startLine: number;
      lines: string[];
      /** Parallel 1-based physical line numbers corresponding to `lines`. */
      physicalLines: number[];
      totalDisplayLines: number;
      totalPhysicalLines: number;
    }
  | { ok: false; error: string };

export type RustDocPhysicalSliceResult =
  | {
      ok: true;
      startLine: number;
      lines: string[];
      totalPhysicalLines: number;
    }
  | { ok: false; error: string };

export type RustDocFullTextRequest = {
  docId: number;
  /** `"display"` for formatted reader text, `"physical"` for raw decoded lines (default: `"physical"`). */
  mode?: "display" | "physical";
};

export type RustDocFullTextResult =
  | {
      ok: true;
      text: string;
      lineCount: number;
    }
  | { ok: false; error: string };

export type RustDocReformatRequest = {
  docId: number;
  options: RustDocFormatOptions;
};

export type RustDocReformatResult =
  | {
      ok: true;
      displayLineCount: number;
      physicalLineCount: number;
      totalCharCount: number;
      chapters: RustDocChapter[];
      hasJsReplaceRules?: boolean;
      skippedJsRuleIds?: number[];
    }
  | { ok: false; error: string };

export type RustDocSearchRequest = {
  docId: number;
  query: string;
  caseSensitive?: boolean;
  wholeWord?: boolean;
  useRegex?: boolean;
  /** True to search raw physical lines (Edit mode); false to search formatted display lines. */
  editMode?: boolean;
  /** Maximum number of hits to return (default: 20000). */
  limit?: number;
};

export type RustDocSearchHit = {
  /** 1-based physical line number. */
  physicalLine: number;
  /** 1-based display line number. */
  displayLine: number;
  /** Full line text where the match occurred. */
  text: string;
  /** 0-based UTF-16 start offset in `text`. */
  start: number;
  /** 0-based UTF-16 exclusive end offset in `text`. */
  end: number;
  /** 1-based UTF-16 start column in the source physical line. */
  physicalStartColumn: number;
};

export type RustDocSearchResult =
  | {
      ok: true;
      hits: RustDocSearchHit[];
      truncated: boolean;
    }
  | { ok: false; error: string; invalidRegex?: boolean };

export type RustDocHighlightTerm = {
  phrase: string;
  colorIndex: number;
};

export type RustDocHighlightSliceRequest =
  | {
      docId: number;
      /** 1-based inclusive starting line number. */
      startLine: number;
      /** Number of lines to scan. */
      lineCount: number;
      terms: RustDocHighlightTerm[];
      /** True to highlight physical lines (Edit mode); false for display lines. */
      editMode?: boolean;
    }
  | {
      docId?: undefined;
      /** Direct lines mode (e.g., post-OpenCC / post-`@js:` transformed slice). */
      lines: string[];
      /** 1-based line number of `lines[0]`. */
      startLine: number;
      terms: RustDocHighlightTerm[];
    };

export type RustDocHighlightLinesRequest = {
  /** Raw lines to highlight (e.g., post-OpenCC / post-`@js:` slice or non-rustDoc book). */
  lines: string[];
  /** 1-based line number of `lines[0]`. */
  startLineNumber: number;
  terms: RustDocHighlightTerm[];
};

export type RustDocHighlightSpan = {
  /** 1-based global line number (display or physical depending on `editMode`). */
  lineNumber: number;
  /** 1-based UTF-16 inclusive start column (Monaco `startColumn`). */
  startColumn: number;
  /** 1-based UTF-16 exclusive end column (Monaco `endColumn`). */
  endColumn: number;
  colorIndex: number;
};

export type RustDocHighlightSliceResult =
  | {
      ok: true;
      spans: RustDocHighlightSpan[];
    }
  | { ok: false; error: string };

export type RustDocMapLineRequest = {
  docId: number;
  direction: "physicalToDisplay" | "displayToPhysical";
  /** 1-based input line number. */
  line: number;
  /** Optional chapter title hint for `physicalToDisplay` disambiguation. */
  wantTitle?: string | null;
};

export type RustDocMapLineResult =
  | {
      ok: true;
      line: number;
      firstDisplayLine?: number;
      lastDisplayLine?: number;
    }
  | { ok: false; error: string };

export type RustDocCloseResult =
  | { ok: true; closed: boolean }
  | { ok: false; error: string };

export type RustDocStatusResult = {
  available: boolean;
  epubAvailable: boolean;
  activeDocs: number;
  version?: string;
  error?: string;
};

export type NativeEpubConvertRequest = {
  epubPath: string;
  outputMdPath: string;
  assetsDir: string;
  assetsRelPrefix: string;
};

export type NativeEpubConvertResult =
  | {
      ok: true;
      outputMdPath: string;
      title?: string;
      author?: string;
      imageCount: number;
      chapterCount: number;
      elapsedMs: number;
    }
  | {
      ok: false;
      error: string;
      fallbackRecommended?: boolean;
    };

export type MetaStoreGetResult =
  | { ok: true; value: string | null; updatedAt?: number }
  | { ok: false; error: string };

export type MetaStoreSetResult =
  | { ok: true }
  | { ok: false; error: string };

export type MetaStoreGetAllResult =
  | { ok: true; entries: Record<string, string> }
  | { ok: false; error: string };

export type MetaStoreDeleteResult =
  | { ok: true; deleted: boolean }
  | { ok: false; error: string };

export type RustDocPreloadApi = {
  status: () => Promise<RustDocStatusResult>;
  open: (req: RustDocOpenRequest) => Promise<RustDocOpenResult>;
  getSlice: (req: RustDocSliceRequest) => Promise<RustDocSliceResult>;
  getPhysicalSlice: (
    req: RustDocSliceRequest,
  ) => Promise<RustDocPhysicalSliceResult>;
  getFullText: (req: RustDocFullTextRequest) => Promise<RustDocFullTextResult>;
  reformat: (req: RustDocReformatRequest) => Promise<RustDocReformatResult>;
  search: (req: RustDocSearchRequest) => Promise<RustDocSearchResult>;
  highlightSlice: (
    req: RustDocHighlightSliceRequest,
  ) => Promise<RustDocHighlightSliceResult>;
  highlightLines: (
    req: RustDocHighlightLinesRequest,
  ) => Promise<RustDocHighlightSliceResult>;
  mapLine: (req: RustDocMapLineRequest) => Promise<RustDocMapLineResult>;
  close: (docId: number) => Promise<RustDocCloseResult>;
};

export type MetaStorePreloadApi = {
  get: (key: string) => Promise<MetaStoreGetResult>;
  set: (key: string, value: string) => Promise<MetaStoreSetResult>;
  getAll: () => Promise<MetaStoreGetAllResult>;
  delete: (key: string) => Promise<MetaStoreDeleteResult>;
};
