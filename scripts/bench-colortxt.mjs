#!/usr/bin/env node
/**
 * ColorTxt Performance & Equivalence Benchmark (BEFORE / AFTER)
 *
 * Usage:
 *   node scripts/bench-colortxt.mjs [--book <path>] [--mode before|after|both] [--json <outPath>]
 *
 * Measures:
 *   1. Encoding detection (64KB sample) + full decode (stream & whole-file) + peak RSS/heap
 *   2. Line splitting + display formatting (raw & compressed+indented) + chapter extraction + active chapter lookup
 *   3. Full-text search: plain (frequent, medium, miss) & regex (buggy per-line compile vs hoisted compile)
 *   4. Custom highlight scan (50 《完美世界》 character/skill terms, longest-match-first + colorIndex tie-break)
 *   5. Synthetic 200-chapter Chinese EPUB conversion (with TOC, footnotes, embedded PNG images)
 */

import fs from "node:fs";
import fsp from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import iconv from "iconv-lite";
import jschardet from "jschardet";
import JSZip from "jszip";
import * as cheerio from "cheerio";

const require = createRequire(import.meta.url);

const DEFAULT_BOOK_PATH = process.env.COLORTXT_BENCH_BOOK || "";

const CHAPTER_MATCH_NUMERAL_CHAR_CLASS =
  "零一二三四五六七八九十百千万两〇壹贰叁肆伍陆柒捌玖拾廿卅卌佰皕仟萬0-9０-９";
const UNIT_CLASS = "章回卷节集部篇";
const CHAPTER_MAIN_RE = new RegExp(
  `^\\s*(第[${CHAPTER_MATCH_NUMERAL_CHAR_CLASS}]{1,12}[${UNIT_CLASS}])\\s*(.{0,40})\\s*$`,
);
const CHAPTER_ALT_RE =
  /^\s*(目录|序章|楔子|引子|尾声|后记|番外|完结感言)\s*(.{0,40})\s*$/;
const ENABLED_CHAPTER_RES = [CHAPTER_MAIN_RE, CHAPTER_ALT_RE];

const RE_LEADING_WHITE_FOR_INDENT = /^[\p{White_Space}]+/u;
const FULL_WIDTH_INDENT_TWO = "　　";
const SEARCH_RESULT_LIMIT = 20000;

/** 50 representative 《完美世界》 character, realm, place & skill names across 5 color indices */
const HIGHLIGHT_TERMS_BY_INDEX = {
  0: [
    ["石昊", "荒天帝", "小不点", "石村", "石毅", "石国", "重瞳", "至尊骨", "石子陵", "秦昊"],
  ],
  1: [
    ["柳神", "小塔", "火灵儿", "云曦", "清漪", "月婵", "魔女", "曹雨生", "打神石", "皇蝶"],
  ],
  2: [
    ["鲲鹏", "鲲鹏宝术", "雷帝", "雷帝宝术", "真龙", "真龙宝术", "凤凰", "朱雀", "麒麟", "十凶"],
  ],
  3: [
    ["补天阁", "补天术", "原始真解", "草字剑诀", "平乱诀", "六道轮回天功", "大罗剑胎", "万物母气鼎", "宝术", "骨文"],
  ],
  4: [
    ["仙古", "边荒", "帝关", "异域", "不朽之王", "安澜", "俞陀", "界海", "仙王", "上苍之上"],
  ],
};

function parseArgs(argv) {
  const args = {
    book: DEFAULT_BOOK_PATH,
    mode: "before",
    jsonOut: null,
    epubChapters: 200,
  };
  for (let i = 2; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--book" && argv[i + 1]) args.book = argv[++i];
    else if (a === "--mode" && argv[i + 1]) args.mode = argv[++i];
    else if (a === "--json" && argv[i + 1]) args.jsonOut = argv[++i];
    else if (a === "--epub-chapters" && argv[i + 1])
      args.epubChapters = Number.parseInt(argv[++i], 10) || 200;
  }
  return args;
}

function mb(bytes) {
  return Number((bytes / (1024 * 1024)).toFixed(2));
}

function ms(val) {
  return Number(val.toFixed(2));
}

function memSnapshot() {
  const m = process.memoryUsage();
  return {
    rssMB: mb(m.rss),
    heapUsedMB: mb(m.heapUsed),
    heapTotalMB: mb(m.heapTotal),
    externalMB: mb(m.external),
  };
}

// ============================================================================
// 1. Original TS Encoding Detection (faithful replica of detectTextEncoding.ts)
// ============================================================================
const SAMPLE_BYTES = 64 * 1024;
const SHORT_SAMPLE_BYTES = 512;
const CHARDET_CONFIDENCE_MIN = 0.7;
const WESTERN_CHARDET_ENCODINGS = new Set([
  "ascii",
  "iso-8859-1",
  "iso-8859-2",
  "iso-8859-15",
  "windows-1250",
  "windows-1252",
  "latin1",
  "latin-1",
  "cp1252",
]);

function normalizeEncodingName(raw) {
  const u = raw.trim().toLowerCase().replace(/\s+/g, "").replace(/_/g, "-");
  if (!u) return "utf8";
  if (u === "utf-8" || u === "utf8") return "utf8";
  if (u === "gb2312" || u === "gbk" || u === "gb-2312") return "gb18030";
  if (u === "utf-16le" || u === "utf-16-le") return "utf16le";
  if (u === "utf-16be" || u === "utf-16-be") return "utf16be";
  return raw.trim();
}

function encodingFromBom(sample) {
  if (
    sample.length >= 3 &&
    sample[0] === 0xef &&
    sample[1] === 0xbb &&
    sample[2] === 0xbf
  ) {
    return "utf8";
  }
  if (sample.length >= 2) {
    if (sample[0] === 0xff && sample[1] === 0xfe) return "utf16le";
    if (sample[0] === 0xfe && sample[1] === 0xff) return "utf16be";
  }
  return null;
}

function isAsciiOnly(sample) {
  for (let i = 0; i < sample.length; i++) {
    if (sample[i] >= 0x80) return false;
  }
  return true;
}

function isValidUtf8(sample) {
  try {
    new TextDecoder("utf-8", { fatal: true }).decode(sample);
    return true;
  } catch {
    return false;
  }
}

function looksLikeGbkFamily(sample) {
  let i = 0;
  let hasHighByte = false;
  while (i < sample.length) {
    const b = sample[i];
    if (b < 0x80) {
      i++;
      continue;
    }
    hasHighByte = true;
    if (!(b >= 0x81 && b <= 0xfe)) return false;
    if (i + 1 >= sample.length) return true;
    const t = sample[i + 1];
    if (!((t >= 0x40 && t <= 0x7e) || (t >= 0x80 && t <= 0xfe))) return false;
    i += 2;
  }
  return hasHighByte;
}

function detectEncodingFromSampleTs(sample, locale = "zh-CN") {
  if (sample.length === 0) return "utf8";
  const bom = encodingFromBom(sample);
  if (bom) return bom;
  if (isAsciiOnly(sample)) return "utf8";
  if (isValidUtf8(sample)) return "utf8";

  const detected = jschardet.detect(sample);
  const chardetEnc =
    typeof detected?.encoding === "string" ? detected.encoding.trim() : "";
  const confidence =
    typeof detected?.confidence === "number" ? detected.confidence : 0;

  const isZh = (locale ?? "").toLowerCase().startsWith("zh");
  const encLow = chardetEnc.toLowerCase().replace(/\s+/g, "");
  const preferGbk =
    looksLikeGbkFamily(sample) &&
    !isValidUtf8(sample) &&
    (sample.length < SHORT_SAMPLE_BYTES ||
      confidence < CHARDET_CONFIDENCE_MIN ||
      (encLow && WESTERN_CHARDET_ENCODINGS.has(encLow)) ||
      (isZh &&
        encLow !== "gb18030" &&
        encLow !== "gb2312" &&
        encLow !== "gbk" &&
        confidence < 0.9));
  if (preferGbk) return "gb18030";

  if (chardetEnc) {
    const normalized = normalizeEncodingName(chardetEnc);
    if (iconv.encodingExists(normalized)) return normalized;
  }
  if (looksLikeGbkFamily(sample)) return "gb18030";
  return "utf8";
}

