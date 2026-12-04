import type {
  AIEmbeddingEndpoint,
  AIEmbeddingRetryReason,
  AIEmbeddingRetryStatusEvent,
  RemoteEmbeddingEncodingFormat,
} from "@shared/aiTypes";

/** 远程嵌入请求所需的端点配置（兼容完整 AIEmbeddingEndpoint 与测试/探测草稿） */
export type RemoteEmbeddingRequestEndpoint = Pick<
  AIEmbeddingEndpoint,
  "baseUrl" | "apiKey" | "remoteModel"
> &
  Partial<
    Pick<
      AIEmbeddingEndpoint,
      | "dimension"
      | "remoteEmbedMaxQpm"
      | "remoteEmbedDelayMs"
      | "remoteEmbedMaxRetries"
      | "remoteEmbedTimeoutMs"
      | "remoteEmbedEncodingFormat"
      | "remoteEmbedSendDimensions"
    >
  >;

export interface RemoteEmbeddingClock {
  now: () => number;
  sleep: (ms: number, signal?: AbortSignal) => Promise<void>;
  random: () => number;
}

export interface RemoteEmbeddingPostOptions {
  signal?: AbortSignal;
  requestId?: number | null;
  onRetryStatus?: (event: AIEmbeddingRetryStatusEvent) => void;
  /** 是否允许在请求体中附带 dimensions（默认遵循 endpoint.remoteEmbedSendDimensions） */
  allowSendDimensions?: boolean;
  /** 注入自定义 URL 解析（主进程传入 openAiCompatEmbeddingsUrl） */
  resolveEmbeddingsUrl?: (baseUrl: string) => string;
  /** 注入自定义认证头设置（主进程传入 applyOpenAiCompatAuthHeaders） */
  applyAuthHeaders?: (
    headers: Record<string, string>,
    baseUrl: string,
    apiKey: string,
  ) => void;
  /** 注入自定义 rate limiter（默认使用进程级共享 limiter） */
  rateLimiter?: EndpointRateLimiter;
  /** 注入自定义 fetch（供单测 mock） */
  fetchImpl?: typeof fetch;
  /** 注入自定义时钟/睡眠/随机数（供单测加速与确定性验证） */
  clock?: Partial<RemoteEmbeddingClock>;
}

const DEFAULT_MAX_RETRIES = 5;
const DEFAULT_TIMEOUT_MS = 60_000;
const DEFAULT_ENCODING_FORMAT: RemoteEmbeddingEncodingFormat = "float";
const BACKOFF_BASE_MS = 2_000;
const QPM_429_MIN_BACKOFF_MS = 3_000;
const BACKOFF_CAP_MS = 30_000;
const RETRY_AFTER_CAP_MS = 120_000;

export function createAbortError(message = "Aborted"): Error {
  const err = new Error(message);
  err.name = "AbortError";
  return err;
}

export function isAbortError(err: unknown): boolean {
  if (!err || typeof err !== "object") return false;
  const e = err as { name?: string; code?: string };
  return e.name === "AbortError" || e.code === "ABORT_ERR";
}

