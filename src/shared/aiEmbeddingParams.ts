/** 远程向量嵌入可调参数、限流/重试事件与 RAG 分块边界（零外部依赖，便于单测直接引入） */

export type RemoteEmbeddingEncodingFormat = "auto" | "float" | "base64";

/** 内置本地嵌入每批条数（固定，不可配置） */
export const BUILTIN_EMBEDDING_BATCH_SIZE = 20;

/** 远程 API 嵌入默认每批条数 */
export const DEFAULT_REMOTE_EMBEDDING_BATCH_SIZE = 10;
export const REMOTE_EMBEDDING_BATCH_SIZE_MIN = 1;
export const REMOTE_EMBEDDING_BATCH_SIZE_MAX = 128;

/** 远程 API 每分钟请求上限（QPM）；0 表示不限速 */
export const DEFAULT_REMOTE_EMBEDDING_MAX_QPM = 0;
export const REMOTE_EMBEDDING_MAX_QPM_MIN = 0;
export const REMOTE_EMBEDDING_MAX_QPM_MAX = 6000;

/** 远程 API 批间最小间隔（ms）；0 表示不额外等待 */
export const DEFAULT_REMOTE_EMBEDDING_DELAY_MS = 0;
export const REMOTE_EMBEDDING_DELAY_MS_MIN = 0;
export const REMOTE_EMBEDDING_DELAY_MS_MAX = 60000;

/** 远程 API 429/408/5xx/瞬时网络错误自动重试次数 */
export const DEFAULT_REMOTE_EMBEDDING_MAX_RETRIES = 5;
export const REMOTE_EMBEDDING_MAX_RETRIES_MIN = 0;
export const REMOTE_EMBEDDING_MAX_RETRIES_MAX = 12;

/** 远程 API 单次请求超时（ms） */
export const DEFAULT_REMOTE_EMBEDDING_TIMEOUT_MS = 60000;
export const REMOTE_EMBEDDING_TIMEOUT_MS_MIN = 5000;
export const REMOTE_EMBEDDING_TIMEOUT_MS_MAX = 300000;

/** 远程 API encoding_format 默认值 */
export const DEFAULT_REMOTE_EMBEDDING_ENCODING_FORMAT: RemoteEmbeddingEncodingFormat =
  "float";

/** 远程 API 是否在请求体传递 dimensions（固定维度模型如 BAAI/bge-m3 需关闭） */
export const DEFAULT_REMOTE_EMBEDDING_SEND_DIMENSIONS = false;

/** RAG 分块目标 Token 与重叠比例边界 */
export const DEFAULT_CHUNK_TARGET_TOKENS = 300;
export const CHUNK_TARGET_TOKENS_MIN = 100;
export const CHUNK_TARGET_TOKENS_MAX = 4000;

export const DEFAULT_CHUNK_OVERLAP_RATIO = 0.2;
export const CHUNK_OVERLAP_RATIO_MIN = 0;
export const CHUNK_OVERLAP_RATIO_MAX = 0.5;

/** 远程嵌入重试/限流等待状态 IPC 频道 */
export const AI_EMBEDDING_RETRY_STATUS_IPC = "ai:embedding:retryStatus";

export type AIEmbeddingRetryReason =
  | "rate_limit"
  | "timeout"
  | "server_error"
  | "network_error"
  | "";

/** 主进程 → 渲染进程：远程嵌入触发 429/5xx 等退避重试时的实时状态 */
export interface AIEmbeddingRetryStatusEvent {
  requestId: number | null;
  phase: "waiting" | "cleared";
  /** 1-based 重试序号；cleared 时为 0 */
  attempt: number;
  maxRetries: number;
  /** 本次计划等待毫秒数；cleared 时为 0 */
  delayMs: number;
  /** HTTP 状态码（网络/超时错误时为 null） */
  httpStatus: number | null;
  reason: AIEmbeddingRetryReason;
  /** 面向用户的中文提示文案 */
  message: string;
}

export interface RemoteEmbeddingTunableParams {
  remoteEmbedBatchSize: number;
  remoteEmbedMaxQpm: number;
  remoteEmbedDelayMs: number;
  remoteEmbedMaxRetries: number;
  remoteEmbedTimeoutMs: number;
  remoteEmbedEncodingFormat: RemoteEmbeddingEncodingFormat;
  remoteEmbedSendDimensions: boolean;
}

export const DEFAULT_REMOTE_EMBEDDING_TUNABLE_PARAMS: Readonly<RemoteEmbeddingTunableParams> =
  {
    remoteEmbedBatchSize: DEFAULT_REMOTE_EMBEDDING_BATCH_SIZE,
    remoteEmbedMaxQpm: DEFAULT_REMOTE_EMBEDDING_MAX_QPM,
    remoteEmbedDelayMs: DEFAULT_REMOTE_EMBEDDING_DELAY_MS,
    remoteEmbedMaxRetries: DEFAULT_REMOTE_EMBEDDING_MAX_RETRIES,
    remoteEmbedTimeoutMs: DEFAULT_REMOTE_EMBEDDING_TIMEOUT_MS,
    remoteEmbedEncodingFormat: DEFAULT_REMOTE_EMBEDDING_ENCODING_FORMAT,
    remoteEmbedSendDimensions: DEFAULT_REMOTE_EMBEDDING_SEND_DIMENSIONS,
  };

