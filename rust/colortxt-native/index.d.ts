export interface DecodeHttpOptions {
  charset?: string | null;
  contentType?: string | null;
  locale?: string | null;
}

export interface ChapterRuleInput {
  pattern: string;
  enabled?: boolean;
}

export interface ReplaceRuleInput {
  id?: number;
  name?: string;
  pattern: string;
  replacement?: string;
  scope?: string;
  scopeTitle?: boolean;
  scopeContent?: boolean;
  excludeScope?: string;
  isEnabled?: boolean;
  isRegex?: boolean;
  timeoutMillisecond?: number;
  order?: number;
}

export interface DocumentFormatOptions {
  encoding?: string | null;
  locale?: string | null;
  compressBlankLines?: boolean;
  compressBlankKeepOneBlank?: boolean;
  chapterTitleBlankMode?: "before1" | "before1After1" | "before2After1";
  leadIndentFullWidth?: boolean;
  minCharCount?: number;
  skipBlanksBeforeFirstChapterTitle?: boolean;
  chapterRulePatterns?: string[];
  chapterRules?: ChapterRuleInput[];
  replaceRules?: ReplaceRuleInput[];
  replaceRuleBookName?: string | null;
  replaceRuleBookOrigin?: string | null;
  letterConvert?: "off" | "full-to-half" | "half-to-full";
  digitConvert?: "off" | "full-to-half" | "half-to-full";
}

export interface ChapterInfo {
  title: string;
  lineNumber: number;
  physicalLine: number;
  charCount: number;
  headingLevel?: number;
}

export interface OpenDocumentResult {
  docId: number;
  encoding: string;
  totalBytes: number;
  physicalLineCount: number;
  displayLineCount: number;
  totalCharCount: number;
  chapters: ChapterInfo[];
  hasJsReplaceRules: boolean;
  skippedJsRuleIds: number[];
}

export interface ReformatDocumentResult {
  docId: number;
  physicalLineCount: number;
  displayLineCount: number;
  totalCharCount: number;
  chapters: ChapterInfo[];
  hasJsReplaceRules: boolean;
  skippedJsRuleIds: number[];
}

export interface DocumentSliceResult {
  startLine: number;
  lines: string[];
  physicalLines: number[];
  totalLines: number;
  totalPhysicalLines: number;
}

export interface PhysicalSliceResult {
  startLine: number;
  lines: string[];
  totalPhysicalLines: number;
}

export interface LineMapResult {
  physicalLine: number;
  displayLine: number;
  firstDisplayLine: number;
  lastDisplayLine: number;
}

export interface DocStoreStatus {
  openDocCount: number;
  openDocIds: number[];
  nativeVersion: string;
  epubSupported: boolean;
}

export interface SearchOptions {
  query: string;
  caseSensitive?: boolean;
  wholeWord?: boolean;
  useRegex?: boolean;
  editMode?: boolean;
  limit?: number;
}

export interface SearchHit {
  physicalLine: number;
  displayLine: number;
  text: string;
  start: number;
  end: number;
  physicalStartColumn: number;
}

export interface SearchResult {
  hits: SearchHit[];
  truncated: boolean;
  invalidRegex: boolean;
  errorMessage?: string | null;
}

export interface HighlightTerm {
  phrase: string;
  colorIndex: number;
}

export interface HighlightSpan {
  startColumn: number;
  endColumn: number;
  colorIndex: number;
}

export interface HighlightLineSpans {
  lineNumber: number;
  spans: HighlightSpan[];
}

export interface ApplyReplaceRulesResult {
  text: string;
  hasJsReplaceRules: boolean;
  skippedJsRuleIds: number[];
}

export interface EpubConvertResult {
  outputMdPath: string;
  assetsDir: string;
  title?: string | null;
  author?: string | null;
  language?: string | null;
  coverImage?: string | null;
  markdownBytes: number;
  lineCount: number;
  spineCount: number;
  chapterCount: number;
  imageCount: number;
  extractedImages: string[];
  elapsedMs: number;
}

export declare function detectEncodingFromSample(
  sample: Buffer,
  locale?: string | null,
): string;
export declare function detectTextFileEncoding(
  filePath: string,
  locale?: string | null,
): Promise<string>;
export declare function decodeBytes(raw: Buffer, encoding: string): string;
export declare function decodeHttpResponseBody(
  raw: Buffer,
  opts?: DecodeHttpOptions | null,
): string;

export declare function openDocument(
  filePath: string,
  options?: DocumentFormatOptions | null,
): Promise<OpenDocumentResult>;
export declare function openDocumentFromText(
  text: string,
  options?: DocumentFormatOptions | null,
): Promise<OpenDocumentResult>;
export declare function reformatDocument(
  docId: number,
  options?: DocumentFormatOptions | null,
): Promise<ReformatDocumentResult>;
export declare function getDisplaySlice(
  docId: number,
  startLine: number,
  lineCount: number,
): DocumentSliceResult;
export declare function getPhysicalSlice(
  docId: number,
  startLine: number,
  lineCount: number,
): PhysicalSliceResult;
export declare function getFullDisplayText(docId: number): Promise<string>;
export declare function getFullPhysicalText(docId: number): Promise<string>;
export declare function mapPhysicalToDisplay(
  docId: number,
  physicalLine: number,
  wantTitle?: string | null,
): LineMapResult;
export declare function mapDisplayToPhysical(
  docId: number,
  displayLine: number,
): number;
export declare function closeDocument(docId: number): boolean;
export declare function getDocStoreStatus(): DocStoreStatus;

export declare function searchDocument(
  docId: number,
  options: SearchOptions,
): Promise<SearchResult>;

export declare function highlightDocumentSlice(
  docId: number,
  startLine: number,
  lineCount: number,
  terms: HighlightTerm[],
  editMode?: boolean | null,
): Promise<HighlightLineSpans[]>;
export declare function highlightLines(
  lines: string[],
  startLineNumber: number,
  terms: HighlightTerm[],
): HighlightLineSpans[];

export declare function applyReplaceRules(
  text: string,
  rules: ReplaceRuleInput[],
  bookName?: string | null,
  bookOrigin?: string | null,
): ApplyReplaceRulesResult;

export declare function convertEpubToMarkdownNative(
  epubPath: string,
  outputMdPath: string,
  assetsDir: string,
  assetsRelPrefix: string,
): Promise<EpubConvertResult>;
