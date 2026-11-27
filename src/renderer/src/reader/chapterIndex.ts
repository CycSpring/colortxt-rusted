import type { Chapter } from "../chapter";

type MonotonicCacheEntry = {
  len: number;
  firstLine: number;
  lastLine: number;
  monotonic: boolean;
};

const monotonicLineCache = new WeakMap<readonly Chapter[], MonotonicCacheEntry>();

function isMonotonicByLineNumber(list: readonly Chapter[]): boolean {
  const len = list.length;
  if (len <= 1) return true;
  const firstLine = list[0]!.lineNumber;
  const lastLine = list[len - 1]!.lineNumber;
  const cached = monotonicLineCache.get(list);
  if (
    cached &&
    cached.len === len &&
    cached.firstLine === firstLine &&
    cached.lastLine === lastLine
  ) {
    return cached.monotonic;
  }
  let monotonic = true;
  let prev = firstLine;
  for (let i = 1; i < len; i++) {
    const cur = list[i]!.lineNumber;
    if (cur < prev) {
      monotonic = false;
      break;
    }
    prev = cur;
  }
  monotonicLineCache.set(list, { len, firstLine, lastLine, monotonic });
  return monotonic;
}

function pickActiveChapterIdxLinear(
  list: readonly Chapter[],
  lineNumber: number,
): number {
  let bestIdx = -1;
  let bestLine = -1;
  let bestOrder = -1;

  for (let i = 0; i < list.length; i++) {
    const ch = list[i]!;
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

/**
 * 根据当前视口行号，查找所属章节下标。
 * 取 `lineNumber ≤ probe` 中展示行最大者；同行多节时取 `tocOrder` 更大（更深）的一条。
 * 章节按 `lineNumber` 单调不减时走 O(log N) 二分，乱序回退线性扫描。
 */
export function pickActiveChapterIdx(
  list: readonly Chapter[],
  lineNumber: number,
): number {
  const len = list.length;
  if (len === 0) return -1;

  if (!isMonotonicByLineNumber(list)) {
    return pickActiveChapterIdxLinear(list, lineNumber);
  }

  // 二分查找最后一个 lineNumber <= probe 的下标
  let lo = 0;
  let hi = len - 1;
  let right = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >>> 1;
    if (list[mid]!.lineNumber <= lineNumber) {
      right = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }

  if (right < 0) return -1;
  const targetLine = list[right]!.lineNumber;
  if (targetLine <= -1) return -1;

  // 同行多节处于连续区间 [left..right]，保持与原线性扫描完全一致的 tocOrder 决胜规则
  let left = right;
  while (left > 0 && list[left - 1]!.lineNumber === targetLine) {
    left -= 1;
  }

  let bestIdx = -1;
  let bestOrder = -1;
  for (let i = left; i <= right; i++) {
    const order = list[i]!.tocOrder ?? i;
    if (bestIdx === -1 || order > bestOrder) {
      bestOrder = order;
      bestIdx = i;
    }
  }

  return bestIdx;
}