async function detectTextFileEncodingTs(filePath, locale = "zh-CN") {
  const fd = await fsp.open(filePath, "r");
  const header = Buffer.alloc(SAMPLE_BYTES);
  const { bytesRead } = await fd.read(header, 0, header.length, 0);
  await fd.close();
  if (bytesRead === 0) return "utf8";
  return detectEncodingFromSampleTs(header.subarray(0, bytesRead), locale);
}

// ============================================================================
// 2. Physical line splitter, chapter extraction & display pipeline (TS replica)
// ============================================================================
function createPhysicalLineSplitter() {
  let buf = "";
  return {
    push(chunk) {
      buf += chunk;
      const out = [];
      let lineStart = 0;
      let i = 0;
      while (i < buf.length) {
        const c = buf[i];
        if (c === "\r") {
          if (i + 1 < buf.length && buf[i + 1] === "\n") {
            out.push(buf.slice(lineStart, i));
            i += 2;
            lineStart = i;
          } else if (i + 1 >= buf.length) {
            buf = buf.slice(lineStart);
            return out;
          } else {
            out.push(buf.slice(lineStart, i));
            i += 1;
            lineStart = i;
          }
        } else if (c === "\n") {
          out.push(buf.slice(lineStart, i));
          i += 1;
          lineStart = i;
        } else {
          i += 1;
        }
      }
      buf = buf.slice(lineStart);
      return out;
    },
    flushEof() {
      if (!buf) return null;
      const last = buf;
      buf = "";
      return last;
    },
  };
}

function matchToTitle(match) {
  const g1 = (match[1] ?? "").trim();
  const g2 = (match[2] ?? "").trim();
  if (g1 && g2) return `${g1} ${g2}`.trim();
  if (g1) return g1.trim();
  return (match[0] ?? "").trim() || null;
}

function detectChapterTitle(line) {
  const s = line.replace(/\r?\n$/, "");
  for (const re of ENABLED_CHAPTER_RES) {
    const m = s.match(re);
    if (m) return matchToTitle(m);
  }
  return null;
}

function countCharsForLine(line) {
  return line.replace(/\s+/g, "").length;
}

function applyLeadIndentFullWidth(line, exemptChapterTitle) {
  if (line.trim().length === 0) return line;
  const exempt =
    exemptChapterTitle !== undefined
      ? exemptChapterTitle
      : detectChapterTitle(line) != null;
  if (exempt) return line;
  return FULL_WIDTH_INDENT_TWO + line.replace(RE_LEADING_WHITE_FOR_INDENT, "");
}

function collectQualifiedChapterTitlePhysicalLines(
  physicalLines,
  { minCharCount = 0, leadIndentFullWidth = false },
) {
  const floor = Math.max(0, Math.floor(minCharCount));
  const qualified = new Set();
  const sections = [];
  let currentIdx = -1;
  let physicalLine = 0;

  for (const rawLine of physicalLines) {
    physicalLine += 1;
    if (rawLine.trim().length === 0) continue;
    const title = detectChapterTitle(rawLine);
    if (title) {
      sections.push({ titlePhysicalLine: physicalLine, charCount: 0 });
      currentIdx = sections.length - 1;
      if (floor <= 0) qualified.add(physicalLine);
      continue;
    }
    if (currentIdx >= 0) {
      const shown = leadIndentFullWidth
        ? applyLeadIndentFullWidth(rawLine, false)
        : rawLine;
      sections[currentIdx].charCount += countCharsForLine(shown);
    }
  }
  if (floor <= 0) return qualified;
  for (const s of sections) {
    if (s.charCount >= floor) qualified.add(s.titlePhysicalLine);
  }
  return qualified;
}

function chapterTitleBlankCounts(mode) {
  if (mode === "before1After1") return { before: 1, after: 1 };
  if (mode === "before2After1") return { before: 2, after: 1 };
  return { before: 1, after: 0 };
}

function formatPhysicalLinesForReaderTs(physicalLines, options) {
  const qualified = collectQualifiedChapterTitlePhysicalLines(physicalLines, {
    minCharCount: options.minCharCount ?? 0,
    leadIndentFullWidth: options.leadIndentFullWidth,
  });
  const out = [];
  const displayLineToPhysicalLine = [];
  const chapterTitleDisplayLineByPhysical = new Map();

  if (!options.compressBlankLines) {
    let physicalLine = 0;
    for (const rawLine of physicalLines) {
      physicalLine += 1;
      const isChap = detectChapterTitle(rawLine) != null;
      const shown = options.leadIndentFullWidth
        ? applyLeadIndentFullWidth(
            rawLine,
            isChap || qualified.has(physicalLine),
          )
        : rawLine;
      const dl = out.length + 1;
      out.push(shown);
      displayLineToPhysicalLine.push(physicalLine);
      if (qualified.has(physicalLine) && shown.trim().length > 0) {
        chapterTitleDisplayLineByPhysical.set(physicalLine, dl);
      }
    }
    return {
      lines: out,
      text: out.join("\n"),
      displayLineToPhysicalLine,
      lineCount: out.length,
      chapterTitleDisplayLineByPhysical,
    };
  }

  const keepOneBlank = options.compressBlankKeepOneBlank;
  const { before: blanksAbove, after: blanksBelow } = chapterTitleBlankCounts(
    options.chapterTitleBlankMode ?? "before2After1",
  );
  const pushDisplay = (lineText, physicalLine) => {
    const dl = out.length + 1;
    displayLineToPhysicalLine.push(physicalLine);
    out.push(lineText);
    return dl;
  };

  let physicalLine = 0;
  for (const rawLine of physicalLines) {
    physicalLine += 1;
    if (rawLine.trim().length === 0) continue;
    const isChap = detectChapterTitle(rawLine) != null;
    const shown = options.leadIndentFullWidth
      ? applyLeadIndentFullWidth(rawLine, isChap || qualified.has(physicalLine))
      : rawLine;
    const isQualified = qualified.has(physicalLine);
    if (isQualified && shown.trim().length > 0) {
      for (let i = 0; i < blanksAbove; i++) pushDisplay("", physicalLine);
      const titleDl = pushDisplay(shown, physicalLine);
      chapterTitleDisplayLineByPhysical.set(physicalLine, titleDl);
      for (let i = 0; i < blanksBelow; i++) pushDisplay("", physicalLine);
    } else {
      pushDisplay(shown, physicalLine);
      if (keepOneBlank) pushDisplay("", physicalLine);
    }
  }
  return {
    lines: out,
    text: out.join("\n"),
    displayLineToPhysicalLine,
    lineCount: out.length,
    chapterTitleDisplayLineByPhysical,
  };
}

function buildChaptersFromDisplayLinesTs(lines, minCharCount = 0) {
  const next = [];
  let lineNo = 0;
  let currentIdx = -1;
  for (const rawLine of lines) {
    lineNo += 1;
    const title = detectChapterTitle(rawLine);
    if (title) {
      next.push({ title, lineNumber: lineNo, charCount: 0 });
      currentIdx = next.length - 1;
      continue;
    }
    if (currentIdx >= 0) {
      next[currentIdx].charCount += countCharsForLine(rawLine);
    }
  }
  const floor = Math.max(0, Math.floor(minCharCount));
  return floor <= 0 ? next : next.filter((c) => c.charCount >= floor);
}

function pickActiveChapterIdxLinear(list, lineNumber) {
  if (list.length === 0) return -1;
  let bestIdx = -1;
  let bestLine = -1;
  let bestOrder = -1;
  for (let i = 0; i < list.length; i++) {
    const ch = list[i];
    if (ch.lineNumber > lineNumber) continue;
    const order = ch.tocOrder ?? i;
    if (
      ch.lineNumber > bestLine ||
      (ch.lineNumber === bestLine && order > bestOrder)
    ) {
      bestLine = ch.lineNumber;
      bestOrder = order;
      bestIdx = i;
    }
  }
  return bestIdx;
}

