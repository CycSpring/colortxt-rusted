import { nextTick, ref, type Ref } from "vue";
import {
  applyLeadIndentFullWidth,
  chapterTitleForDisplay,
  getChapterMatchRules,
} from "../chapter";
import type ReaderMain from "../components/ReaderMain.vue";
import {
  annotationColumnMapOptions,
  physicalColumnToDisplayColumn,
  replaceTextInPhysicalLines,
  type AnnotationRange,
} from "../utils/readerAnnotations";
import {
  physicalLineToChapterTitleDisplayLine,
  physicalLineToLastFilteredDisplayLine,
  shiftChapterTitleDisplayLineMap,
} from "../reader/lineMapping";
import { formatPhysicalLinesForReaderAsync } from "../reader/readerDisplayPipeline";
import type { ChapterTitleBlankMode } from "../constants/appUi";
import { visibleReaderLineFromPhysicalRaw } from "../ebook/ebookTitleMatch";
import { stripMdInternalLinksFromPhysicalLinesAsync } from "../markdown/markdownInternalLinks";
import { yieldToUi } from "../ebook/yieldToUi";
import type { ReaderViewportRestoreAnchor } from "../reader/readerViewportAnchor";
import { floorReadingProgressPercentByLines } from "../utils/format";
import { createPhysicalLineSplitter } from "../services/physicalLineStream";
import { applyTextDisplayConverts } from "../services/textConvertApply";
import type {
  TextConvertWidthMode,
  TextConvertZhMode,
} from "@shared/textConvertTypes";
import {
  applyReplaceRulesToDisplayText,
  filterEnabledReplaceRules,
} from "@shared/bookSource/replaceRuleApply";
import type { ReplaceRule } from "@shared/bookSource/replaceRule";
import type {
  RustDocChapter,
  RustDocFormatOptions,
  RustReplaceRuleInput,
} from "@shared/rustDocIpc";
import { getRustDocApi } from "../services/rustDocBridge";

type ReaderWindowedSliceApi = {
  setWindowedSlice?: (
    text: string,
    opts: {
      windowStartLine: number;
      totalDocumentLines: number;
      resetScroll?: boolean;
      preserveViewportAnchor?: {
        anchorGlobalLine: number;
        offsetWithinLinePx: number;
      };
    },
  ) => Promise<void> | void;
};

type ReaderRef = Ref<InstanceType<typeof ReaderMain> | null>;

/** 超过该展示行数时启用滑动窗口喂给 Monaco（例如 21.6MB《完美世界》~20万~38万行） */
export const RUST_DOC_WINDOW_THRESHOLD = 1_500;
/**
 * 滑动窗口单次喂给 Monaco 的行数。
 * 800 行约 20~30 屏（4~6 章网文），兼顾流畅滚动与 Monaco `wrappingStrategy: "advanced"`
 * DOM 测宽时的瞬时响应（<50ms，避免 3,000 行大切片下 DOM 同步排版卡顿）。
 */
export const RUST_DOC_WINDOW_SIZE = 800;

function isJsReplaceRule(rule: ReplaceRule): boolean {
  return rule.replacement.trimStart().startsWith("@js:");
}

function toRustReplaceRuleInputs(
  rules: readonly ReplaceRule[],
): RustReplaceRuleInput[] {
  return rules
    .filter((r) => r.isEnabled !== false && r.pattern.length > 0)
    .map((r) => ({
      id: r.id,
      pattern: r.pattern,
      replacement: r.replacement,
      isRegex: r.isRegex,
      isEnabled: r.isEnabled,
      scope: r.scope,
      excludeScope: r.excludeScope,
      scopeTitle: r.scopeTitle,
      scopeContent: r.scopeContent,
      timeoutMillisecond: r.timeoutMillisecond,
      order: r.order,
    }));
}

/**
 * txt 流式读盘 + Rust 文档引擎滑动窗口管线。
 * - 当 Rust 原生引擎可用且为非 Markdown 纯文本只读模式时，通过 `rustDoc.open` 在后台线程完成解码、排版、章节扫描；
 * - 大文档（> 5,000 行）仅向 Monaco 喂入 3,000 行滑动窗口，翻章/跳转/滚到边缘自动无感换窗；
 * - Rust 不可用或出错时 100% 无缝回退原 JS 流式管线。
 */
