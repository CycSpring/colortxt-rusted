import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, it } from "node:test";
import {
  getNativeCore,
  getNativeCoreLoadedPath,
  getNativeCoreLoadError,
  isNativeCoreAvailable,
  normalizeNativeDecodeHttpOptions,
  normalizeNativeFormatOptions,
  resetNativeCoreCache,
} from "./nativeCore.ts";

const originalEnv = process.env.COLORTXT_NATIVE_PATH;

afterEach(() => {
  if (originalEnv === undefined) {
    delete process.env.COLORTXT_NATIVE_PATH;
  } else {
    process.env.COLORTXT_NATIVE_PATH = originalEnv;
  }
  resetNativeCoreCache();
});

describe("nativeCore loader", () => {
  it("loads a valid CJS addon via COLORTXT_NATIVE_PATH", () => {
    const tmp = mkdtempSync(path.join(os.tmpdir(), "colortxt-native-test-"));
    try {
      const mockCjs = path.join(tmp, "mock-native.cjs");
      writeFileSync(
        mockCjs,
        `module.exports = {
          detectEncodingFromSample: () => "utf8",
          openDocument: async () => ({ docId: 1 }),
          getDisplaySlice: () => ({ startLine: 1, lines: [], physicalLines: [], totalLines: 0 }),
          searchDocument: async () => ({ hits: [], truncated: false, invalidRegex: false }),
          closeDocument: () => true,
          getDocStoreStatus: () => ({ openDocCount: 0, openDocIds: [], nativeVersion: "mock", epubSupported: false }),
        };`,
        "utf8",
      );
      process.env.COLORTXT_NATIVE_PATH = mockCjs;
      resetNativeCoreCache();

      const addon = getNativeCore();
      assert.ok(addon);
      assert.equal(isNativeCoreAvailable(), true);
      assert.equal(getNativeCoreLoadError(), null);
      assert.equal(getNativeCoreLoadedPath(), path.resolve(mockCjs));
      assert.equal(addon.detectEncodingFromSample(Buffer.from("hi")), "utf8");
    } finally {
      rmSync(tmp, { recursive: true, force: true });
    }
  });

  it("rejects an invalid addon without crashing", () => {
    const tmp = mkdtempSync(path.join(os.tmpdir(), "colortxt-native-bad-"));
    try {
      const badCjs = path.join(tmp, "bad.cjs");
      writeFileSync(badCjs, `module.exports = { nope: true };`, "utf8");
      process.env.COLORTXT_NATIVE_PATH = badCjs;
      resetNativeCoreCache();

      // Even if a real addon exists in repo, badCjs is tried first and skipped;
      // verify calling getNativeCore() never throws.
      const loaded = getNativeCore();
      if (loaded) {
        assert.notEqual(getNativeCoreLoadedPath(), path.resolve(badCjs));
      } else {
        assert.ok(getNativeCoreLoadError()?.includes("missing expected exports"));
      }
    } finally {
      rmSync(tmp, { recursive: true, force: true });
    }
  });
});