// ============================================================================
// 3. Search (faithful replica of useAppSidebarSearch.ts)
// ============================================================================
function isWordChar(ch) {
  return /[0-9A-Za-z_]/.test(ch);
}

function isWholeWordBoundary(text, start, end) {
  const before = start > 0 ? text[start - 1] : "";
  const after = end < text.length ? text[end] : "";
  return (before === "" || !isWordChar(before)) && (after === "" || !isWordChar(after));
}

function searchPlainTs(lines, query, { caseSensitive = false, wholeWord = false, limit = SEARCH_RESULT_LIMIT } = {}) {
  const needle = caseSensitive ? query : query.toLowerCase();
  let totalHits = 0;
  const results = [];
  for (let i = 0; i < lines.length; i++) {
    const text = lines[i];
    const source = caseSensitive ? text : text.toLowerCase();
    let from = 0;
    while (from < source.length) {
      const idx = source.indexOf(needle, from);
      if (idx < 0) break;
      const end = idx + needle.length;
      if (!wholeWord || isWholeWordBoundary(text, idx, end)) {
        totalHits += 1;
        if (results.length < limit) {
          results.push({ line: i + 1, start: idx, end });
        }
      }
      from = end;
    }
    if (limit > 0 && results.length >= limit) break;
  }
  return { hitCount: results.length, totalHits, sample: results.slice(0, 5) };
}

/** Exact BEFORE behavior in useAppSidebarSearch.ts: compiles `new RegExp(query, flags)` inside the per-line loop! */
function searchRegexPerLineCompileTs(lines, query, { caseSensitive = false, wholeWord = false, limit = SEARCH_RESULT_LIMIT } = {}) {
  const flags = caseSensitive ? "g" : "gi";
  const results = [];
  for (let i = 0; i < lines.length; i++) {
    const text = lines[i];
    const reg = new RegExp(query, flags);
    let match;
    while ((match = reg.exec(text)) != null) {
      const matched = match[0] ?? "";
      const start = match.index;
      const end = start + matched.length;
      if (matched.length === 0) {
        reg.lastIndex = start + 1;
        continue;
      }
      if (!wholeWord || isWholeWordBoundary(text, start, end)) {
        results.push({ line: i + 1, start, end });
        if (limit > 0 && results.length >= limit) break;
      }
    }
    if (limit > 0 && results.length >= limit) break;
  }
  return { hitCount: results.length, sample: results.slice(0, 5) };
}

/** Hoisted JS regex (compile once outside loop) for isolating per-line bug fix vs Rust */
function searchRegexHoistedTs(lines, query, { caseSensitive = false, wholeWord = false, limit = SEARCH_RESULT_LIMIT } = {}) {
  const flags = caseSensitive ? "g" : "gi";
  const reg = new RegExp(query, flags);
  const results = [];
  for (let i = 0; i < lines.length; i++) {
    const text = lines[i];
    reg.lastIndex = 0;
    let match;
    while ((match = reg.exec(text)) != null) {
      const matched = match[0] ?? "";
      const start = match.index;
      const end = start + matched.length;
      if (matched.length === 0) {
        reg.lastIndex = start + 1;
        continue;
      }
      if (!wholeWord || isWholeWordBoundary(text, start, end)) {
        results.push({ line: i + 1, start, end });
        if (limit > 0 && results.length >= limit) break;
      }
    }
    if (limit > 0 && results.length >= limit) break;
  }
  return { hitCount: results.length, sample: results.slice(0, 5) };
}

