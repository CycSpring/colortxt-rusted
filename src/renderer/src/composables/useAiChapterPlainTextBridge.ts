import { onMounted, onBeforeUnmount, type Ref } from "vue";
import type { Chapter } from "../chapter";
import {
  getChapterPlainTextByIndex,
  type ReaderLinesSource,
} from "../utils/currentChapterPlainText";
import type ReaderMain from "../components/ReaderMain.vue";

const CHAPTER_PLAIN_HARD_CAP = 512_000;

/**
 * 响应主进程 ragContext：按章节索引返回阅读器展示层正文切片。
 * 支持 Rust 滑动窗口大文档异步按需读取任意章节全文。
 */
export function useAiChapterPlainTextBridge(
  readerMainRef: Ref<InstanceType<typeof ReaderMain> | null>,
  chapters: Ref<Chapter[]>,
  options?: {
    getTotalDisplayLineCount?: () => number;
    getTransformedDisplaySliceAsync?: (
      startLine: number,
      lineCount: number,
    ) => Promise<{ lines: string[]; physicalLines: number[] } | null>;
  },
): void {
  let offRequest: (() => void) | undefined;

  onMounted(() => {
    offRequest = window.colorTxt.onChapterPlainRequest((payload) => {
      void (async () => {
        const max =
          typeof payload.maxChars === "number" && payload.maxChars > 0
            ? Math.min(payload.maxChars, CHAPTER_PLAIN_HARD_CAP)
            : CHAPTER_PLAIN_HARD_CAP;

        if (options?.getTransformedDisplaySliceAsync) {
          const list = chapters.value;
          const idx = Math.floor(payload.chapterIndex);
          if (idx >= 0 && idx < list.length) {
            const startLine = Math.max(1, Math.floor(list[idx]!.lineNumber));
            const totalLines =
              options.getTotalDisplayLineCount?.() ??
              readerMainRef.value?.getModelLineCount?.() ??
              0;
            const endLine =
              idx + 1 < list.length
                ? Math.max(startLine, Math.floor(list[idx + 1]!.lineNumber) - 1)
                : Math.max(startLine, totalLines);
            const slice = await options.getTransformedDisplaySliceAsync(
              startLine,
              Math.min(endLine - startLine + 1, 20_000),
            );
            if (slice) {
              let out = "";
              for (let i = 0; i < slice.lines.length; i += 1) {
                const piece = i === 0 ? slice.lines[i]! : `\n${slice.lines[i]!}`;
                if (out.length + piece.length > max) {
                  out += piece.slice(0, Math.max(0, max - out.length));
                  break;
                }
                out += piece;
              }
              window.colorTxt.replyChapterPlainText(payload.replyChannel, out);
              return;
            }
          }
        }

        const reader =
          readerMainRef.value as unknown as ReaderLinesSource | null;
        const text = getChapterPlainTextByIndex(
          reader,
          chapters.value,
          payload.chapterIndex,
          max,
        );
        window.colorTxt.replyChapterPlainText(payload.replyChannel, text);
      })();
    });
  });

  onBeforeUnmount(() => {
    offRequest?.();
    offRequest = undefined;
  });
}