export function isRemoteEmbeddingEncodingFormat(
  raw: unknown,
): raw is RemoteEmbeddingEncodingFormat {
  return raw === "auto" || raw === "float" || raw === "base64";
}

function clampInt(
  raw: unknown,
  min: number,
  max: number,
  fallback: number,
): number {
  if (typeof raw !== "number" || !Number.isFinite(raw)) return fallback;
  return Math.min(max, Math.max(min, Math.trunc(raw)));
}

export function normalizeRemoteEmbeddingParams(
  raw: unknown,
): RemoteEmbeddingTunableParams {
  const o =
    raw && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
  return {
    remoteEmbedBatchSize: clampInt(
      o.remoteEmbedBatchSize,
      REMOTE_EMBEDDING_BATCH_SIZE_MIN,
      REMOTE_EMBEDDING_BATCH_SIZE_MAX,
      DEFAULT_REMOTE_EMBEDDING_BATCH_SIZE,
    ),
    remoteEmbedMaxQpm: clampInt(
      o.remoteEmbedMaxQpm,
      REMOTE_EMBEDDING_MAX_QPM_MIN,
      REMOTE_EMBEDDING_MAX_QPM_MAX,
      DEFAULT_REMOTE_EMBEDDING_MAX_QPM,
    ),
    remoteEmbedDelayMs: clampInt(
      o.remoteEmbedDelayMs,
      REMOTE_EMBEDDING_DELAY_MS_MIN,
      REMOTE_EMBEDDING_DELAY_MS_MAX,
      DEFAULT_REMOTE_EMBEDDING_DELAY_MS,
    ),
    remoteEmbedMaxRetries: clampInt(
      o.remoteEmbedMaxRetries,
      REMOTE_EMBEDDING_MAX_RETRIES_MIN,
      REMOTE_EMBEDDING_MAX_RETRIES_MAX,
      DEFAULT_REMOTE_EMBEDDING_MAX_RETRIES,
    ),
    remoteEmbedTimeoutMs: clampInt(
      o.remoteEmbedTimeoutMs,
      REMOTE_EMBEDDING_TIMEOUT_MS_MIN,
      REMOTE_EMBEDDING_TIMEOUT_MS_MAX,
      DEFAULT_REMOTE_EMBEDDING_TIMEOUT_MS,
    ),
    remoteEmbedEncodingFormat: isRemoteEmbeddingEncodingFormat(
      o.remoteEmbedEncodingFormat,
    )
      ? o.remoteEmbedEncodingFormat
      : DEFAULT_REMOTE_EMBEDDING_ENCODING_FORMAT,
    remoteEmbedSendDimensions:
      typeof o.remoteEmbedSendDimensions === "boolean"
        ? o.remoteEmbedSendDimensions
        : DEFAULT_REMOTE_EMBEDDING_SEND_DIMENSIONS,
  };
}

/** 计算同端点两次远程嵌入请求的最小间隔（ms） */
export function resolveEffectiveEmbeddingSpacingMs(
  params: Pick<
    RemoteEmbeddingTunableParams,
    "remoteEmbedMaxQpm" | "remoteEmbedDelayMs"
  >,
): number {
  const maxQpm = clampInt(
    params.remoteEmbedMaxQpm,
    REMOTE_EMBEDDING_MAX_QPM_MIN,
    REMOTE_EMBEDDING_MAX_QPM_MAX,
    DEFAULT_REMOTE_EMBEDDING_MAX_QPM,
  );
  const delayMs = clampInt(
    params.remoteEmbedDelayMs,
    REMOTE_EMBEDDING_DELAY_MS_MIN,
    REMOTE_EMBEDDING_DELAY_MS_MAX,
    DEFAULT_REMOTE_EMBEDDING_DELAY_MS,
  );
  const qpmSpacing = maxQpm > 0 ? Math.ceil(60_000 / maxQpm) : 0;
  return Math.max(delayMs, qpmSpacing);
}

export function normalizeChunkTargetTokens(raw: unknown): number {
  return clampInt(
    raw,
    CHUNK_TARGET_TOKENS_MIN,
    CHUNK_TARGET_TOKENS_MAX,
    DEFAULT_CHUNK_TARGET_TOKENS,
  );
}

export function normalizeChunkOverlapRatio(raw: unknown): number {
  if (typeof raw !== "number" || !Number.isFinite(raw)) {
    return DEFAULT_CHUNK_OVERLAP_RATIO;
  }
  const clamped = Math.min(
    CHUNK_OVERLAP_RATIO_MAX,
    Math.max(CHUNK_OVERLAP_RATIO_MIN, raw),
  );
  return Math.round(clamped * 10000) / 10000;
}