// ============================================================================
// 4. Custom Highlight Scan (faithful replica of txtrHighlightMonarch.ts)
// ============================================================================
function escapeRegExpLiteral(s) {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function buildSortedHighlightEntries(highlightWordsByIndex, colorsLen = 8) {
  const entries = [];
  for (const [key, groups] of Object.entries(highlightWordsByIndex)) {
    const idx = Number.parseInt(key, 10);
    if (!Number.isFinite(idx) || idx < 0 || idx >= colorsLen) continue;
    for (const group of groups) {
      for (const phrase of group) {
        if (!phrase) continue;
        entries.push({ phrase, colorIndex: idx, len: phrase.length });
      }
    }
  }
  const seen = new Set();
  const unique = [];
  for (const e of entries) {
    const k = `${e.colorIndex}\0${e.phrase}`;
    if (seen.has(k)) continue;
    seen.add(k);
    unique.push(e);
  }
  unique.sort((a, b) => {
    if (b.len !== a.len) return b.len - a.len;
    return a.colorIndex - b.colorIndex;
  });
  return unique;
}

/**
 * Exact Monarch per-rule sticky tokenization simulator (matches Monaco's Monarch tokenizer
 * scanning 1 rule per highlight phrase in sorted order).
 */
function scanHighlightMonarchPerRule(lines, entries) {
  const rules = entries.map((e) => ({
    re: new RegExp(escapeRegExpLiteral(e.phrase), "iuy"),
    colorIndex: e.colorIndex,
  }));
  let totalSpans = 0;
  const sample = [];
  for (let lineIdx = 0; lineIdx < lines.length; lineIdx++) {
    const line = lines[lineIdx];
    const len = line.length;
    let pos = 0;
    while (pos < len) {
      let matched = false;
      for (let r = 0; r < rules.length; r++) {
        const rule = rules[r];
        rule.re.lastIndex = pos;
        const m = rule.re.exec(line);
        if (m) {
          const end = pos + m[0].length;
          totalSpans += 1;
          if (sample.length < 10) {
            sample.push({
              line: lineIdx + 1,
              start: pos,
              end,
              colorIndex: rule.colorIndex,
              text: m[0],
            });
          }
          pos = end;
          matched = true;
          break;
        }
      }
      if (!matched) pos += 1;
    }
  }
  return { totalSpans, sample };
}

/**
 * Combined JS alternation regex (best-case JS regex with longest-match-first order)
 * used as canonical ground-truth matcher over full document.
 */
function scanHighlightCombinedJs(lines, entries) {
  // Deduplicate case-insensitively keeping highest-priority entry (longer first, then smaller colorIndex)
  const dedup = [];
  const lowerSeen = new Map();
  for (const e of entries) {
    const low = e.phrase.toLowerCase();
    if (lowerSeen.has(low)) continue;
    lowerSeen.set(low, e.colorIndex);
    dedup.push(e);
  }
  const combined = new RegExp(
    dedup.map((e) => escapeRegExpLiteral(e.phrase)).join("|"),
    "giu",
  );
  let totalSpans = 0;
  const sample = [];
  for (let lineIdx = 0; lineIdx < lines.length; lineIdx++) {
    const line = lines[lineIdx];
    combined.lastIndex = 0;
    let m;
    while ((m = combined.exec(line)) != null) {
      const start = m.index;
      const end = start + m[0].length;
      const colorIndex = lowerSeen.get(m[0].toLowerCase()) ?? 0;
      totalSpans += 1;
      if (sample.length < 10) {
        sample.push({
          line: lineIdx + 1,
          start,
          end,
          colorIndex,
          text: m[0],
        });
      }
    }
  }
  return { totalSpans, sample };
}

// ============================================================================
// 5. Synthetic Multi-Chapter Chinese EPUB Generator & JS Baseline Converter
// ============================================================================
// Minimal valid 1x1 PNG (67 bytes)
const TINY_PNG = Buffer.from(
  "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000a49444154789c63000100000500010d0a2db40000000049454e44ae426082",
  "hex",
);

async function generateSyntheticChineseEpub(outPath, chapterCount = 200) {
  const zip = new JSZip();
  zip.file("mimetype", "application/epub+zip", { compression: "STORE" });
  zip.file(
    "META-INF/container.xml",
    `<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>`,
  );

  const manifestItems = [
    `<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>`,
    `<item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>`,
    `<item id="cover-img" href="Images/cover.png" media-type="image/png" properties="cover-image"/>`,
    `<item id="fig1" href="Images/fig1.png" media-type="image/png"/>`,
  ];
  const spineItems = [];
  const navLi = [];
  const ncxPoints = [];

  zip.file("OEBPS/Images/cover.png", TINY_PNG);
  zip.file("OEBPS/Images/fig1.png", TINY_PNG);

  const sampleParagraphs = [
    "夜已深，漆黑一片，景物不可见。但山中并不宁静，猛兽咆哮，震动山河，万木摇颤，乱叶簌簌坠落。",
    "群山万壑间，洪荒猛兽横行，太古遗种出没，各种可怕的声音在黑暗中此起彼伏，直欲裂开这天地。",
    "石昊盘坐在老柳树下，体内骨文闪烁，鲲鹏宝术与雷帝宝术交织，化作一片璀璨的神光笼罩石村。",
    "柳神那仅剩的一条嫩绿柳枝轻轻摇曳，垂落下点点神曦，将四周黑暗驱散，宛若一片仙乡。",
    "远处天际，一头太古遗种俯冲而下，双翼遮天蔽日，发出穿金裂石的啼鸣，震得山石崩裂。",
    "“至尊骨虽曾被夺，但我自当以己身走出无敌路！”石昊目光如电，周身洞天轰鸣。",
  ];

  for (let i = 1; i <= chapterCount; i++) {
    const id = `ch${String(i).padStart(4, "0")}`;
    const href = `Text/${id}.xhtml`;
    const title = `第${i}章 荒域风云（${i}）`;
    manifestItems.push(
      `<item id="${id}" href="${href}" media-type="application/xhtml+xml"/>`,
    );
    spineItems.push(`<itemref idref="${id}"/>`);
    navLi.push(`<li><a href="${href}">${title}</a></li>`);
    ncxPoints.push(
      `<navPoint id="np-${i}" playOrder="${i}"><navLabel><text>${title}</text></navLabel><content src="${href}"/></navPoint>`,
    );

    const paras = [];
    for (let p = 0; p < 24; p++) {
      const base = sampleParagraphs[(i + p) % sampleParagraphs.length];
      if (p === 5) {
        paras.push(
          `<p>${base}<a epub:type="noteref" id="fr_${i}_1" href="#fn_${i}_1">[1]</a></p>`,
        );
      } else {
        paras.push(`<p>${base}（段落 ${i}-${p + 1}）</p>`);
      }
    }
    const imgBlock =
      i % 20 === 1
        ? `<figure><img src="../Images/fig1.png" alt="插图${i}"/></figure>`
        : "";
    const xhtml = `<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="zh-CN">
<head><title>${title}</title></head>
<body>
  <section>
    <h1>${title}</h1>
    ${imgBlock}
    ${paras.join("\n    ")}
    <aside epub:type="footnote" id="fn_${i}_1"><p>注释 ${i}：太古十凶之一，传闻出自仙古纪元。<a href="#fr_${i}_1">↩</a></p></aside>
  </section>
</body>
</html>`;
    zip.file(`OEBPS/${href}`, xhtml);
  }

  zip.file(
    "OEBPS/content.opf",
    `<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:colortxt-bench-001</dc:identifier>
    <dc:title>完美世界合成测试集</dc:title>
    <dc:creator>辰东（测试样本）</dc:creator>
    <dc:language>zh-CN</dc:language>
  </metadata>
  <manifest>
    ${manifestItems.join("\n    ")}
  </manifest>
  <spine toc="ncx">
    ${spineItems.join("\n    ")}
  </spine>
</package>`,
  );

  zip.file(
    "OEBPS/nav.xhtml",
    `<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><title>目录</title></head>
<body><nav epub:type="toc"><ol>${navLi.join("\n")}</ol></nav></body>
</html>`,
  );

  zip.file(
    "OEBPS/toc.ncx",
    `<?xml version="1.0" encoding="utf-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head><meta name="dtb:uid" content="urn:uuid:colortxt-bench-001"/></head>
  <docTitle><text>完美世界合成测试集</text></docTitle>
  <navMap>${ncxPoints.join("\n")}</navMap>
</ncx>`,
  );

  const buf = await zip.generateAsync({
    type: "nodebuffer",
    compression: "DEFLATE",
    compressionOptions: { level: 6 },
  });
  await fsp.writeFile(outPath, buf);
  return { sizeBytes: buf.length, chapterCount };
}

/** JS baseline EPUB conversion using jszip + cheerio (Node equivalent of parseEpub.ts DOM parsing + MD emit) */
async function convertEpubJsBaseline(epubPath, outMdPath, assetsDir) {
  const buf = await fsp.readFile(epubPath);
  const zip = await JSZip.loadAsync(buf);
  const containerXml = await zip.file("META-INF/container.xml")?.async("string");
  if (!containerXml) throw new Error("Missing container.xml");
  const $c = cheerio.load(containerXml, { xmlMode: true });
  const opfPath = $c("rootfile").attr("full-path");
  const opfDir = path.posix.dirname(opfPath);
  const opfXml = await zip.file(opfPath)?.async("string");
  const $opf = cheerio.load(opfXml, { xmlMode: true });

  const manifest = new Map();
  $opf("manifest > item").each((_, el) => {
    const id = $opf(el).attr("id");
    const href = $opf(el).attr("href");
    if (id && href) manifest.set(id, href);
  });

  const spineHrefs = [];
  $opf("spine > itemref").each((_, el) => {
    const idref = $opf(el).attr("idref");
    const href = idref ? manifest.get(idref) : null;
    if (href) spineHrefs.push(href);
  });

  await fsp.mkdir(assetsDir, { recursive: true });
  const exportedImages = new Set();
  const lines = [];

  for (let idx = 0; idx < spineHrefs.length; idx++) {
    const zipEntryPath = path.posix.join(opfDir, spineHrefs[idx]);
    const html = await zip.file(zipEntryPath)?.async("string");
    if (!html) continue;
    const htmlDir = path.posix.dirname(zipEntryPath);
    const $ = cheerio.load(html, { xmlMode: true });
    const body = $("body");
    body.find("h1, h2, h3, h4, h5, h6, p, img, aside").each((_, el) => {
      const tag = el.tagName.toLowerCase();
      if (tag === "aside") return;
      if (tag === "img") {
        const src = $(el).attr("src");
        if (src) {
          const imgZipPath = path.posix.normalize(path.posix.join(htmlDir, src));
          const imgName = path.posix.basename(imgZipPath);
          exportedImages.add(imgZipPath);
          lines.push(`![](assets/${imgName})`);
        }
        return;
      }
      const txt = $(el).text().replace(/\s+/g, " ").trim();
      if (!txt) return;
      if (/^h[1-6]$/.test(tag)) {
        const level = Number.parseInt(tag[1], 10);
        lines.push(`${"#".repeat(level)} ${txt}`);
      } else {
        lines.push(txt);
      }
    });
  }

  for (const imgZipPath of exportedImages) {
    const data = await zip.file(imgZipPath)?.async("nodebuffer");
    if (data) {
      await fsp.writeFile(
        path.join(assetsDir, path.posix.basename(imgZipPath)),
        data,
      );
    }
  }
  const mdText = lines.join("\n\n") + "\n";
  await fsp.writeFile(outMdPath, mdText, "utf8");
  return {
    spineCount: spineHrefs.length,
    outputBytes: Buffer.byteLength(mdText, "utf8"),
    lineCount: lines.length,
    imageCount: exportedImages.size,
  };
}

// ============================================================================
// BEFORE Benchmark Runner
// ============================================================================
async function runBeforeBench(bookPath, epubPath) {
  const st = await fsp.stat(bookPath);
  const report = {
    bookPath,
    fileSizeBytes: st.size,
    fileSizeMB: mb(st.size),
    nodeVersion: process.version,
    memStart: memSnapshot(),
  };

  // 1. Encoding detection + full decode (both whole-file & 256KB stream+split)
  const tEnc0 = performance.now();
  const encoding = await detectTextFileEncodingTs(bookPath, "zh-CN");
  const tEnc1 = performance.now();

  const tWhole0 = performance.now();
  const rawBuf = await fsp.readFile(bookPath);
  const wholeDecoded = iconv.decode(rawBuf, encoding);
  const tWhole1 = performance.now();
  const memAfterWholeDecode = memSnapshot();

  // Also test GB18030 detection on a synthetic 64KB GB18030 sample encoded from first 25k chars
  const gbSampleBuf = iconv.encode(wholeDecoded.slice(0, 25000), "gb18030");
  const tGbDet0 = performance.now();
  const gbDetected = detectEncodingFromSampleTs(gbSampleBuf.subarray(0, 65536), "zh-CN");
  const tGbDet1 = performance.now();

  // Stream decode + PhysicalLineSplitter (matching ipcHandlers.ts + useTxtStreamPipeline.ts)
  const tStream0 = performance.now();
  const splitter = createPhysicalLineSplitter();
  const physicalLines = [];
  await new Promise((resolve, reject) => {
    const decoder = iconv.getDecoder(encoding);
    const rs = fs.createReadStream(bookPath, { highWaterMark: 256 * 1024 });
    rs.on("data", (chunk) => {
      const text = decoder.write(chunk);
      const parts = splitter.push(text);
      for (let i = 0; i < parts.length; i++) physicalLines.push(parts[i]);
    });
    rs.on("end", () => {
      const tailDec = decoder.end();
      if (tailDec) {
        const parts = splitter.push(tailDec);
        for (let i = 0; i < parts.length; i++) physicalLines.push(parts[i]);
      }
      const tailLine = splitter.flushEof();
      if (tailLine != null) physicalLines.push(tailLine);
      resolve();
    });
    rs.on("error", reject);
  });
  const tStream1 = performance.now();
  const memAfterStreamSplit = memSnapshot();

  report.encodingAndDecode = {
    detectedEncoding: encoding,
    detectEncodingMs: ms(tEnc1 - tEnc0),
    gb18030SampleDetect: { detected: gbDetected, ms: ms(tGbDet1 - tGbDet0) },
    wholeReadAndIconvDecodeMs: ms(tWhole1 - tWhole0),
    decodedUtf16Length: wholeDecoded.length,
    streamDecodeAndLineSplitMs: ms(tStream1 - tStream0),
    physicalLineCount: physicalLines.length,
    memAfterWholeDecode,
    memAfterStreamSplit,
  };

  // 2. Display formatting & chapter extraction
  // Case A: Default (uncompressed, no lead indent)
  const tFmtRaw0 = performance.now();
  const fmtRaw = formatPhysicalLinesForReaderTs(physicalLines, {
    compressBlankLines: false,
    compressBlankKeepOneBlank: false,
    chapterTitleBlankMode: "before2After1",
    leadIndentFullWidth: false,
    minCharCount: 0,
  });
  const tChapRaw0 = performance.now();
  const chaptersRaw = buildChaptersFromDisplayLinesTs(fmtRaw.lines, 0);
  const tChapRaw1 = performance.now();

  // Case B: Compressed blanks + before2After1 + full-width lead indent
  const tFmtComp0 = performance.now();
  const fmtComp = formatPhysicalLinesForReaderTs(physicalLines, {
    compressBlankLines: true,
    compressBlankKeepOneBlank: false,
    chapterTitleBlankMode: "before2After1",
    leadIndentFullWidth: true,
    minCharCount: 0,
  });
  const tChapComp0 = performance.now();
  const chaptersComp = buildChaptersFromDisplayLinesTs(fmtComp.lines, 0);
  const tChapComp1 = performance.now();
  const memAfterFormat = memSnapshot();

  // Active chapter lookup benchmark (10,000 scroll probes, linear scan)
  const maxDl = fmtRaw.lineCount;
  const probes = new Int32Array(10000);
  for (let i = 0; i < probes.length; i++) {
    probes[i] = ((i * 97) % maxDl) + 1;
  }
  const tPick0 = performance.now();
  let pickChecksum = 0;
  for (let i = 0; i < probes.length; i++) {
    pickChecksum += pickActiveChapterIdxLinear(chaptersRaw, probes[i]);
  }
  const tPick1 = performance.now();

  report.formatAndChapters = {
    defaultMode: {
      formatMs: ms(tChapRaw0 - tFmtRaw0),
      chapterExtractMs: ms(tChapRaw1 - tChapRaw0),
      totalMs: ms(tChapRaw1 - tFmtRaw0),
      displayLineCount: fmtRaw.lineCount,
      displayCharLength: fmtRaw.text.length,
      chapterCount: chaptersRaw.length,
      first5Chapters: chaptersRaw.slice(0, 5),
      last5Chapters: chaptersRaw.slice(-5),
    },
    compressedIndentedMode: {
      formatMs: ms(tChapComp0 - tFmtComp0),
      chapterExtractMs: ms(tChapComp1 - tChapComp0),
      totalMs: ms(tChapComp1 - tFmtComp0),
      displayLineCount: fmtComp.lineCount,
      displayCharLength: fmtComp.text.length,
      chapterCount: chaptersComp.length,
      first5Chapters: chaptersComp.slice(0, 5),
      last5Chapters: chaptersComp.slice(-5),
    },
    pickActiveChapter10kLinearMs: ms(tPick1 - tPick0),
    pickChecksum,
    memAfterFormat,
  };

  // 3. Full-text search (on default display lines, matching useAppSidebarSearch.ts)
  const displayLines = fmtRaw.lines;

  const tSP1 = performance.now();
  const spFreq = searchPlainTs(displayLines, "石昊", { caseSensitive: false, wholeWord: false, limit: SEARCH_RESULT_LIMIT });
  const tSP2 = performance.now();
  const spMed = searchPlainTs(displayLines, "荒天帝", { caseSensitive: false, wholeWord: false, limit: SEARCH_RESULT_LIMIT });
  const tSP3 = performance.now();
  const spMiss = searchPlainTs(displayLines, "不存在的绝世神通XYZ", { caseSensitive: false, wholeWord: false, limit: SEARCH_RESULT_LIMIT });
  const tSP4 = performance.now();

  const regexQuery1 = "第[一二三四五六七八九十百千0-9]+章";
  const regexQuery2 = "至尊骨|鲲鹏宝术|雷帝宝术";

  const tSR1 = performance.now();
  const sr1Buggy = searchRegexPerLineCompileTs(displayLines, regexQuery1, { caseSensitive: false, wholeWord: false, limit: SEARCH_RESULT_LIMIT });
  const tSR2 = performance.now();
  const sr1Hoisted = searchRegexHoistedTs(displayLines, regexQuery1, { caseSensitive: false, wholeWord: false, limit: SEARCH_RESULT_LIMIT });
  const tSR3 = performance.now();
  const sr2Buggy = searchRegexPerLineCompileTs(displayLines, regexQuery2, { caseSensitive: false, wholeWord: false, limit: SEARCH_RESULT_LIMIT });
  const tSR4 = performance.now();
  const sr2Hoisted = searchRegexHoistedTs(displayLines, regexQuery2, { caseSensitive: false, wholeWord: false, limit: SEARCH_RESULT_LIMIT });
  const tSR5 = performance.now();

  report.search = {
    plainFrequent_ShiHao: { ms: ms(tSP2 - tSP1), ...spFreq },
    plainMedium_HuangTianDi: { ms: ms(tSP3 - tSP2), ...spMed },
    plainMiss_FullScan: { ms: ms(tSP4 - tSP3), ...spMiss },
    regexChapters_PerLineCompileBug: { query: regexQuery1, ms: ms(tSR2 - tSR1), ...sr1Buggy },
    regexChapters_HoistedOnce: { query: regexQuery1, ms: ms(tSR3 - tSR2), ...sr1Hoisted },
    regexSkills_PerLineCompileBug: { query: regexQuery2, ms: ms(tSR4 - tSR3), ...sr2Buggy },
    regexSkills_HoistedOnce: { query: regexQuery2, ms: ms(tSR5 - tSR4), ...sr2Hoisted },
  };

  // 4. Custom Highlight Scan (50 terms)
  const highlightEntries = buildSortedHighlightEntries(HIGHLIGHT_TERMS_BY_INDEX, 8);
  const windowSlice = displayLines.slice(0, 3000);

  const tHlWinMonarch0 = performance.now();
  const hlWinMonarch = scanHighlightMonarchPerRule(windowSlice, highlightEntries);
  const tHlWinMonarch1 = performance.now();

  const tHlWinComb0 = performance.now();
  const hlWinComb = scanHighlightCombinedJs(windowSlice, highlightEntries);
  const tHlWinComb1 = performance.now();

  const tHlFullComb0 = performance.now();
  const hlFullComb = scanHighlightCombinedJs(displayLines, highlightEntries);
  const tHlFullComb1 = performance.now();

  // Also time Monarch per-rule on first 10,000 lines and extrapolate full-doc cost accurately
  const slice10k = displayLines.slice(0, 10000);
  const tHl10kMonarch0 = performance.now();
  const hl10kMonarch = scanHighlightMonarchPerRule(slice10k, highlightEntries);
  const tHl10kMonarch1 = performance.now();
  const charsIn10k = slice10k.reduce((a, b) => a + b.length, 0);
  const totalChars = fmtRaw.text.length;
  const estFullMonarchMs = ((tHl10kMonarch1 - tHl10kMonarch0) * totalChars) / Math.max(1, charsIn10k);

  report.highlight50Terms = {
    termCount: highlightEntries.length,
    window3k_MonarchPerRuleMs: ms(tHlWinMonarch1 - tHlWinMonarch0),
    window3k_MonarchSpans: hlWinMonarch.totalSpans,
    window3k_CombinedJsMs: ms(tHlWinComb1 - tHlWinComb0),
    window3k_CombinedSpans: hlWinComb.totalSpans,
    window3k_ExactMatch: hlWinMonarch.totalSpans === hlWinComb.totalSpans,
    slice10k_MonarchPerRuleMs: ms(tHl10kMonarch1 - tHl10kMonarch0),
    slice10k_MonarchSpans: hl10kMonarch.totalSpans,
    estimatedFullDoc_MonarchPerRuleMs: ms(estFullMonarchMs),
    fullDoc_CombinedJsMs: ms(tHlFullComb1 - tHlFullComb0),
    fullDoc_TotalSpans: hlFullComb.totalSpans,
    fullDoc_SampleSpans: hlFullComb.sample,
  };

  // 5. Synthetic EPUB conversion benchmark (JS jszip + cheerio)
  const tmpOutDir = path.join(os.tmpdir(), "colortxt-bench-epub-js");
  await fsp.rm(tmpOutDir, { recursive: true, force: true });
  await fsp.mkdir(tmpOutDir, { recursive: true });
  const tEpub0 = performance.now();
  const epubRes = await convertEpubJsBaseline(
    epubPath,
    path.join(tmpOutDir, "out.md"),
    path.join(tmpOutDir, "assets"),
  );
  const tEpub1 = performance.now();
  report.epubJsBaseline = {
    epubPath,
    convertMs: ms(tEpub1 - tEpub0),
    ...epubRes,
  };

  report.memEnd = memSnapshot();
  report._verify = {
    encoding,
    gbSampleBuf: gbSampleBuf.subarray(0, 65536),
    gbDetected,
    physicalLineCount: physicalLines.length,
    defaultDisplayLines: fmtRaw.lines,
    defaultChapters: chaptersRaw,
    compressedDisplayLines: fmtComp.lines,
    compressedChapters: chaptersComp,
    pickProbes: probes,
    pickChecksum,
    search: {
      plainFrequent_ShiHao: spFreq,
      plainMedium_HuangTianDi: spMed,
      plainMiss_FullScan: spMiss,
      regexChapters: sr1Hoisted,
      regexSkills: sr2Hoisted,
    },
    highlightWindow3k: hlWinComb,
    highlightFullDoc: hlFullComb,
  };
  return report;
}

// ============================================================================
// AFTER Benchmark Runner (calls rust/colortxt-native/index.cjs)
// ============================================================================
async function runAfterBench(bookPath, epubPath, beforeVerify = null) {
  const nativeLoaderPath = path.resolve(
    path.dirname(fileURLToPath(import.meta.url)),
    "../rust/colortxt-native/index.cjs",
  );
  if (!fs.existsSync(nativeLoaderPath)) {
    return { available: false, reason: `Not found: ${nativeLoaderPath}` };
  }
  const native = require(nativeLoaderPath);
  const report = {
    available: true,
    exportedKeys: Object.keys(native).sort(),
    memStart: memSnapshot(),
  };

  const verifyData = {};

  if (typeof native.getDocStoreStatus === "function") {
    report.statusBefore = native.getDocStoreStatus();
  }

  // Probe & run whichever native functions are exposed (aligned with rust-doc-core contract)
  if (typeof native.detectTextFileEncoding === "function") {
    const t0 = performance.now();
    const enc = await Promise.resolve(native.detectTextFileEncoding(bookPath, "zh-CN"));
    const t1 = performance.now();
    report.detectEncoding = { encoding: enc, ms: ms(t1 - t0) };
    verifyData.encoding = enc;
  }

  if (typeof native.detectEncodingFromSample === "function" && beforeVerify?.gbSampleBuf) {
    const t0 = performance.now();
    const gbEnc = native.detectEncodingFromSample(beforeVerify.gbSampleBuf, "zh-CN");
    const t1 = performance.now();
    report.gb18030SampleDetect = { detected: gbEnc, ms: ms(t1 - t0) };
    verifyData.gbDetected = gbEnc;
  }

  if (typeof native.openDocument === "function") {
    // Default mode (uncompressed)
    const t0 = performance.now();
    const openDefault = await Promise.resolve(
      native.openDocument(bookPath, {
        compressBlankLines: false,
        compressBlankKeepOneBlank: false,
        chapterTitleBlankMode: "before2After1",
        leadIndentFullWidth: false,
        minCharCount: 0,
      }),
    );
    const t1 = performance.now();
    const docId = openDefault.docId;

    // Fetch 3,000-line initial window slice + tail slice for equivalence
    const tSlice0 = performance.now();
    const slice = await Promise.resolve(native.getDisplaySlice(docId, 1, 3000));
    const tSlice1 = performance.now();
    const tailStart = Math.max(1, openDefault.displayLineCount - 2999);
    const tailSlice = await Promise.resolve(native.getDisplaySlice(docId, tailStart, 3000));
    const memAfterOpenAndSlice = memSnapshot();

    // Reformat in-memory (compressed + indented)
    const tRef0 = performance.now();
    const reformatComp = await Promise.resolve(
      native.reformatDocument(docId, {
        compressBlankLines: true,
        compressBlankKeepOneBlank: false,
        chapterTitleBlankMode: "before2After1",
        leadIndentFullWidth: true,
        minCharCount: 0,
      }),
    );
    const tRef1 = performance.now();
    const compHeadSlice = await Promise.resolve(native.getDisplaySlice(docId, 1, 500));

    // Reformat back to default for search & highlight equivalence
    await Promise.resolve(
      native.reformatDocument(docId, {
        compressBlankLines: false,
        compressBlankKeepOneBlank: false,
        chapterTitleBlankMode: "before2After1",
        leadIndentFullWidth: false,
        minCharCount: 0,
      }),
    );

    const searchReport = {};
    if (typeof native.searchDocument === "function") {
      const queries = [
        ["plainFrequent_ShiHao", { query: "石昊", caseSensitive: false, wholeWord: false, useRegex: false, editMode: false, limit: SEARCH_RESULT_LIMIT }],
        ["plainMedium_HuangTianDi", { query: "荒天帝", caseSensitive: false, wholeWord: false, useRegex: false, editMode: false, limit: SEARCH_RESULT_LIMIT }],
        ["plainMiss_FullScan", { query: "不存在的绝世神通XYZ", caseSensitive: false, wholeWord: false, useRegex: false, editMode: false, limit: SEARCH_RESULT_LIMIT }],
        ["regexChapters", { query: "第[一二三四五六七八九十百千0-9]+章", caseSensitive: false, wholeWord: false, useRegex: true, editMode: false, limit: SEARCH_RESULT_LIMIT }],
        ["regexSkills", { query: "至尊骨|鲲鹏宝术|雷帝宝术", caseSensitive: false, wholeWord: false, useRegex: true, editMode: false, limit: SEARCH_RESULT_LIMIT }],
      ];
      for (const [label, opts] of queries) {
        const ts0 = performance.now();
        const res = await Promise.resolve(native.searchDocument(docId, opts));
        const ts1 = performance.now();
        const items = Array.isArray(res) ? res : (res.hits ?? res.results ?? []);
        searchReport[label] = {
          ms: ms(ts1 - ts0),
          hitCount: items.length,
          truncated: Boolean(res?.truncated),
          sample: items.slice(0, 5),
        };
      }
    }

    const hlReport = {};
    const hlFn = native.highlightDocumentSlice ?? native.highlightSlice;
    if (typeof hlFn === "function") {
      const entries = buildSortedHighlightEntries(HIGHLIGHT_TERMS_BY_INDEX, 8).map((e) => ({
        phrase: e.phrase,
        colorIndex: e.colorIndex,
      }));
      const th0 = performance.now();
      const hlWin = await Promise.resolve(
        hlFn(docId, 1, 3000, entries, false),
      );
      const th1 = performance.now();
      const countLineSpans = (arr) => {
        if (!Array.isArray(arr)) return { total: 0, sample: [] };
        let total = 0;
        const sample = [];
        for (const item of arr) {
          if (item && Array.isArray(item.spans)) {
            total += item.spans.length;
            for (const s of item.spans) {
              if (sample.length < 10) {
                sample.push({ line: item.lineNumber, ...s });
              }
            }
          } else if (item) {
            total += 1;
            if (sample.length < 10) sample.push(item);
          }
        }
        return { total, sample };
      };
      const winStats = countLineSpans(hlWin);

      const th2 = performance.now();
      const hlFull = await Promise.resolve(
        hlFn(docId, 1, openDefault.displayLineCount, entries, false),
      );
      const th3 = performance.now();
      const fullStats = countLineSpans(hlFull);

      hlReport.window3kMs = ms(th1 - th0);
      hlReport.window3kSpans = winStats.total;
      hlReport.fullDocMs = ms(th3 - th2);
      hlReport.fullDocSpans = fullStats.total;
      hlReport.sampleSpans = fullStats.sample;
    }

    if (typeof native.closeDocument === "function") {
      native.closeDocument(docId);
    }

    verifyData.openDefault = openDefault;
    verifyData.reformatComp = reformatComp;
    verifyData.headSlice = slice.lines ?? [];
    verifyData.tailStart = tailStart;
    verifyData.tailSlice = tailSlice.lines ?? [];
    verifyData.compHeadSlice = compHeadSlice.lines ?? [];
    verifyData.search = searchReport;
    verifyData.highlight = hlReport;

    report.document = {
      openDefaultMs: ms(t1 - t0),
      encoding: openDefault.encoding,
      physicalLineCount: openDefault.physicalLineCount,
      displayLineCount: openDefault.displayLineCount,
      totalCharCount: openDefault.totalCharCount,
      chapterCount: openDefault.chapters?.length ?? 0,
      first5Chapters: openDefault.chapters?.slice(0, 5),
      last5Chapters: openDefault.chapters?.slice(-5),
      slice3kMs: ms(tSlice1 - tSlice0),
      slice3kLines: slice.lines?.length ?? 0,
      reformatCompMs: ms(tRef1 - tRef0),
      reformatCompDisplayLines: reformatComp.displayLineCount,
      reformatCompCharCount: reformatComp.totalCharCount,
      reformatCompChapterCount: reformatComp.chapters?.length ?? 0,
      memAfterOpenAndSlice,
    };
    report.search = searchReport;
    report.highlight50Terms = hlReport;
  }

  // Binary-search active chapter lookup benchmark (matching src/renderer/src/reader/chapterIndex.ts)
  if (beforeVerify?.defaultChapters && beforeVerify?.pickProbes) {
    const chList = beforeVerify.defaultChapters;
    const probes = beforeVerify.pickProbes;
    const pickBinary = (list, lineNumber) => {
      let lo = 0;
      let hi = list.length - 1;
      let right = -1;
      while (lo <= hi) {
        const mid = (lo + hi) >>> 1;
        if (list[mid].lineNumber <= lineNumber) {
          right = mid;
          lo = mid + 1;
        } else {
          hi = mid - 1;
        }
      }
      return right;
    };
    const tp0 = performance.now();
    let checksum = 0;
    for (let i = 0; i < probes.length; i++) {
      checksum += pickBinary(chList, probes[i]);
    }
    const tp1 = performance.now();
    report.pickActiveChapter10kBinaryMs = ms(tp1 - tp0);
    report.pickBinaryChecksum = checksum;
    verifyData.pickBinaryChecksum = checksum;
  }

  const epubFn =
    native.convertEpubToMarkdownNative ?? native.convertEpubFileToMarkdown;
  if (typeof epubFn === "function") {
    const tmpOutDir = path.join(os.tmpdir(), "colortxt-bench-epub-rust");
    await fsp.rm(tmpOutDir, { recursive: true, force: true });
    await fsp.mkdir(tmpOutDir, { recursive: true });
    const outMd = path.join(tmpOutDir, "out.md");
    const assetsDir = path.join(tmpOutDir, "out.Images");
    const te0 = performance.now();
    const res = await Promise.resolve(
      epubFn(epubPath, outMd, assetsDir, "out.Images"),
    );
    const te1 = performance.now();
    const mdContent = await fsp.readFile(outMd, "utf8").catch(() => "");
    const figPath = path.join(assetsDir, "fig1.png");
    const figBuf = await fsp.readFile(figPath).catch(() => null);
    report.epubRustNative = {
      convertMs: ms(te1 - te0),
      result: res,
      outputBytes: Buffer.byteLength(mdContent, "utf8"),
      hasFirstChapter: mdContent.includes("第1章 荒域风云（1）"),
      hasLastChapter: mdContent.includes("第200章 荒域风云（200）"),
      hasTocAnchors: mdContent.includes('<span id="toc_'),
      hasFootnoteAnchors:
        (mdContent.includes('(#fn_') || mdContent.includes('(#f_')) &&
        (mdContent.includes('<span id="fn_') || mdContent.includes('<span id="f_')) &&
        mdContent.includes('<span id="fr_'),
      extractedFig1MatchesPng: figBuf != null && figBuf.equals(TINY_PNG),
    };
    verifyData.epubRust = report.epubRustNative;
  }

  if (typeof native.getDocStoreStatus === "function") {
    report.statusAfter = native.getDocStoreStatus();
  }

  report.memEnd = memSnapshot();
  report._verify = verifyData;
  return report;
}

function runEquivalenceChecks(beforeV, afterV) {
  const checks = [];
  const check = (name, ok, detail) => {
    checks.push({ name, ok: Boolean(ok), ...(detail ? { detail } : {}) });
  };

  check("encoding_utf8", beforeV.encoding === afterV.encoding, `${beforeV.encoding} vs ${afterV.encoding}`);
  check("encoding_gb18030_sample", beforeV.gbDetected === afterV.gbDetected, `${beforeV.gbDetected} vs ${afterV.gbDetected}`);

  const od = afterV.openDefault;
  const rc = afterV.reformatComp;
  check("physical_line_count", beforeV.physicalLineCount === od.physicalLineCount, `${beforeV.physicalLineCount} vs ${od.physicalLineCount}`);
  check("default_display_line_count", beforeV.defaultDisplayLines.length === od.displayLineCount, `${beforeV.defaultDisplayLines.length} vs ${od.displayLineCount}`);
  check("compressed_display_line_count", beforeV.compressedDisplayLines.length === rc.displayLineCount, `${beforeV.compressedDisplayLines.length} vs ${rc.displayLineCount}`);

  // Verify ALL 2,101 default chapters
  let defChapDiff = null;
  if (beforeV.defaultChapters.length !== od.chapters.length) {
    defChapDiff = `count ${beforeV.defaultChapters.length} vs ${od.chapters.length}`;
  } else {
    for (let i = 0; i < beforeV.defaultChapters.length; i++) {
      const a = beforeV.defaultChapters[i];
      const b = od.chapters[i];
      if (a.title !== b.title || a.lineNumber !== b.lineNumber || a.charCount !== b.charCount) {
        defChapDiff = `idx ${i}: ${JSON.stringify(a)} vs ${JSON.stringify(b)}`;
        break;
      }
    }
  }
  check("all_2101_default_chapters_exact", defChapDiff == null, defChapDiff ?? `${od.chapters.length} chapters exact`);

  // Verify ALL 2,101 compressed+indented chapters
  let compChapDiff = null;
  if (beforeV.compressedChapters.length !== rc.chapters.length) {
    compChapDiff = `count ${beforeV.compressedChapters.length} vs ${rc.chapters.length}`;
  } else {
    for (let i = 0; i < beforeV.compressedChapters.length; i++) {
      const a = beforeV.compressedChapters[i];
      const b = rc.chapters[i];
      if (a.title !== b.title || a.lineNumber !== b.lineNumber || a.charCount !== b.charCount) {
        compChapDiff = `idx ${i}: ${JSON.stringify(a)} vs ${JSON.stringify(b)}`;
        break;
      }
    }
  }
  check("all_2101_compressed_chapters_exact", compChapDiff == null, compChapDiff ?? `${rc.chapters.length} chapters exact`);

  // Verify head 3k, tail 3k, and compressed head 500 slices line-by-line
  const diffLines = (jsLines, rustLines, offset0) => {
    if (rustLines.length !== Math.min(3000, jsLines.length - offset0) && rustLines.length !== 500) {
      return `len mismatch: ${rustLines.length}`;
    }
    for (let i = 0; i < rustLines.length; i++) {
      if (jsLines[offset0 + i] !== rustLines[i]) {
        return `line ${offset0 + i + 1}: js=${JSON.stringify(jsLines[offset0 + i])} vs rust=${JSON.stringify(rustLines[i])}`;
      }
    }
    return null;
  };
  const headDiff = diffLines(beforeV.defaultDisplayLines, afterV.headSlice, 0);
  const tailDiff = diffLines(beforeV.defaultDisplayLines, afterV.tailSlice, afterV.tailStart - 1);
  const compHeadDiff = diffLines(beforeV.compressedDisplayLines, afterV.compHeadSlice, 0);
  check("slice_default_head_3000_exact", headDiff == null, headDiff ?? "3000/3000 lines identical");
  check("slice_default_tail_3000_exact", tailDiff == null, tailDiff ?? "3000/3000 lines identical");
  check("slice_compressed_head_500_exact", compHeadDiff == null, compHeadDiff ?? "500/500 lines identical");

  // Verify active chapter binary search checksum
  check("pick_active_chapter_binary_exact", beforeV.pickChecksum === afterV.pickBinaryChecksum, `${beforeV.pickChecksum} vs ${afterV.pickBinaryChecksum}`);

  // Verify search hit counts and sample UTF-16 offsets
  for (const key of ["plainFrequent_ShiHao", "plainMedium_HuangTianDi", "plainMiss_FullScan", "regexChapters", "regexSkills"]) {
    const jsS = beforeV.search[key];
    const rsS = afterV.search[key];
    let diff = null;
    if (jsS.hitCount !== rsS.hitCount) {
      diff = `count ${jsS.hitCount} vs ${rsS.hitCount}`;
    } else {
      for (let i = 0; i < jsS.sample.length; i++) {
        const j = jsS.sample[i];
        const r = rsS.sample[i];
        if (j.line !== r.displayLine || j.start !== r.start || j.end !== r.end) {
          diff = `sample[${i}]: js=${JSON.stringify(j)} vs rust=${JSON.stringify({ line: r.displayLine, start: r.start, end: r.end })}`;
          break;
        }
      }
    }
    check(`search_${key}_exact`, diff == null, diff ?? `${rsS.hitCount} hits & UTF-16 offsets exact`);
  }

  // Verify highlight span counts and 1-based column + colorIndex parity
  check(
    "highlight_3k_span_count",
    beforeV.highlightWindow3k.totalSpans === afterV.highlight.window3kSpans,
    `${beforeV.highlightWindow3k.totalSpans} vs ${afterV.highlight.window3kSpans}`,
  );
  check(
    "highlight_full_span_count",
    beforeV.highlightFullDoc.totalSpans === afterV.highlight.fullDocSpans,
    `${beforeV.highlightFullDoc.totalSpans} vs ${afterV.highlight.fullDocSpans}`,
  );
  let hlSampleDiff = null;
  for (let i = 0; i < beforeV.highlightFullDoc.sample.length; i++) {
    const j = beforeV.highlightFullDoc.sample[i];
    const r = afterV.highlight.sampleSpans[i];
    if (
      !r ||
      j.line !== r.line ||
      j.start + 1 !== r.startColumn ||
      j.end + 1 !== r.endColumn ||
      j.colorIndex !== r.colorIndex
    ) {
      hlSampleDiff = `sample[${i}]: js=${JSON.stringify(j)} vs rust=${JSON.stringify(r)}`;
      break;
    }
  }
  check("highlight_sample_spans_utf16_1based_exact", hlSampleDiff == null, hlSampleDiff ?? "10/10 sample spans exact");

  // Verify synthetic 200-ch EPUB
  if (afterV.epubRust) {
    const e = afterV.epubRust;
    check(
      "epub_200ch_native_valid",
      e.hasFirstChapter && e.hasLastChapter && e.hasTocAnchors && e.hasFootnoteAnchors && e.extractedFig1MatchesPng,
      `chapters=${e.result?.chapterCount}, images=${e.result?.imageCount}, bytes=${e.outputBytes}`,
    );
  }

  return {
    allPassed: checks.every((c) => c.ok),
    passedCount: checks.filter((c) => c.ok).length,
    totalCount: checks.length,
    checks,
  };
}

async function main() {
  const args = parseArgs(process.argv);
  const epubPath = path.join(
    os.tmpdir(),
    `colortxt-bench-synthetic-${args.epubChapters}ch.epub`,
  );
  const tGen0 = performance.now();
  const epubMeta = await generateSyntheticChineseEpub(epubPath, args.epubChapters);
  const tGen1 = performance.now();

  const out = {
    timestamp: new Date().toISOString(),
    mode: args.mode,
    syntheticEpub: {
      path: epubPath,
      ...epubMeta,
      sizeMB: mb(epubMeta.sizeBytes),
      genMs: ms(tGen1 - tGen0),
    },
  };

  let beforeVerify = null;
  let afterVerify = null;

  if (args.mode === "before" || args.mode === "both") {
    const b = await runBeforeBench(args.book, epubPath);
    beforeVerify = b._verify;
    delete b._verify;
    out.before = b;
  }
  if (args.mode === "after" || args.mode === "both") {
    const a = await runAfterBench(args.book, epubPath, beforeVerify);
    afterVerify = a._verify;
    delete a._verify;
    out.after = a;
  }
  if (beforeVerify && afterVerify && out.after?.available) {
    out.equivalence = runEquivalenceChecks(beforeVerify, afterVerify);
  }

  const json = JSON.stringify(out, null, 2);
  if (args.jsonOut) {
    await fsp.writeFile(args.jsonOut, json, "utf8");
  }
  console.log(json);
  if (out.equivalence && !out.equivalence.allPassed) {
    process.exitCode = 1;
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