export function useTxtStreamPipeline(deps: {
  readerRef: ReaderRef;
  totalCharCount: Ref<number>;
  totalLineCount: Ref<number>;
  readerEditMode: Ref<boolean>;
  compressBlankLines: Ref<boolean>;
  compressBlankKeepOneBlank: Ref<boolean>;
  chapterTitleBlankMode: Ref<ChapterTitleBlankMode>;
  leadIndentFullWidth: Ref<boolean>;
  textConvertZh: Ref<TextConvertZhMode>;
  textConvertLetter: Ref<TextConvertWidthMode>;
  textConvertDigit: Ref<TextConvertWidthMode>;
  /** 文本替换（阅读展示在转换前套用） */
  replaceRules: Ref<ReplaceRule[]>;
  /** 替换范围 / 排除范围匹配用书名（主窗口为当前文件名） */
  replaceRuleBookName: Ref<string>;
  chapterMinCharCount: Ref<number>;
  currentFileIsMarkdown: Ref<boolean>;
  /** 展示正文写入 Monaco 且插图/内链处理完成后 */
  afterFullTextInstalled: () => void | Promise<void>;
  /** 正文已写入 Monaco、可解除加载遮罩（插图/内链等在后台继续） */
  onReaderDisplayReady?: () => void;
}) {
  const lineSplitter = createPhysicalLineSplitter();

  /** Monaco 展示行数（滤空后与物理行数可能不同） */
  let lineCount = 0;
  /** 源文件物理行（含空行）；加载阶段只 push（仅 JS 回退或编辑态使用） */
  let physicalLineContents: string[] = [];
  /** 展示行号 i（1-based）→ 物理行号（仅 JS 回退或编辑态使用） */
  let filteredDisplayToPhysicalLine: number[] = [];
  /**
   * 最近一次 `formatPhysicalLinesForReader` 的展示行（与 Monaco 一致）。
   * 章节/内链映展示行时优先用此缓存，避免 `setChapters` 剥标题缩进或侧车未装完时读 Monaco 错位。
   */
  let lastFormattedDisplayLines: string[] = [];
  /** 最近一次 format 写出的章节标题物理行 → 展示行（压缩空行时含留白偏移） */
  let chapterTitleDisplayLineByPhysical = new Map<number, number>();

  // ===== Rust 文档引擎状态 =====
  const rustDocId = ref<number | null>(null);
  const rustDocUsesJsPostTransform = ref(false);
  let rustDocOpenGeneration = 0;
  let rustDocPhysicalLineCount = 0;
  let rustDocDisplayLineCount = 0;
  let rustDocTotalCharCount = 0;
  let rustDocChapters: RustDocChapter[] = [];
  let rustDocChapterDisplayByPhysical = new Map<number, number>();
  let rustDocChapterLineSet = new Set<number>();
  let rustDocSkippedJsRuleIds = new Set<number>();
  let rustDocHasAnyJsReplaceRule = false;
  let rustDocWindowStartLine = 1;
  let rustDocWindowEndLine = 0;
  let rustDocWindowLines: string[] = [];
  let rustDocWindowPhysicalLines: number[] = [];
  let rustDocPhysicalLineCache = new Map<number, string>();
  let rustDocWindowSwapInFlight: Promise<boolean> | null = null;

  function syncRustDocJsPostTransformFlag() {
    rustDocUsesJsPostTransform.value =
      deps.textConvertZh.value !== "off" ||
      rustDocSkippedJsRuleIds.size > 0 ||
      rustDocHasAnyJsReplaceRule;
  }

  function updateRustDocChaptersCache(chapters: RustDocChapter[]) {
    rustDocChapters = chapters;
    const byPhys = new Map<number, number>();
    const lineSet = new Set<number>();
    for (const ch of chapters) {
      if (!byPhys.has(ch.physicalLine)) {
        byPhys.set(ch.physicalLine, ch.lineNumber);
      }
      lineSet.add(ch.lineNumber);
    }
    rustDocChapterDisplayByPhysical = byPhys;
    rustDocChapterLineSet = lineSet;
  }

  function buildRustDocFormatOptions(): RustDocFormatOptions {
    const enabledChapterRules = getChapterMatchRules()
      .rules.filter((r) => r.enabled && r.pattern.trim().length > 0)
      .map((r) => ({ pattern: r.pattern, enabled: true }));
    const replaceInputs = deps.readerEditMode.value
      ? []
      : toRustReplaceRuleInputs(deps.replaceRules.value);
    return {
      compressBlankLines: deps.compressBlankLines.value,
      compressBlankKeepOneBlank: deps.compressBlankKeepOneBlank.value,
      chapterTitleBlankMode: deps.chapterTitleBlankMode.value,
      leadIndentFullWidth: deps.leadIndentFullWidth.value,
      minCharCount: deps.chapterMinCharCount.value,
      isMarkdown: deps.currentFileIsMarkdown.value,
      chapterRules: enabledChapterRules,
      replaceRules: replaceInputs,
      replaceRuleBookName: deps.replaceRuleBookName.value,
      replaceRuleBookOrigin: "",
      letterConvert: deps.textConvertLetter.value,
      digitConvert: deps.textConvertDigit.value,
    };
  }

  function collectActiveJsReplaceRules(): ReplaceRule[] {
    if (deps.readerEditMode.value) return [];
    const all = deps.replaceRules.value;
    if (rustDocSkippedJsRuleIds.size > 0) {
      return all.filter(
        (r) =>
          r.isEnabled !== false &&
          (rustDocSkippedJsRuleIds.has(r.id) || isJsReplaceRule(r)),
      );
    }
    if (rustDocHasAnyJsReplaceRule) {
      return all.filter((r) => r.isEnabled !== false && isJsReplaceRule(r));
    }
    return [];
  }

  async function postTransformRustDisplayLines(
    lines: string[],
    startGlobalDisplayLine: number,
  ): Promise<string[]> {
    const needZh = deps.textConvertZh.value !== "off";
    const jsRules = collectActiveJsReplaceRules();
    if (!needZh && jsRules.length === 0) {
      return lines;
    }

    let text = lines.join("\n");
    if (jsRules.length > 0) {
      const bookName = deps.replaceRuleBookName.value;
      const contentRules = filterEnabledReplaceRules(
        jsRules,
        bookName,
        "",
        "content",
      );
      const titleRules = filterEnabledReplaceRules(
        jsRules,
        bookName,
        "",
        "title",
      );
      if (contentRules.length > 0 || titleRules.length > 0) {
        const localTitleLines = new Set<number>();
        for (let i = 0; i < lines.length; i += 1) {
          if (rustDocChapterLineSet.has(startGlobalDisplayLine + i)) {
            localTitleLines.add(i + 1);
          }
        }
        text = applyReplaceRulesToDisplayText(
          text,
          contentRules,
          titleRules,
          localTitleLines,
        );
      }
    }

    if (needZh) {
      text = await applyTextDisplayConverts(text, {
        zh: deps.textConvertZh.value,
        letter: "off",
        digit: "off",
      });
    }

    return text.length > 0 ? text.split("\n") : lines.length > 0 ? [""] : [];
  }

  function computeWindowBounds(
    centerGlobalLine: number,
    totalDisplay: number,
  ): { startLine: number; lineCount: number } {
    if (totalDisplay <= 0) return { startLine: 1, lineCount: 0 };
    if (totalDisplay <= RUST_DOC_WINDOW_THRESHOLD) {
      return { startLine: 1, lineCount: totalDisplay };
    }
    const half = Math.floor(RUST_DOC_WINDOW_SIZE / 2);
    let startLine = Math.max(1, Math.floor(centerGlobalLine) - half);
    const maxStart = Math.max(1, totalDisplay - RUST_DOC_WINDOW_SIZE + 1);
    if (startLine > maxStart) startLine = maxStart;
    const count = Math.min(RUST_DOC_WINDOW_SIZE, totalDisplay - startLine + 1);
    return { startLine, lineCount: count };
  }

  function prefetchWindowPhysicalLines(
    docId: number,
    physicalLines: readonly number[],
    generation: number,
  ) {
    const rustDoc = getRustDocApi();
    if (!rustDoc || physicalLines.length === 0) return;
    let minPhys = Number.MAX_SAFE_INTEGER;
    let maxPhys = 0;
    for (let i = 0; i < physicalLines.length; i += 1) {
      const p = physicalLines[i]!;
      if (p < minPhys) minPhys = p;
      if (p > maxPhys) maxPhys = p;
    }
    if (!Number.isFinite(minPhys) || maxPhys < minPhys) return;
    // 适当限制缓存上限，防止极端稀疏压缩导致一次取过多物理行
    const count = Math.min(maxPhys - minPhys + 1, RUST_DOC_WINDOW_SIZE * 4);
    void rustDoc
      .getPhysicalSlice({ docId, startLine: minPhys, lineCount: count })
      .then((res) => {
        if (
          !res.ok ||
          generation !== rustDocOpenGeneration ||
          rustDocId.value !== docId
        ) {
          return;
        }
        const nextCache = new Map<number, string>();
        for (let i = 0; i < res.lines.length; i += 1) {
          nextCache.set(res.startLine + i, res.lines[i]!);
        }
        rustDocPhysicalLineCache = nextCache;
      })
      .catch(() => {
        // ignore prefetch error
      });
  }

  async function loadRustDocWindowIntoReader(
    centerGlobalLine: number,
    opts?: {
      resetScroll?: boolean;
      preserveViewportAnchor?: {
        anchorGlobalLine: number;
        offsetWithinLinePx: number;
      };
      generation?: number;
    },
  ): Promise<boolean> {
    const docId = rustDocId.value;
    const rustDoc = docId != null ? getRustDocApi() : null;
    const r = deps.readerRef.value;
    if (docId == null || !rustDoc || !r) return false;
    const gen = opts?.generation ?? rustDocOpenGeneration;
    const totalDisplay = rustDocDisplayLineCount;
    const rWithSlice = r as typeof r & ReaderWindowedSliceApi;
    if (totalDisplay <= 0) {
      rustDocWindowStartLine = 1;
      rustDocWindowEndLine = 0;
      rustDocWindowLines = [];
      rustDocWindowPhysicalLines = [];
      rustDocPhysicalLineCache = new Map();
      if (typeof rWithSlice.setWindowedSlice === "function") {
        await rWithSlice.setWindowedSlice("", {
          windowStartLine: 1,
          totalDocumentLines: 0,
          resetScroll: true,
        });
      } else {
        await r.setFullText("", { heavy: false, resetScroll: true });
      }
      return true;
    }

    const { startLine, lineCount: sliceCount } = computeWindowBounds(
      centerGlobalLine,
      totalDisplay,
    );
    const sliceRes = await rustDoc.getSlice({
      docId,
      startLine,
      lineCount: sliceCount,
    });
    if (
      !sliceRes.ok ||
      gen !== rustDocOpenGeneration ||
      rustDocId.value !== docId
    ) {
      return false;
    }

    const transformedLines = await postTransformRustDisplayLines(
      sliceRes.lines,
      sliceRes.startLine,
    );
    if (gen !== rustDocOpenGeneration || rustDocId.value !== docId) {
      return false;
    }

    rustDocWindowStartLine = sliceRes.startLine;
    rustDocWindowEndLine = sliceRes.startLine + transformedLines.length - 1;
    rustDocWindowLines = transformedLines;
    rustDocWindowPhysicalLines = sliceRes.physicalLines;
    prefetchWindowPhysicalLines(docId, sliceRes.physicalLines, gen);

    const sliceText = transformedLines.join("\n");
    if (typeof rWithSlice.setWindowedSlice === "function") {
      await rWithSlice.setWindowedSlice(sliceText, {
        windowStartLine: rustDocWindowStartLine,
        totalDocumentLines: rustDocDisplayLineCount,
        resetScroll: opts?.resetScroll,
        preserveViewportAnchor: opts?.preserveViewportAnchor,
      });
    } else {
      await r.setFullText(sliceText, {
        heavy: false,
        resetScroll: opts?.resetScroll,
      });
    }
    return true;
  }

  function closeRustDoc() {
    rustDocOpenGeneration += 1;
    const prevId = rustDocId.value;
    rustDocId.value = null;
    rustDocUsesJsPostTransform.value = false;
    rustDocPhysicalLineCount = 0;
    rustDocDisplayLineCount = 0;
    rustDocTotalCharCount = 0;
    rustDocChapters = [];
    rustDocChapterDisplayByPhysical = new Map();
    rustDocChapterLineSet = new Set();
    rustDocSkippedJsRuleIds = new Set();
    rustDocHasAnyJsReplaceRule = false;
    rustDocWindowStartLine = 1;
    rustDocWindowEndLine = 0;
    rustDocWindowLines = [];
    rustDocWindowPhysicalLines = [];
    rustDocPhysicalLineCache = new Map();
    rustDocWindowSwapInFlight = null;
    if (prevId != null) {
      const rustDoc = getRustDocApi();
      if (rustDoc) {
        void rustDoc.close(prevId).catch(() => {
          // ignore
        });
      }
    }
  }

  function isWindowedRustDoc(): boolean {
    return (
      rustDocId.value != null &&
      rustDocDisplayLineCount > RUST_DOC_WINDOW_THRESHOLD
    );
  }

  async function ensureRustDocWindowForDisplayLine(
    targetGlobalLine: number,
  ): Promise<boolean> {
    if (rustDocId.value == null) return true;
    const total = rustDocDisplayLineCount;
    if (total <= 0) return true;
    const clamped = Math.max(1, Math.min(Math.floor(targetGlobalLine), total));
    if (
      clamped >= rustDocWindowStartLine &&
      clamped <= rustDocWindowEndLine &&
      rustDocWindowLines.length > 0
    ) {
      return true;
    }
    if (rustDocWindowSwapInFlight) {
      await rustDocWindowSwapInFlight;
      if (
        clamped >= rustDocWindowStartLine &&
        clamped <= rustDocWindowEndLine
      ) {
        return true;
      }
    }
    const task = loadRustDocWindowIntoReader(clamped);
    rustDocWindowSwapInFlight = task;
    try {
      return await task;
    } finally {
      if (rustDocWindowSwapInFlight === task) {
        rustDocWindowSwapInFlight = null;
      }
    }
  }

  async function slideRustDocWindowKeepingAnchor(
    anchorGlobalLine: number,
    offsetWithinLinePx: number,
    direction: -1 | 1,
  ): Promise<boolean> {
    if (!isWindowedRustDoc()) return false;
    if (rustDocWindowSwapInFlight) return false;
    const total = rustDocDisplayLineCount;
    // 15% 偏移：800 行窗下 anchor 落在新窗 280 / 520 处，安全避开 150 行边缘阈值（零抖动）且保留 >500 行前向缓冲
    const shift = Math.floor(RUST_DOC_WINDOW_SIZE * 0.15);
    const targetCenter = Math.max(
      1,
      Math.min(total, Math.floor(anchorGlobalLine) + direction * shift),
    );
    const { startLine: nextStart } = computeWindowBounds(targetCenter, total);
    if (nextStart === rustDocWindowStartLine) return false;
    const task = loadRustDocWindowIntoReader(targetCenter, {
      preserveViewportAnchor: {
        anchorGlobalLine: Math.max(1, Math.min(total, Math.floor(anchorGlobalLine))),
        offsetWithinLinePx,
      },
    });
    rustDocWindowSwapInFlight = task;
    try {
      return await task;
    } finally {
      if (rustDocWindowSwapInFlight === task) {
        rustDocWindowSwapInFlight = null;
      }
    }
  }

  async function mapPhysicalToDisplayAsync(
    physicalLine: number,
    wantTitle?: string | null,
    preferLast = false,
  ): Promise<number> {
    const docId = rustDocId.value;
    const rustDoc = docId != null ? getRustDocApi() : null;
    const p = Math.max(1, Math.floor(physicalLine));
    if (docId != null && rustDoc) {
      try {
        const res = await rustDoc.mapLine({
          docId,
          direction: "physicalToDisplay",
          line: p,
          wantTitle: wantTitle ?? null,
        });
        if (res.ok) {
          const mapped = preferLast
            ? (res.lastDisplayLine ?? res.line)
            : (res.firstDisplayLine ?? res.line);
          return Math.max(1, Math.min(mapped, Math.max(1, rustDocDisplayLineCount)));
        }
      } catch {
        // fallback below
      }
    }
    return preferLast
      ? physicalLineToBottomDisplayForReader(p)
      : physicalLineToDisplayForReader(p, wantTitle ?? undefined);
  }

  async function ensureRustDocWindowForPhysicalLine(
    physicalLine: number,
  ): Promise<boolean> {
    if (rustDocId.value == null) return true;
    const targetDisplay = await mapPhysicalToDisplayAsync(physicalLine);
    return ensureRustDocWindowForDisplayLine(targetDisplay);
  }

  async function openWithRustDoc(
    filePath: string,
    opts?: {
      restorePhysicalLine?: number | null;
      restoreViewportTopPhysicalLine?: number | null;
      restoreViewportAnchor?: ReaderViewportRestoreAnchor | null;
    },
  ): Promise<
    | {
        ok: true;
        encoding: string;
        totalBytes: number;
        physicalLineCount: number;
        displayLineCount: number;
        totalCharCount: number;
        targetDisplayLine: number;
        isWindowed: boolean;
      }
    | { ok: false; error?: string; stale?: boolean }
  > {
    const rustDoc = getRustDocApi();
    if (!rustDoc) return { ok: false };

    closeRustDoc();
    physicalLineContents = [];
    filteredDisplayToPhysicalLine = [];
    lastFormattedDisplayLines = [];
    chapterTitleDisplayLineByPhysical = new Map();

    const gen = ++rustDocOpenGeneration;
    let res;
    try {
      res = await rustDoc.open({
        filePath,
        options: buildRustDocFormatOptions(),
      });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      console.warn("[ColorTxt] rustDoc.open threw, falling back to streamFile:", msg);
      return {
        ok: false,
        error: msg,
      };
    }

    if (gen !== rustDocOpenGeneration) {
      if (res.ok) {
        void rustDoc.close(res.docId).catch(() => {});
      }
      return { ok: false, stale: true };
    }
    if (!res.ok) {
      console.warn("[ColorTxt] rustDoc.open failed, falling back to streamFile:", res.error);
      return { ok: false, error: res.error };
    }

    rustDocId.value = res.docId;
    rustDocPhysicalLineCount = res.physicalLineCount;
    rustDocDisplayLineCount = res.displayLineCount;
    rustDocTotalCharCount = res.totalCharCount;
    updateRustDocChaptersCache(res.chapters);
    rustDocSkippedJsRuleIds = new Set(res.skippedJsRuleIds ?? []);
    rustDocHasAnyJsReplaceRule = res.hasJsReplaceRules === true;
    syncRustDocJsPostTransformFlag();

    lineCount = res.displayLineCount;
    deps.totalLineCount.value = res.displayLineCount;
    deps.totalCharCount.value = res.totalCharCount;

    // 首次加载直接以恢复位置为中心取窗，避免先载第 1 行再二次换窗
    let targetDisplayLine = 1;
    const totalPhys = Math.max(1, res.physicalLineCount);
    const totalDisp = Math.max(1, res.displayLineCount);
    if (opts?.restoreViewportAnchor != null) {
      const p = Math.max(1, Math.floor(opts.restoreViewportAnchor.physicalLine));
      targetDisplayLine =
        p >= totalPhys
          ? totalDisp
          : await mapPhysicalToDisplayAsync(p, null, false);
    } else if (
      opts?.restoreViewportTopPhysicalLine != null &&
      Number.isFinite(opts.restoreViewportTopPhysicalLine)
    ) {
      const p = Math.max(1, Math.floor(opts.restoreViewportTopPhysicalLine));
      targetDisplayLine =
        p >= totalPhys
          ? totalDisp
          : await mapPhysicalToDisplayAsync(p, null, false);
    } else if (
      opts?.restorePhysicalLine != null &&
      Number.isFinite(opts.restorePhysicalLine)
    ) {
      const p = Math.max(1, Math.floor(opts.restorePhysicalLine));
      targetDisplayLine =
        p >= totalPhys
          ? totalDisp
          : await mapPhysicalToDisplayAsync(p, null, true);
    }

    if (gen !== rustDocOpenGeneration || rustDocId.value !== res.docId) {
      return { ok: false, stale: true };
    }

    const loaded = await loadRustDocWindowIntoReader(targetDisplayLine, {
      resetScroll: targetDisplayLine <= 1,
      generation: gen,
    });
    if (!loaded) {
      return { ok: false, stale: gen !== rustDocOpenGeneration };
    }

    deps.onReaderDisplayReady?.();
    await Promise.resolve(deps.afterFullTextInstalled());
    return {
      ok: true,
      encoding: res.encoding,
      totalBytes: res.totalBytes,
      physicalLineCount: res.physicalLineCount,
      displayLineCount: res.displayLineCount,
      totalCharCount: res.totalCharCount,
      targetDisplayLine,
      isWindowed: isWindowedRustDoc(),
    };
  }

  function lineForReaderDisplay(rawLine: string): string {
    return deps.leadIndentFullWidth.value
      ? applyLeadIndentFullWidth(rawLine)
      : rawLine;
  }

  function estimatePhysicalFromDisplayInRustDoc(globalDisplayLine: number): number {
    const totalDisp = Math.max(1, rustDocDisplayLineCount);
    const totalPhys = Math.max(1, rustDocPhysicalLineCount);
    const d = Math.max(1, Math.min(Math.floor(globalDisplayLine), totalDisp));
    if (
      d >= rustDocWindowStartLine &&
      d <= rustDocWindowEndLine &&
      rustDocWindowPhysicalLines.length > 0
    ) {
      return rustDocWindowPhysicalLines[d - rustDocWindowStartLine] ?? d;
    }
    // 借章节锚点做分段线性插值，精度远高于全局比例
    const chaps = rustDocChapters;
    if (chaps.length > 0) {
      let lo = 0;
      let hi = chaps.length - 1;
      let best = -1;
      while (lo <= hi) {
        const mid = (lo + hi) >> 1;
        if (chaps[mid]!.lineNumber <= d) {
          best = mid;
          lo = mid + 1;
        } else {
          hi = mid - 1;
        }
      }
      const prevD = best >= 0 ? chaps[best]!.lineNumber : 1;
      const prevP = best >= 0 ? chaps[best]!.physicalLine : 1;
      const nextD =
        best + 1 < chaps.length ? chaps[best + 1]!.lineNumber : totalDisp;
      const nextP =
        best + 1 < chaps.length ? chaps[best + 1]!.physicalLine : totalPhys;
      if (d === prevD) return prevP;
      if (nextD > prevD) {
        const ratio = (d - prevD) / (nextD - prevD);
        return Math.max(
          1,
          Math.min(totalPhys, Math.round(prevP + ratio * (nextP - prevP))),
        );
      }
    }
    return Math.max(
      1,
      Math.min(totalPhys, Math.round((d / totalDisp) * totalPhys)),
    );
  }

  function binarySearchWindowPhysicalToDisplay(
    physicalLine: number,
    preferLast: boolean,
  ): number | null {
    const physArr = rustDocWindowPhysicalLines;
    if (physArr.length === 0) return null;
    const firstP = physArr[0]!;
    const lastP = physArr[physArr.length - 1]!;
    if (physicalLine < firstP || physicalLine > lastP) return null;
    if (!preferLast) {
      let lo = 0;
      let hi = physArr.length - 1;
      let ans = 0;
      while (lo <= hi) {
        const mid = (lo + hi) >> 1;
        if (physArr[mid]! >= physicalLine) {
          ans = mid;
          hi = mid - 1;
        } else {
          lo = mid + 1;
        }
      }
      return rustDocWindowStartLine + ans;
    }
    let lo = 0;
    let hi = physArr.length - 1;
    let ans = 0;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      if (physArr[mid]! <= physicalLine) {
        ans = mid;
        lo = mid + 1;
      } else {
        hi = mid - 1;
      }
    }
    return rustDocWindowStartLine + ans;
  }

  function viewportDisplayLineToPhysicalLine(displayLine: number): number {
    const v = Math.max(1, Math.floor(displayLine));
    if (rustDocId.value != null && !deps.readerEditMode.value) {
      return estimatePhysicalFromDisplayInRustDoc(v);
    }
    const map = filteredDisplayToPhysicalLine;
    if (map.length === 0) return v;
    const idx = v - 1;
    if (idx < 0) return 1;
    if (idx >= map.length) {
      return map[map.length - 1] ?? v;
    }
    return map[idx]!;
  }

  /** 空锚点行 → 向后找首行可见正文，避免展示行落到下一段正文 */
  function resolvePhysicalLineForDisplayAnchor(physicalLine: number): number {
    const p0 = Math.max(1, Math.floor(physicalLine));
    const total = physicalLineContents.length;
    const stripped0 = (physicalLineContents[p0 - 1] ?? "").trim();
    if (stripped0.length > 0) return p0;
    for (let p = p0 + 1; p <= Math.min(total, p0 + 10); p++) {
      if ((physicalLineContents[p - 1] ?? "").trim().length > 0) return p;
    }
    return p0;
  }

  function physicalLineToDisplayForReader(
    physicalLine: number,
    tocTitle?: string,
  ): number {
    if (rustDocId.value != null && !deps.readerEditMode.value) {
      const p = Math.max(1, Math.floor(physicalLine));
      const chHit = rustDocChapterDisplayByPhysical.get(p);
      if (chHit != null) return chHit;
      const winHit = binarySearchWindowPhysicalToDisplay(p, false);
      if (winHit != null) return winHit;
      const totalPhys = Math.max(1, rustDocPhysicalLineCount);
      const totalDisp = Math.max(1, rustDocDisplayLineCount);
      return Math.max(
        1,
        Math.min(totalDisp, Math.round((p / totalPhys) * totalDisp)),
      );
    }

    const map = filteredDisplayToPhysicalLine;
    const preferTitle = chapterTitleForDisplay(tocTitle ?? "");
    // 嵌入目录已解析到标题物理行：勿将空锚点行转发到邻行（会误命中邻章缓存行号）
    const p =
      preferTitle.length > 0
        ? Math.max(1, Math.floor(physicalLine))
        : resolvePhysicalLineForDisplayAnchor(physicalLine);
    if (map.length === 0) return p;

    const reader = deps.readerRef.value;
    const getEditorLineContent = reader?.getEditorLineContent;
    const getDisplayLineContentFn =
      reader && typeof getEditorLineContent === "function"
        ? (displayLine: number) =>
            chapterTitleForDisplay(
              getEditorLineContent.call(reader, displayLine) ?? "",
            )
        : lastFormattedDisplayLines.length > 0
          ? (displayLine: number) =>
              chapterTitleForDisplay(
                lastFormattedDisplayLines[displayLine - 1] ?? "",
              )
          : undefined;

    // 压缩空行：同一物理行对应多行展示，format 写出的标题行须校验标题后再采用
    if (deps.compressBlankLines.value && getDisplayLineContentFn) {
      const cachedDl = chapterTitleDisplayLineByPhysical.get(p);
      if (cachedDl != null && cachedDl >= 1) {
        if (!preferTitle.length) {
          return cachedDl;
        }
        if (
          chapterTitleForDisplay(getDisplayLineContentFn(cachedDl)) ===
          preferTitle
        ) {
          return cachedDl;
        }
      }
    }

    const raw = physicalLineContents[p - 1] ?? "";
    const visible = visibleReaderLineFromPhysicalRaw(raw);
    const basis = visible.trim().length > 0 ? visible : raw;
    const exemptLeadIndent = preferTitle.length > 0;
    const wantShown = preferTitle
      ? preferTitle
      : exemptLeadIndent
        ? chapterTitleForDisplay(basis)
        : lineForReaderDisplay(basis);

    return physicalLineToChapterTitleDisplayLine(p, map, {
      wantShown,
      getDisplayLineContent: getDisplayLineContentFn,
    });
  }

  function physicalLineToBottomDisplayForReader(physicalLine: number): number {
    const p = Math.max(1, Math.floor(physicalLine));
    if (rustDocId.value != null && !deps.readerEditMode.value) {
      const winHit = binarySearchWindowPhysicalToDisplay(p, true);
      if (winHit != null) return winHit;
      const totalPhys = Math.max(1, rustDocPhysicalLineCount);
      const totalDisp = Math.max(1, rustDocDisplayLineCount);
      return Math.max(
        1,
        Math.min(totalDisp, Math.round((p / totalPhys) * totalDisp)),
      );
    }
    const map = filteredDisplayToPhysicalLine;
    if (map.length === 0) return p;
    return physicalLineToLastFilteredDisplayLine(p, map);
  }

  function calcProgressPercentByPhysicalLine(
    physicalLine: number,
  ): number | undefined {
    const total = getPhysicalLineCount();
    if (total <= 0) return undefined;
    const current = Math.min(total, Math.max(1, Math.floor(physicalLine)));
    return floorReadingProgressPercentByLines(current, total);
  }

  function calcProgressPercentByViewportDisplay(
    topDisplayLine: number,
    bottomDisplayLine: number,
  ): number | undefined {
    const totalDisplay = deps.totalLineCount.value;
    if (totalDisplay <= 0) return undefined;
    const top = Math.min(totalDisplay, Math.max(1, Math.floor(topDisplayLine)));
    const bottom = Math.min(
      totalDisplay,
      Math.max(1, Math.floor(bottomDisplayLine)),
    );
    if (bottom >= totalDisplay) return 100;
    if (top === 1) return 0;
    const physical = viewportDisplayLineToPhysicalLine(bottomDisplayLine);
    return calcProgressPercentByPhysicalLine(physical);
  }

  function resetStreamInternals() {
    closeRustDoc();
    lineCount = 0;
    physicalLineContents = [];
    filteredDisplayToPhysicalLine = [];
    lastFormattedDisplayLines = [];
    chapterTitleDisplayLineByPhysical = new Map();
    lineSplitter.reset();
  }

  /**
   * 从阅读器模型同步镜像（编辑态输入时；只读仅更新字数/行数统计）。
   * 只读时 **不得** 用 Monaco 展示文覆盖 `physicalLineContents`（含行首缩进、滤空后的展示层），
   * 否则关闭「行首缩进」无法从源物理行重新生成原文。
   */
  function syncMirrorFromReaderModel() {
    const reader = deps.readerRef.value;

    if (!deps.readerEditMode.value && rustDocId.value != null) {
      lineCount = rustDocDisplayLineCount;
      deps.totalLineCount.value = rustDocDisplayLineCount;
      deps.totalCharCount.value = rustDocTotalCharCount;
      return;
    }

    const text = reader?.getAllText() ?? "";
    deps.totalCharCount.value = text.length;

    if (!deps.readerEditMode.value) {
      if (text.length === 0) {
        lineCount = 0;
        deps.totalLineCount.value = 0;
        return;
      }
      if (deps.compressBlankLines.value) {
        lineCount = filteredDisplayToPhysicalLine.length;
      } else {
        lineCount =
          filteredDisplayToPhysicalLine.length > 0
            ? filteredDisplayToPhysicalLine.length
            : physicalLineContents.length;
      }
      deps.totalLineCount.value = lineCount;
      return;
    }

    // 进入编辑态后关闭 Rust 句柄，改为编辑态完整物理行镜像
    if (rustDocId.value != null) {
      closeRustDoc();
    }
    const lines = text.length > 0 ? text.split("\n") : [""];
    physicalLineContents = lines;
    lineCount = reader?.getModelLineCount?.() ?? lines.length;
    deps.totalLineCount.value = lineCount;
    filteredDisplayToPhysicalLine = lines.map((_, i) => i + 1);
  }

  function processChunk(chunk: string) {
    const parts = lineSplitter.push(chunk);
    for (const rawLine of parts) {
      physicalLineContents.push(rawLine);
    }
  }

  function restoreViewportAfterDisplayChange(
    restorePhysicalLine: number | undefined,
  ): Promise<void> {
    const r = deps.readerRef.value;
    if (!r || restorePhysicalLine == null) return Promise.resolve();
    const totalPhysical = getPhysicalLineCount();
    const phys = Math.min(
      totalPhysical,
      Math.max(1, Math.floor(restorePhysicalLine)),
    );
    return new Promise((resolve) => {
      requestAnimationFrame(() => {
        requestAnimationFrame(() => {
          if (phys >= totalPhysical) {
            r.scrollToBottom?.(false);
          } else if (phys <= 1) {
            r.jumpToLine?.(1, false);
          } else {
            const jumpLine = physicalLineToBottomDisplayForReader(phys);
            if (jumpLine <= 1) {
              r.jumpToLine?.(1, false);
            } else {
              r.scrollLineToBottom?.(jumpLine, false);
            }
          }
          void nextTick(() => {
            r.normalizeScrollAfterEmbeddedViewZones?.();
            r.emitProbeLine?.();
            resolve();
          });
        });
      });
    });
  }

  /**
   * 由已缓存的物理行（或 Rust 文档句柄）生成展示正文并写入 Monaco（加载完成 / 切换压缩、缩进、规则、简繁）。
   */
  async function applyReaderDisplayFromPhysicalLines(
    restore?: ReaderViewportRestoreAnchor | number,
  ): Promise<boolean> {
    const r = deps.readerRef.value;
    if (!r) return false;

    // ===== Rust 文档引擎极速重排路径 =====
    const docId = rustDocId.value;
    const rustDoc = docId != null ? getRustDocApi() : null;
    if (docId != null && rustDoc && !deps.readerEditMode.value) {
      const gen = rustDocOpenGeneration;
      let reformatRes;
      try {
        reformatRes = await rustDoc.reformat({
          docId,
          options: buildRustDocFormatOptions(),
        });
      } catch {
        return false;
      }
      if (gen !== rustDocOpenGeneration || rustDocId.value !== docId) {
        return false;
      }
      if (!reformatRes.ok) {
        return false;
      }

      rustDocPhysicalLineCount = reformatRes.physicalLineCount;
      rustDocDisplayLineCount = reformatRes.displayLineCount;
      rustDocTotalCharCount = reformatRes.totalCharCount;
      updateRustDocChaptersCache(reformatRes.chapters);
      rustDocSkippedJsRuleIds = new Set(reformatRes.skippedJsRuleIds ?? []);
      rustDocHasAnyJsReplaceRule = reformatRes.hasJsReplaceRules === true;
      syncRustDocJsPostTransformFlag();

      lineCount = reformatRes.displayLineCount;
      deps.totalLineCount.value = reformatRes.displayLineCount;
      deps.totalCharCount.value = reformatRes.totalCharCount;

      let targetDisplayLine = 1;
      const totalPhys = Math.max(1, reformatRes.physicalLineCount);
      const totalDisp = Math.max(1, reformatRes.displayLineCount);
      if (restore != null && typeof restore === "object") {
        const p = Math.max(1, Math.floor(restore.physicalLine));
        targetDisplayLine =
          p >= totalPhys
            ? totalDisp
            : await mapPhysicalToDisplayAsync(p, null, false);
      } else if (typeof restore === "number" && Number.isFinite(restore)) {
        const p = Math.max(1, Math.floor(restore));
        targetDisplayLine =
          p >= totalPhys
            ? totalDisp
            : await mapPhysicalToDisplayAsync(p, null, true);
      }

      if (gen !== rustDocOpenGeneration || rustDocId.value !== docId) {
        return false;
      }

      const loaded = await loadRustDocWindowIntoReader(targetDisplayLine, {
        resetScroll: restore == null,
        generation: gen,
      });
      if (!loaded) return false;

      deps.onReaderDisplayReady?.();
      if (restore != null && typeof restore === "object") {
        if (!isWindowedRustDoc()) {
          await r.restoreViewportToRestoreAnchor?.(restore, [
            ...rustDocWindowPhysicalLines,
          ]);
        } else {
          await new Promise<void>((resolve) => {
            requestAnimationFrame(() => {
              requestAnimationFrame(() => {
                r.scrollToLineNearTop?.(targetDisplayLine, false, 2);
                void nextTick(() => {
                  r.emitProbeLine?.();
                  resolve();
                });
              });
            });
          });
        }
      } else if (typeof restore === "number") {
        await restoreViewportAfterDisplayChange(restore);
      }
      await Promise.resolve(deps.afterFullTextInstalled());
      return true;
    }

    // ===== 原 JS 全量格式化回退路径（Markdown / 编辑态 / 无 Rust 原生模块） =====
    const preStrip = deps.currentFileIsMarkdown.value
      ? await stripMdInternalLinksFromPhysicalLinesAsync(physicalLineContents)
      : undefined;
    if (preStrip) await yieldToUi();

    const formatted = await formatPhysicalLinesForReaderAsync(
      physicalLineContents,
      {
        compressBlankLines: deps.compressBlankLines.value,
        compressBlankKeepOneBlank: deps.compressBlankKeepOneBlank.value,
        chapterTitleBlankMode: deps.chapterTitleBlankMode.value,
        leadIndentFullWidth: deps.leadIndentFullWidth.value,
        minCharCount: deps.chapterMinCharCount.value,
        isMarkdown: deps.currentFileIsMarkdown.value,
      },
      preStrip,
    );
    await yieldToUi();

    let displayText = formatted.text;
    if (!deps.readerEditMode.value) {
      const bookName = deps.replaceRuleBookName.value;
      const contentRules = filterEnabledReplaceRules(
        deps.replaceRules.value,
        bookName,
        "",
        "content",
      );
      const titleRules = filterEnabledReplaceRules(
        deps.replaceRules.value,
        bookName,
        "",
        "title",
      );
      if (contentRules.length > 0 || titleRules.length > 0) {
        // 正文规则套全文；标题行只套「作用于标题」（不走按行 trim，以免抵消行首缩进）
        const titleDisplayLines = new Set(
          formatted.chapterTitleDisplayLineByPhysical.values(),
        );
        displayText = applyReplaceRulesToDisplayText(
          displayText,
          contentRules,
          titleRules,
          titleDisplayLines,
        );
      }
    }
    displayText = await applyTextDisplayConverts(displayText, {
      zh: deps.textConvertZh.value,
      letter: deps.textConvertLetter.value,
      digit: deps.textConvertDigit.value,
    });
    await yieldToUi();

    filteredDisplayToPhysicalLine = formatted.displayLineToPhysicalLine;
    lastFormattedDisplayLines =
      displayText.length > 0 ? displayText.split("\n") : [];
    chapterTitleDisplayLineByPhysical = new Map(
      formatted.chapterTitleDisplayLineByPhysical,
    );
    lineCount = formatted.lineCount;
    deps.totalCharCount.value = displayText.length;
    deps.totalLineCount.value = formatted.lineCount;

    const isHeavyDocument =
      formatted.lineCount > 80_000 || displayText.length > 25_000_000;

    r.setPendingEbookInternalLinkSidecar?.(formatted.ebookSidecar ?? null);
    await r.setFullText(displayText, { heavy: isHeavyDocument });
    if (deps.leadIndentFullWidth.value) {
      r.normalizeLastLineLeadIndent?.();
    }
    await yieldToUi();
    deps.onReaderDisplayReady?.();
    if (restore != null && typeof restore === "object") {
      await deps.readerRef.value?.restoreViewportToRestoreAnchor?.(restore, [
        ...filteredDisplayToPhysicalLine,
      ]);
    } else if (typeof restore === "number") {
      await restoreViewportAfterDisplayChange(restore);
    }
    await Promise.resolve(deps.afterFullTextInstalled());
    return true;
  }

  async function finalizeReaderMonaco(restorePhysicalLine?: number) {
    await applyReaderDisplayFromPhysicalLines(restorePhysicalLine);
  }

  async function flushCarry() {
    try {
      const tail = lineSplitter.flushEof();
      if (tail != null) {
        physicalLineContents.push(tail);
      }
    } finally {
      await finalizeReaderMonaco();
    }
  }

  function getPhysicalLineCount(): number {
    if (rustDocId.value != null && !deps.readerEditMode.value) {
      return rustDocPhysicalLineCount;
    }
    return physicalLineContents.length;
  }

  function getLineCount(): number {
    if (rustDocId.value != null && !deps.readerEditMode.value) {
      return rustDocDisplayLineCount;
    }
    return lineCount;
  }

  function getDisplayLineToPhysicalLine(): readonly number[] {
    if (rustDocId.value != null && !deps.readerEditMode.value) {
      return isWindowedRustDoc() ? [] : rustDocWindowPhysicalLines;
    }
    return filteredDisplayToPhysicalLine;
  }

  function getPhysicalLineContent(physicalLine: number) {
    const ln = Math.max(1, Math.floor(physicalLine));
    if (rustDocId.value != null && !deps.readerEditMode.value) {
      const cached = rustDocPhysicalLineCache.get(ln);
      if (cached !== undefined) return cached;
      // 缓存未命中时回退当前窗口对应的展示行（尽量保证标注/搜索不返回空串）
      const winDisp = binarySearchWindowPhysicalToDisplay(ln, false);
      if (winDisp != null) {
        return rustDocWindowLines[winDisp - rustDocWindowStartLine] ?? "";
      }
      return "";
    }
    const idx = ln - 1;
    return physicalLineContents[idx] ?? "";
  }

  /** 当前展示层单行文本（优先当前窗口缓存 / Monaco，回退 `lastFormattedDisplayLines`） */
  function getDisplayLineContent(displayLine: number): string {
    const ln = Math.max(1, Math.floor(displayLine));
    if (rustDocId.value != null && !deps.readerEditMode.value) {
      if (ln >= rustDocWindowStartLine && ln <= rustDocWindowEndLine) {
        return rustDocWindowLines[ln - rustDocWindowStartLine] ?? "";
      }
      return "";
    }
    const reader = deps.readerRef.value;
    if (reader && typeof reader.getEditorLineContent === "function") {
      const mc =
        typeof reader.getModelLineCount === "function"
          ? reader.getModelLineCount()
          : 0;
      if (mc > 0 && ln <= mc) {
        return reader.getEditorLineContent(ln);
      }
    }
    if (deps.readerEditMode.value) return "";
    const idx = ln - 1;
    return lastFormattedDisplayLines[idx] ?? "";
  }

  /** 侧栏搜索等在物理行上的匹配 → Monaco 展示行列号 */
  function physicalSearchRangeToDisplayColumns(
    physicalLine: number,
    range: { start: number; end: number },
  ): { startColumn: number; endColumn: number } {
    const raw = getPhysicalLineContent(physicalLine);
    const columnMap = annotationColumnMapOptions({
      readerEditMode: deps.readerEditMode.value,
      leadIndentFullWidth: deps.leadIndentFullWidth.value,
    });
    const startColumn = physicalColumnToDisplayColumn(
      raw,
      range.start + 1,
      columnMap,
    );
    const endColumn = Math.max(
      physicalColumnToDisplayColumn(raw, range.start + 2, columnMap),
      physicalColumnToDisplayColumn(raw, range.end + 1, columnMap),
    );
    return { startColumn, endColumn };
  }

  function getPhysicalFilePlainText(): string {
    if (physicalLineContents.length === 0) return "";
    return physicalLineContents.join("\n");
  }

  async function getPhysicalFilePlainTextAsync(): Promise<string> {
    const docId = rustDocId.value;
    const rustDoc = docId != null ? getRustDocApi() : null;
    if (docId != null && rustDoc && !deps.readerEditMode.value) {
      const res = await rustDoc.getFullText({ docId, mode: "physical" });
      if (res.ok) return res.text;
    }
    return getPhysicalFilePlainText();
  }

  async function getDisplayFilePlainTextAsync(): Promise<string> {
    const docId = rustDocId.value;
    const rustDoc = docId != null ? getRustDocApi() : null;
    if (docId != null && rustDoc && !deps.readerEditMode.value) {
      const res = await rustDoc.getFullText({ docId, mode: "display" });
      if (res.ok) {
        if (!rustDocUsesJsPostTransform.value) return res.text;
        const lines = res.text.length > 0 ? res.text.split("\n") : [];
        const transformed = await postTransformRustDisplayLines(lines, 1);
        return transformed.join("\n");
      }
    }
    return deps.readerRef.value?.getAllText() ?? "";
  }

  async function getTransformedDisplaySliceAsync(
    startLine: number,
    count: number,
  ): Promise<{ lines: string[]; physicalLines: number[] } | null> {
    const docId = rustDocId.value;
    const rustDoc = docId != null ? getRustDocApi() : null;
    if (docId == null || !rustDoc) return null;
    const res = await rustDoc.getSlice({
      docId,
      startLine: Math.max(1, Math.floor(startLine)),
      lineCount: Math.max(0, Math.floor(count)),
    });
    if (!res.ok) return null;
    const lines = await postTransformRustDisplayLines(res.lines, res.startLine);
    return { lines, physicalLines: res.physicalLines };
  }

  /** 预览物理区间替换后的全文；失败返回 null（不改内存） */
  function buildPlainTextAfterPhysicalReplace(
    range: AnnotationRange,
    newText: string,
  ): string | null {
    const next = replaceTextInPhysicalLines(
      physicalLineContents,
      range,
      newText,
    );
    if (!next) return null;
    return next.join("\n");
  }

  async function buildPlainTextAfterPhysicalReplaceAsync(
    range: AnnotationRange,
    newText: string,
  ): Promise<string | null> {
    if (rustDocId.value != null && !deps.readerEditMode.value) {
      const fullPhysical = await getPhysicalFilePlainTextAsync();
      if (!fullPhysical) return null;
      const lines = fullPhysical.split("\n");
      const next = replaceTextInPhysicalLines(lines, range, newText);
      return next ? next.join("\n") : null;
    }
    return buildPlainTextAfterPhysicalReplace(range, newText);
  }

  /** 用纯文本覆盖物理行镜像（局部编辑写盘成功后提交；Rust 模式下用最新文本重新打开句柄） */
  async function commitPhysicalLinesFromPlainTextAsync(
    text: string,
  ): Promise<void> {
    if (rustDocId.value != null && !deps.readerEditMode.value) {
      const rustDoc = getRustDocApi();
      if (rustDoc) {
        const prevId = rustDocId.value;
        try {
          const reopened = await rustDoc.open({
            sourceText: text,
            options: buildRustDocFormatOptions(),
          });
          if (reopened.ok) {
            void rustDoc.close(prevId).catch(() => {});
            rustDocId.value = reopened.docId;
            rustDocPhysicalLineCount = reopened.physicalLineCount;
            rustDocDisplayLineCount = reopened.displayLineCount;
            rustDocTotalCharCount = reopened.totalCharCount;
            updateRustDocChaptersCache(reopened.chapters);
            rustDocSkippedJsRuleIds = new Set(reopened.skippedJsRuleIds ?? []);
            rustDocHasAnyJsReplaceRule = reopened.hasJsReplaceRules === true;
            syncRustDocJsPostTransformFlag();
            deps.totalCharCount.value = reopened.totalCharCount;
            deps.totalLineCount.value = reopened.displayLineCount;
            return;
          }
        } catch {
          // 回退内存物理行镜像
        }
      }
      closeRustDoc();
    }
    commitPhysicalLinesFromPlainText(text);
  }

  function commitPhysicalLinesFromPlainText(text: string) {
    physicalLineContents = text.length > 0 ? text.split("\n") : [""];
    deps.totalCharCount.value = text.length;
    deps.totalLineCount.value = physicalLineContents.length;
  }

  function resyncMirrorFromReader() {
    syncMirrorFromReaderModel();
  }

  /** 插图删行后：用当前 Monaco 展示文刷新行缓存（format 结果在删行前） */
  function resyncFormattedDisplayLinesFromReader() {
    if (rustDocId.value != null && !deps.readerEditMode.value) return;
    const text = deps.readerRef.value?.getAllText() ?? "";
    lastFormattedDisplayLines = text.length > 0 ? text.split("\n") : [];
  }

  function removeFilteredDisplayLinesAtOriginalIndices(
    deletedOriginalLineNumbersDesc: readonly number[],
  ) {
    if (deletedOriginalLineNumbersDesc.length === 0) {
      return;
    }
    for (const lineNum of deletedOriginalLineNumbersDesc) {
      const idx = Math.floor(lineNum) - 1;
      if (idx >= 0 && idx < filteredDisplayToPhysicalLine.length) {
        filteredDisplayToPhysicalLine.splice(idx, 1);
      }
    }
    shiftChapterTitleDisplayLineMap(
      chapterTitleDisplayLineByPhysical,
      deletedOriginalLineNumbersDesc,
    );
    lineCount = filteredDisplayToPhysicalLine.length;
    deps.totalLineCount.value = lineCount;
  }

  function getRustDocId(): number | null {
    return rustDocId.value;
  }

  function hasJsOnlyDisplayTransform(): boolean {
    syncRustDocJsPostTransformFlag();
    return rustDocUsesJsPostTransform.value;
  }

  function getRustDocChapters(): readonly RustDocChapter[] {
    return rustDocChapters;
  }

  return {
    rustDocId,
    rustDocUsesJsPostTransform,
    getRustDocId,
    hasJsOnlyDisplayTransform,
    getRustDocChapters,
    isWindowedRustDoc,
    openWithRustDoc,
    closeRustDoc,
    ensureRustDocWindowForDisplayLine,
    ensureRustDocWindowForPhysicalLine,
    slideRustDocWindowKeepingAnchor,
    mapPhysicalToDisplayAsync,
    getTransformedDisplaySliceAsync,
    getPhysicalFilePlainTextAsync,
    getDisplayFilePlainTextAsync,
    buildPlainTextAfterPhysicalReplaceAsync,
    commitPhysicalLinesFromPlainTextAsync,
    processChunk,
    flushCarry,
    resetStreamInternals,
    viewportDisplayLineToPhysicalLine,
    physicalLineToDisplayForReader,
    physicalLineToBottomDisplayForReader,
    calcProgressPercentByPhysicalLine,
    calcProgressPercentByViewportDisplay,
    getPhysicalLineCount,
    getLineCount,
    getDisplayLineToPhysicalLine,
    getPhysicalLineContent,
    getDisplayLineContent,
    physicalSearchRangeToDisplayColumns,
    getPhysicalFilePlainText,
    buildPlainTextAfterPhysicalReplace,
    commitPhysicalLinesFromPlainText,
    resyncMirrorFromReader,
    resyncFormattedDisplayLinesFromReader,
    removeFilteredDisplayLinesAtOriginalIndices,
    applyReaderDisplayFromPhysicalLines,
  };
}