describe("napi-rs Option<T> option normalizers", () => {
  it("never emits null on NativeDocumentFormatOptions or NativeDecodeHttpOptions", () => {
    const fmt = normalizeNativeFormatOptions(
      {
        encoding: null,
        locale: null,
        compressBlankLines: false,
        compressBlankKeepOneBlank: false,
        chapterTitleBlankMode: "before2After1",
        leadIndentFullWidth: false,
        replaceRuleBookName: null,
        replaceRuleBookOrigin: null,
        replaceRules: [
          {
            pattern: "foo",
            replacement: "bar",
            isRegex: false,
            scope: null,
            excludeScope: null,
          },
        ],
      },
      "zh-CN",
    );
    assert.equal("encoding" in fmt, false);
    assert.equal(fmt.locale, "zh-CN");
    assert.equal("replaceRuleBookName" in fmt, false);
    assert.equal("replaceRuleBookOrigin" in fmt, false);
    for (const value of Object.values(fmt)) {
      assert.notEqual(value, null);
    }
    assert.ok(fmt.replaceRules && fmt.replaceRules.length === 1);
    for (const value of Object.values(fmt.replaceRules[0]!)) {
      assert.notEqual(value, null);
    }

    const httpOpts = normalizeNativeDecodeHttpOptions({
      charset: undefined,
      contentType: null,
      locale: undefined,
    });
    assert.deepEqual(httpOpts, {});
  });

  it("round-trips openDocument, reformatDocument, mapLine, search, highlight, and decodeHttpResponseBody against real colortxt-native", async () => {
    delete process.env.COLORTXT_NATIVE_PATH;
    resetNativeCoreCache();
    const addon = getNativeCore();
    if (!addon) return;

    const tmp = mkdtempSync(path.join(os.tmpdir(), "colortxt-native-rt-"));
    let docId: number | null = null;
    try {
      const sampleTxt = path.join(tmp, "sample.txt");
      writeFileSync(
        sampleTxt,
        "第一章 初入大荒\n\n石昊走进石村。\n\n第二章 鲲鹏宝术\n\n荒天帝无敌。\n",
        "utf8",
      );

      const openOpts = normalizeNativeFormatOptions(
        {
          compressBlankLines: false,
          compressBlankKeepOneBlank: false,
          chapterTitleBlankMode: "before2After1",
          leadIndentFullWidth: false,
          replaceRules: [
            {
              pattern: "无敌",
              replacement: "举世无双",
              isRegex: false,
              scope: null,
              excludeScope: null,
            },
          ],
        },
        "zh-CN",
      );
      const opened = await addon.openDocument(sampleTxt, openOpts);
      docId = opened.docId;
      assert.equal(opened.encoding, "utf8");
      assert.equal(opened.chapters.length, 2);
      assert.equal(opened.chapters[0]?.title, "第一章 初入大荒");

      const slice = addon.getDisplaySlice(docId, 1, 10);
      assert.ok(slice.lines.some((l) => l.includes("举世无双")));

      const reformatOpts = normalizeNativeFormatOptions(
        {
          compressBlankLines: true,
          compressBlankKeepOneBlank: false,
          chapterTitleBlankMode: "before2After1",
          leadIndentFullWidth: true,
        },
        "zh-CN",
      );
      const reformatted = await addon.reformatDocument(docId, reformatOpts);
      assert.equal(reformatted.chapters.length, 2);

      const mapped = addon.mapPhysicalToDisplay(docId, 1, undefined);
      assert.ok(mapped.displayLine >= 1);
      assert.equal(addon.mapDisplayToPhysical(docId, mapped.displayLine), 1);

      const searchRes = await addon.searchDocument(docId, {
        query: "石昊",
        caseSensitive: false,
        wholeWord: false,
        useRegex: false,
        editMode: false,
        limit: 100,
      });
      assert.equal(searchRes.invalidRegex, false);
      assert.equal(searchRes.hits.length, 1);

      const hl = await addon.highlightDocumentSlice(
        docId,
        1,
        20,
        [{ phrase: "石昊", colorIndex: 0 }],
        false,
      );
      assert.equal(hl.length, 1);

      const encSample = addon.detectEncodingFromSample(
        Buffer.from("石昊", "utf8"),
        undefined,
      );
      assert.equal(encSample, "utf8");
      const encFile = await addon.detectTextFileEncoding(sampleTxt, undefined);
      assert.equal(encFile, "utf8");
      const decodedHttp = addon.decodeHttpResponseBody(
        Buffer.from("<p>石村</p>", "utf8"),
        normalizeNativeDecodeHttpOptions({ contentType: null }),
      );
      assert.equal(decodedHttp, "<p>石村</p>");
    } finally {
      if (docId != null) {
        addon.closeDocument(docId);
      }
      rmSync(tmp, { recursive: true, force: true });
    }
  });
});