/** 可中断的睡眠：若 signal 已中止或等待期间中止，立即清理定时器并抛 AbortError */
export function sleepAbortable(
  ms: number,
  signal?: AbortSignal,
): Promise<void> {
  if (signal?.aborted) {
    return Promise.reject(createAbortError());
  }
  const wait = Math.max(0, Math.ceil(ms));
  if (wait <= 0) return Promise.resolve();

  return new Promise<void>((resolve, reject) => {
    const onAbort = () => {
      clearTimeout(timer);
      reject(createAbortError());
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, wait);
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

const DEFAULT_CLOCK: RemoteEmbeddingClock = {
  now: () => Date.now(),
  sleep: sleepAbortable,
  random: () => Math.random(),
};

function defaultEmbeddingsUrl(baseUrl: string): string {
  const b = baseUrl.trim().replace(/\/+$/, "");
  if (!b) return "";
  if (/\/embeddings$/i.test(b)) return b;
  return `${b}/embeddings`;
}

function defaultApplyAuthHeaders(
  headers: Record<string, string>,
  baseUrl: string,
  apiKey: string,
): void {
  const key = apiKey.trim();
  if (!key) return;
  const u = baseUrl.trim().toLowerCase();
  if (u.includes("xiaomimimo.com") || u.includes("mimo.mi.com")) {
    headers["api-key"] = key;
    return;
  }
  headers.Authorization = `Bearer ${key}`;
}

export function computeEffectiveSpacingMs(
  maxQpmRaw: number | undefined,
  delayMsRaw: number | undefined,
): number {
  const maxQpm =
    typeof maxQpmRaw === "number" && Number.isFinite(maxQpmRaw)
      ? Math.min(6000, Math.max(0, Math.trunc(maxQpmRaw)))
      : 0;
  const delayMs =
    typeof delayMsRaw === "number" && Number.isFinite(delayMsRaw)
      ? Math.min(60_000, Math.max(0, Math.trunc(delayMsRaw)))
      : 0;
  const qpmSpacing = maxQpm > 0 ? Math.ceil(60_000 / maxQpm) : 0;
  return Math.max(delayMs, qpmSpacing);
}

interface EndpointLimiterSlot {
  tail: Promise<void>;
  lastDispatchAt: number | null;
}

/** 按规范化 endpoint key 串行排队的 QPM / 批间间隔限速器（跨 IPC 调用持久化） */
export interface EndpointRateLimiter {
  acquire: (
    endpointKey: string,
    spacingMs: number,
    signal?: AbortSignal,
  ) => Promise<void>;
  reset: () => void;
}

export function createEndpointRateLimiter(
  clockOverrides?: Partial<Pick<RemoteEmbeddingClock, "now" | "sleep">>,
): EndpointRateLimiter {
  const now = clockOverrides?.now ?? DEFAULT_CLOCK.now;
  const sleep = clockOverrides?.sleep ?? DEFAULT_CLOCK.sleep;
  const slots = new Map<string, EndpointLimiterSlot>();

  return {
    async acquire(
      endpointKey: string,
      spacingMs: number,
      signal?: AbortSignal,
    ): Promise<void> {
      if (signal?.aborted) throw createAbortError();
      const effectiveSpacing = Math.max(0, Math.ceil(spacingMs));
      const key = endpointKey.trim().toLowerCase();
      if (!key) return;

      let slot = slots.get(key);
      if (!slot) {
        slot = { tail: Promise.resolve(), lastDispatchAt: null };
        slots.set(key, slot);
      }

      if (effectiveSpacing <= 0) {
        slot.lastDispatchAt = now();
        return;
      }

      const prevTail = slot.tail;
      let releaseNext!: () => void;
      const myTail = new Promise<void>((resolve) => {
        releaseNext = resolve;
      });
      slot.tail = myTail;

      let prevSettled = false;
      try {
        if (signal) {
          await new Promise<void>((resolve, reject) => {
            if (signal.aborted) {
              reject(createAbortError());
              return;
            }
            const onAbort = () => reject(createAbortError());
            signal.addEventListener("abort", onAbort, { once: true });
            prevTail.then(() => {
              prevSettled = true;
              signal.removeEventListener("abort", onAbort);
              resolve();
            });
          });
        } else {
          await prevTail;
          prevSettled = true;
        }

        if (signal?.aborted) throw createAbortError();

        if (slot.lastDispatchAt !== null) {
          const elapsed = now() - slot.lastDispatchAt;
          const remaining = effectiveSpacing - elapsed;
          if (remaining > 0) {
            await sleep(remaining, signal);
          }
        }

        if (signal?.aborted) throw createAbortError();
        slot.lastDispatchAt = now();
      } finally {
        if (prevSettled) {
          releaseNext();
        } else {
          void prevTail.then(() => releaseNext());
        }
      }
    },
    reset(): void {
      slots.clear();
    },
  };
}

/** 主进程全局共享限速器：确保连续 IPC 调用与并发查询遵守同一端点的 QPM / 间隔配置 */
export const sharedEmbeddingRateLimiter: EndpointRateLimiter =
  createEndpointRateLimiter();

export function resetSharedEmbeddingRateLimiterForTests(): void {
  sharedEmbeddingRateLimiter.reset();
}

/** 将 OpenAI 兼容 `encoding_format: "base64"` 返回的 IEEE-754 LE float32 解码为 `number[]` */
export function decodeBase64Float32Vector(b64: string): number[] {
  const cleaned = b64.trim();
  if (!cleaned) {
    throw new Error("Embedding base64 向量为空");
  }
  const buf = Buffer.from(cleaned, "base64");
  if (buf.byteLength === 0 || buf.byteLength % 4 !== 0) {
    throw new Error(
      `Embedding base64 向量字节长度无效 (${buf.byteLength} bytes)`,
    );
  }
  const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  const count = buf.byteLength / 4;
  const out = new Array<number>(count);
  for (let i = 0; i < count; i++) {
    out[i] = view.getFloat32(i * 4, true);
  }
  return out;
}

export function parseEmbeddingVectors(json: {
  data?: Array<{ index?: number; embedding?: number[] | string }>;
}): number[][] {
  if (!Array.isArray(json.data) || json.data.length === 0) return [];
  const indexed = json.data.map((row, pos) => ({
    row,
    order:
      typeof row?.index === "number" && Number.isFinite(row.index)
        ? row.index
        : pos,
    pos,
  }));
  indexed.sort((a, b) => a.order - b.order || a.pos - b.pos);

  const out: number[][] = [];
  for (const { row } of indexed) {
    if (!row) continue;
    if (Array.isArray(row.embedding)) {
      const nums = row.embedding.filter(
        (x): x is number => typeof x === "number" && Number.isFinite(x),
      );
      if (nums.length > 0) out.push(nums);
    } else if (typeof row.embedding === "string") {
      out.push(decodeBase64Float32Vector(row.embedding));
    }
  }
  return out;
}

function normalizeEmbeddingModelId(id: string): string {
  return id.trim().toLowerCase();
}

/** 响应 model 与请求 model 是否指向同一模型（兼容 provider/ 前缀差异） */
export function embeddingModelIdsMatch(
  requested: string,
  returned: string,
): boolean {
  const a = normalizeEmbeddingModelId(requested);
  const b = normalizeEmbeddingModelId(returned);
  if (!a || !b) return true;
  if (a === b) return true;
  const aTail = a.split("/").pop() ?? a;
  const bTail = b.split("/").pop() ?? b;
  return aTail === bTail;
}

export function assertEmbeddingResponseModel(
  requestedModel: string,
  responseModel: string | undefined,
): void {
  const req = requestedModel.trim();
  const ret = responseModel?.trim() ?? "";
  if (!req || !ret) return;
  if (!embeddingModelIdsMatch(req, ret)) {
    throw new Error(
      `接口返回模型「${ret}」与请求的「${req}」不一致，可能不是嵌入模型或已被服务端替换`,
    );
  }
}

export function vectorsNearlyEqual(a: number[], b: number[]): boolean {
  if (a.length !== b.length || a.length === 0) return false;
  for (let i = 0; i < a.length; i++) {
    if (Math.abs(a[i]! - b[i]!) > 1e-5) return false;
  }
  return true;
}

/** 解析 HTTP `Retry-After` 头（秒数或 HTTP 日期），返回等待毫秒数；无效返回 null */
export function parseRetryAfterMs(
  headerValue: string | null | undefined,
  nowMs: number = Date.now(),
): number | null {
  if (!headerValue) return null;
  const trimmed = headerValue.trim();
  if (!trimmed) return null;

  if (/^\d+(?:\.\d+)?$/.test(trimmed)) {
    const secs = Number(trimmed);
    if (!Number.isFinite(secs) || secs < 0) return null;
    return Math.min(RETRY_AFTER_CAP_MS, Math.ceil(secs * 1000));
  }

  const targetMs = Date.parse(trimmed);
  if (Number.isFinite(targetMs)) {
    const diff = targetMs - nowMs;
    if (diff <= 0) return 0;
    return Math.min(RETRY_AFTER_CAP_MS, Math.ceil(diff));
  }
  return null;
}

export function isRetryableHttpStatus(status: number): boolean {
  return status === 429 || status === 408 || (status >= 500 && status <= 599);
}

function isQpmOrRateLimitBody(bodyText: string): boolean {
  const lower = bodyText.toLowerCase();
  return (
    lower.includes("qpm") ||
    lower.includes("ratelimit") ||
    lower.includes("rate limit") ||
    lower.includes("too many requests") ||
    lower.includes("请求过于频繁")
  );
}

export function computeRetryDelayMs(opts: {
  attemptIndex: number;
  httpStatus: number | null;
  bodyText?: string;
  retryAfterMs?: number | null;
  random?: () => number;
}): number {
  if (
    typeof opts.retryAfterMs === "number" &&
    Number.isFinite(opts.retryAfterMs) &&
    opts.retryAfterMs >= 0
  ) {
    return Math.min(RETRY_AFTER_CAP_MS, Math.ceil(opts.retryAfterMs));
  }
  const attempt = Math.max(0, Math.trunc(opts.attemptIndex));
  let base = Math.min(BACKOFF_CAP_MS, BACKOFF_BASE_MS * Math.pow(2, attempt));
  if (
    opts.httpStatus === 429 &&
    isQpmOrRateLimitBody(opts.bodyText ?? "") &&
    base < QPM_429_MIN_BACKOFF_MS
  ) {
    base = QPM_429_MIN_BACKOFF_MS;
  }
  const rand = opts.random ? opts.random() : Math.random();
  const clampedRand = Number.isFinite(rand) ? Math.min(1, Math.max(0, rand)) : 0;
  const jitter = Math.round(base * 0.2 * clampedRand);
  return Math.min(BACKOFF_CAP_MS, base + jitter);
}

interface ParsedErrorDetails {
  reason: string;
  message: string;
  metadataReason: string;
  combinedLower: string;
  summary: string;
}

function extractHttpErrorDetails(bodyText: string): ParsedErrorDetails {
  const rawTrimmed = bodyText.trim();
  let reason = "";
  let message = "";
  let metadataReason = "";

  if (rawTrimmed.startsWith("{")) {
    try {
      const parsed = JSON.parse(rawTrimmed) as Record<string, unknown>;
      if (typeof parsed.reason === "string") reason = parsed.reason.trim();
      if (typeof parsed.message === "string") message = parsed.message.trim();
      if (parsed.metadata && typeof parsed.metadata === "object") {
        const meta = parsed.metadata as Record<string, unknown>;
        if (typeof meta.reason === "string") {
          metadataReason = meta.reason.trim();
        }
      }
      if (parsed.error && typeof parsed.error === "object") {
        const errObj = parsed.error as Record<string, unknown>;
        if (!message && typeof errObj.message === "string") {
          message = errObj.message.trim();
        }
        if (!reason && typeof errObj.code === "string") {
          reason = errObj.code.trim();
        }
        if (!reason && typeof errObj.type === "string") {
          reason = errObj.type.trim();
        }
      }
    } catch {
      // fallback to raw text
    }
  }

  const parts = [message, reason, metadataReason].filter(Boolean);
  const summary =
    parts.length > 0 ? parts.join(" / ") : rawTrimmed.slice(0, 300);
  const combinedLower = `${rawTrimmed} ${summary}`.toLowerCase();
  return { reason, message, metadataReason, combinedLower, summary };
}

/** 将远程嵌入 HTTP 错误格式化为面向用户的清晰中文错误文案 */
export function formatEmbeddingHttpError(
  status: number,
  bodyText: string,
  retriesDone = 0,
): string {
  const details = extractHttpErrorDetails(bodyText);
  const detailSuffix = details.summary ? `：${details.summary}` : "";
  const retrySuffix =
    retriesDone > 0 ? `（已自动重试 ${retriesDone} 次仍失败）` : "";

  if (
    status === 429 ||
    details.combinedLower.includes("ratelimitexceeded") ||
    details.combinedLower.includes("qpm limit exceeded")
  ) {
    return (
      `向量接口触发请求频率限制（HTTP ${status}${detailSuffix}）${retrySuffix}。` +
      `建议在「设置 → 向量模型」中适当调大「分块目标 Token」或「单次嵌入条数」以减少总请求数，` +
      `并设置「每分钟请求上限（QPM）」、「批间请求间隔」或增加「自动重试次数」。`
    );
  }

  if (
    status === 401 ||
    details.combinedLower.includes("invalidtoken") ||
    details.combinedLower.includes("invalid_api_key") ||
    details.combinedLower.includes("令牌验证失败") ||
    details.combinedLower.includes("无效的token")
  ) {
    return (
      `向量接口鉴权失败（HTTP ${status}${detailSuffix}）。请检查 API 密钥是否正确、完整或已过期。`
    );
  }

  if (
    status === 403 ||
    details.combinedLower.includes("modelnotallowed") ||
    details.combinedLower.includes("model_not_allowed")
  ) {
    return (
      `向量接口拒绝访问（HTTP ${status}${detailSuffix}）。` +
      `请检查模型 ID 是否填写了完整前缀（例如 BAAI/bge-m3），以及当前 API Key 是否具备该模型的调用权限。`
    );
  }

  if (status === 400 && /dimensions?/i.test(details.combinedLower)) {
    return (
      `向量接口参数不支持（HTTP 400${detailSuffix}）。` +
      `该模型可能为固定维度且不支持自定义 dimensions，请在「设置 → 向量模型」中关闭「请求体传递 dimensions」后重试。`
    );
  }

  return `Embedding HTTP ${status}${retrySuffix}: ${details.summary || bodyText.slice(0, 400)}`;
}

function isTransientNetworkError(err: unknown): boolean {
  if (isAbortError(err)) return false;
  if (!(err instanceof Error)) return false;
  if (err instanceof TypeError) return true;
  const code = (err as { code?: string; cause?: { code?: string } }).code ??
    (err as { cause?: { code?: string } }).cause?.code ??
    "";
  if (
    typeof code === "string" &&
    /^(ECONNRESET|ECONNREFUSED|ETIMEDOUT|EAI_AGAIN|ENOTFOUND|EPIPE|EHOSTUNREACH|UND_ERR_)/i.test(
      code,
    )
  ) {
    return true;
  }
  const msg = err.message.toLowerCase();
  return (
    msg.includes("fetch failed") ||
    msg.includes("network") ||
    msg.includes("socket hang up") ||
    msg.includes("econnreset") ||
    msg.includes("etimedout") ||
    msg.includes("eai_again")
  );
}

function formatRetryWaitMessage(
  reason: AIEmbeddingRetryReason,
  httpStatus: number | null,
  delayMs: number,
  attempt: number,
  maxRetries: number,
): string {
  const waitText =
    delayMs >= 1000
      ? `${Math.max(1, Math.ceil(delayMs / 1000))}s`
      : `${Math.max(0, Math.ceil(delayMs))}ms`;
  switch (reason) {
    case "rate_limit":
      return `触发限流 (${httpStatus ?? 429})，等待 ${waitText} 后重试 (${attempt}/${maxRetries})…`;
    case "timeout":
      return `请求超时${httpStatus ? ` (${httpStatus})` : ""}，等待 ${waitText} 后重试 (${attempt}/${maxRetries})…`;
    case "server_error":
      return `服务端暂时异常 (${httpStatus ?? 500})，等待 ${waitText} 后重试 (${attempt}/${maxRetries})…`;
    default:
      return `网络瞬时异常，等待 ${waitText} 后重试 (${attempt}/${maxRetries})…`;
  }
}

/** 构造远程 `/embeddings` JSON 请求体 */
export function buildRemoteEmbeddingRequestBody(
  endpoint: RemoteEmbeddingRequestEndpoint,
  batch: string[],
  allowSendDimensions = true,
): Record<string, unknown> {
  const encodingFormat: RemoteEmbeddingEncodingFormat =
    endpoint.remoteEmbedEncodingFormat === "auto" ||
    endpoint.remoteEmbedEncodingFormat === "float" ||
    endpoint.remoteEmbedEncodingFormat === "base64"
      ? endpoint.remoteEmbedEncodingFormat
      : DEFAULT_ENCODING_FORMAT;

  const body: Record<string, unknown> = {
    model: endpoint.remoteModel,
    input: batch.length === 1 ? batch[0] : batch,
  };

  if (encodingFormat === "float" || encodingFormat === "base64") {
    body.encoding_format = encodingFormat;
  }

  if (
    allowSendDimensions &&
    endpoint.remoteEmbedSendDimensions === true &&
    typeof endpoint.dimension === "number" &&
    Number.isFinite(endpoint.dimension) &&
    endpoint.dimension > 0
  ) {
    body.dimensions = Math.trunc(endpoint.dimension);
  }

  return body;
}

/** 带 QPM/间隔限速、超时控制、429/5xx 指数退避重试与 base64 解码的远程嵌入请求 */
export async function postRemoteEmbeddingWithRetry(
  endpoint: RemoteEmbeddingRequestEndpoint,
  batch: string[],
  options: RemoteEmbeddingPostOptions = {},
): Promise<number[][]> {
  if (batch.length === 0) return [];

  const signal = options.signal;
  if (signal?.aborted) throw createAbortError();

  const resolveUrl = options.resolveEmbeddingsUrl ?? defaultEmbeddingsUrl;
  const applyAuth = options.applyAuthHeaders ?? defaultApplyAuthHeaders;
  const limiter = options.rateLimiter ?? sharedEmbeddingRateLimiter;
  const fetchFn = options.fetchImpl ?? fetch;
  const now = options.clock?.now ?? DEFAULT_CLOCK.now;
  const sleep = options.clock?.sleep ?? DEFAULT_CLOCK.sleep;
  const random = options.clock?.random ?? DEFAULT_CLOCK.random;

  const url = resolveUrl(endpoint.baseUrl);
  if (!url) throw new Error("缺少接口地址");

  const maxRetries =
    typeof endpoint.remoteEmbedMaxRetries === "number" &&
    Number.isFinite(endpoint.remoteEmbedMaxRetries)
      ? Math.min(12, Math.max(0, Math.trunc(endpoint.remoteEmbedMaxRetries)))
      : DEFAULT_MAX_RETRIES;

  const timeoutMs =
    typeof endpoint.remoteEmbedTimeoutMs === "number" &&
    Number.isFinite(endpoint.remoteEmbedTimeoutMs)
      ? Math.min(300_000, Math.max(5_000, Math.trunc(endpoint.remoteEmbedTimeoutMs)))
      : DEFAULT_TIMEOUT_MS;

  const spacingMs = computeEffectiveSpacingMs(
    endpoint.remoteEmbedMaxQpm,
    endpoint.remoteEmbedDelayMs,
  );

  const headers: Record<string, string> = {
    "Content-Type": "application/json",
  };
  applyAuth(headers, endpoint.baseUrl, endpoint.apiKey);

  const bodyObj = buildRemoteEmbeddingRequestBody(
    endpoint,
    batch,
    options.allowSendDimensions !== false,
  );
  const bodyJson = JSON.stringify(bodyObj);

  const requestId = options.requestId ?? null;
  let emittedWaiting = false;

  const emitClearedIfNeeded = () => {
    if (!emittedWaiting) return;
    emittedWaiting = false;
    options.onRetryStatus?.({
      requestId,
      phase: "cleared",
      attempt: 0,
      maxRetries,
      delayMs: 0,
      httpStatus: null,
      reason: "",
      message: "",
    });
  };

  try {
    for (let attempt = 0; ; attempt++) {
      if (signal?.aborted) throw createAbortError();

      await limiter.acquire(url, spacingMs, signal);
      if (signal?.aborted) throw createAbortError();

      const attemptAc = new AbortController();
      let timedOut = false;
      const onCallerAbort = () => {
        attemptAc.abort(signal?.reason);
      };
      signal?.addEventListener("abort", onCallerAbort, { once: true });
      const timeoutTimer = setTimeout(() => {
        timedOut = true;
        attemptAc.abort(new Error("Embedding request timed out"));
      }, timeoutMs);

      let res: Response;
      try {
        res = await fetchFn(url, {
          method: "POST",
          headers,
          body: bodyJson,
          signal: attemptAc.signal,
        });
      } catch (err) {
        clearTimeout(timeoutTimer);
        signal?.removeEventListener("abort", onCallerAbort);

        if (signal?.aborted) {
          throw createAbortError();
        }

        const retryable = timedOut || isTransientNetworkError(err);
        if (retryable && attempt < maxRetries) {
          const reason: AIEmbeddingRetryReason = timedOut
            ? "timeout"
            : "network_error";
          const delayMs = computeRetryDelayMs({
            attemptIndex: attempt,
            httpStatus: null,
            random,
          });
          emittedWaiting = true;
          options.onRetryStatus?.({
            requestId,
            phase: "waiting",
            attempt: attempt + 1,
            maxRetries,
            delayMs,
            httpStatus: null,
            reason,
            message: formatRetryWaitMessage(
              reason,
              null,
              delayMs,
              attempt + 1,
              maxRetries,
            ),
          });
          await sleep(delayMs, signal);
          continue;
        }

        if (timedOut) {
          throw new Error(
            `向量接口请求超时（>${Math.round(timeoutMs / 1000)}s${
              attempt > 0 ? `，已重试 ${attempt} 次` : ""
            }）。请检查网络连接，或适当调大「单次请求超时」/ 减小「单次嵌入条数」。`,
          );
        }
        throw err;
      }

      if (!res.ok) {
        const bodyText = await res.text().catch(() => "");
        clearTimeout(timeoutTimer);
        signal?.removeEventListener("abort", onCallerAbort);

        if (signal?.aborted) throw createAbortError();

        if (isRetryableHttpStatus(res.status) && attempt < maxRetries) {
          const retryAfterHeader = res.headers?.get?.("retry-after") ?? null;
          const retryAfterMs = parseRetryAfterMs(retryAfterHeader, now());
          const delayMs = computeRetryDelayMs({
            attemptIndex: attempt,
            httpStatus: res.status,
            bodyText,
            retryAfterMs,
            random,
          });
          const reason: AIEmbeddingRetryReason =
            res.status === 429
              ? "rate_limit"
              : res.status === 408
                ? "timeout"
                : "server_error";
          emittedWaiting = true;
          options.onRetryStatus?.({
            requestId,
            phase: "waiting",
            attempt: attempt + 1,
            maxRetries,
            delayMs,
            httpStatus: res.status,
            reason,
            message: formatRetryWaitMessage(
              reason,
              res.status,
              delayMs,
              attempt + 1,
              maxRetries,
            ),
          });
          await sleep(delayMs, signal);
          continue;
        }

        throw new Error(formatEmbeddingHttpError(res.status, bodyText, attempt));
      }

      let json: {
        data?: Array<{ index?: number; embedding?: number[] | string }>;
        model?: string;
        error?: { message?: string };
      };
      try {
        json = (await res.json()) as {
          data?: Array<{ index?: number; embedding?: number[] | string }>;
          model?: string;
          error?: { message?: string };
        };
      } catch (err) {
        clearTimeout(timeoutTimer);
        signal?.removeEventListener("abort", onCallerAbort);
        if (signal?.aborted) throw createAbortError();
        if (timedOut) {
          if (attempt < maxRetries) {
            const delayMs = computeRetryDelayMs({
              attemptIndex: attempt,
              httpStatus: null,
              random,
            });
            emittedWaiting = true;
            options.onRetryStatus?.({
              requestId,
              phase: "waiting",
              attempt: attempt + 1,
              maxRetries,
              delayMs,
              httpStatus: null,
              reason: "timeout",
              message: formatRetryWaitMessage(
                "timeout",
                null,
                delayMs,
                attempt + 1,
                maxRetries,
              ),
            });
            await sleep(delayMs, signal);
            continue;
          }
          throw new Error(
            `向量接口读取响应超时（>${Math.round(timeoutMs / 1000)}s${
              attempt > 0 ? `，已重试 ${attempt} 次` : ""
            }）。`,
          );
        }
        throw err;
      } finally {
        clearTimeout(timeoutTimer);
        signal?.removeEventListener("abort", onCallerAbort);
      }

      if (json.error?.message) {
        throw new Error(json.error.message);
      }

      assertEmbeddingResponseModel(endpoint.remoteModel, json.model);

      const out = parseEmbeddingVectors(json);
      if (out.length === 0) {
        throw new Error("Embedding 响应格式无效");
      }

      return out;
    }
  } finally {
    emitClearedIfNeeded();
  }
}
