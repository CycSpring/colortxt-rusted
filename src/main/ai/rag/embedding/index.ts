import {
  applyOpenAiCompatAuthHeaders,
  openAiCompatEmbeddingsUrl,
} from "@shared/apiEndpointPresets";
import {
  BUILTIN_EMBEDDING_BATCH_SIZE,
  resolveEmbeddingBatchSize,
  type AIConfig,
  type AIEmbeddingEndpoint,
  type AIEmbeddingRetryStatusEvent,
} from "@shared/aiTypes";
import {
  getBuiltinEmbeddingModel,
  isBuiltinEmbeddingModel,
} from "@shared/builtinEmbeddingModels";
import {
  embedBuiltinTexts,
  isBuiltinModelDownloaded,
  isBuiltinModelLoaded,
  loadBuiltinEmbeddingModel,
} from "./localBackend";
import {
  createAbortError,
  decodeBase64Float32Vector,
  formatEmbeddingHttpError,
  postRemoteEmbeddingWithRetry,
  resetSharedEmbeddingRateLimiterForTests,
  vectorsNearlyEqual,
} from "./remoteClient";

export {
  decodeBase64Float32Vector,
  formatEmbeddingHttpError,
  resetSharedEmbeddingRateLimiterForTests,
};

async function ensureBuiltinModelReady(cfg: AIConfig): Promise<void> {
  const modelId = cfg.embedding.builtinModel.trim();
  if (!modelId) throw new Error("MODEL_NOT_CONFIGURED");
  if (isBuiltinModelLoaded(modelId)) return;
  if (!(await isBuiltinModelDownloaded(cfg, modelId))) {
    throw new Error("MODEL_NOT_DOWNLOADED");
  }
  await loadBuiltinEmbeddingModel(cfg, modelId);
}

/** 仅依赖 URL / Key / 模型（可选附带可调参数与维度，用于探测向量长度） */
export type EmbeddingEndpointCore = Pick<
  AIEmbeddingEndpoint,
  "provider" | "baseUrl" | "apiKey" | "remoteModel" | "builtinModel"
> &
  Partial<
    Pick<
      AIEmbeddingEndpoint,
      | "dimension"
      | "remoteEmbedBatchSize"
      | "remoteEmbedMaxQpm"
      | "remoteEmbedDelayMs"
      | "remoteEmbedMaxRetries"
      | "remoteEmbedTimeoutMs"
      | "remoteEmbedEncodingFormat"
      | "remoteEmbedSendDimensions"
    >
  >;

export interface EmbedTextsOptions {
  requestId?: number | null;
  onRetryStatus?: (event: AIEmbeddingRetryStatusEvent) => void;
}

export interface ProbeEmbeddingDimensionOptions {
  signal?: AbortSignal;
  onRetryStatus?: (event: AIEmbeddingRetryStatusEvent) => void;
}

async function postEmbeddingOnce(
  endpoint: EmbeddingEndpointCore,
  batch: string[],
  signal?: AbortSignal,
  options?: {
    requestId?: number | null;
    onRetryStatus?: (event: AIEmbeddingRetryStatusEvent) => void;
    allowSendDimensions?: boolean;
  },
): Promise<number[][]> {
  return postRemoteEmbeddingWithRetry(endpoint, batch, {
    signal,
    requestId: options?.requestId ?? null,
    onRetryStatus: options?.onRetryStatus,
    allowSendDimensions: options?.allowSendDimensions,
    resolveEmbeddingsUrl: openAiCompatEmbeddingsUrl,
    applyAuthHeaders: applyOpenAiCompatAuthHeaders,
  });
}

export async function probeEmbeddingDimension(
  endpoint: EmbeddingEndpointCore,
  options?: ProbeEmbeddingDimensionOptions,
): Promise<number> {
  if (endpoint.provider === "builtin") {
    const m = getBuiltinEmbeddingModel(endpoint.builtinModel);
    if (!m) throw new Error("未知内置模型");
    return m.dimension;
  }
  const probeInputs = [".", "__embedding_dim_probe__"];
  const vecs = await postEmbeddingOnce(endpoint, probeInputs, options?.signal, {
    onRetryStatus: options?.onRetryStatus,
    allowSendDimensions: endpoint.remoteEmbedSendDimensions === true,
  });
  if (vecs.length < probeInputs.length) {
    throw new Error(
      `嵌入接口未返回 ${probeInputs.length} 条向量，当前模型可能不支持嵌入`,
    );
  }
  const len = vecs[0]?.length ?? 0;
  if (len < 1) throw new Error("无法从响应解析向量维度");
  if (vectorsNearlyEqual(vecs[0]!, vecs[1]!)) {
    throw new Error("不同输入得到相同嵌入向量，当前模型可能不是嵌入模型");
  }
  return len;
}

export async function embedTexts(
  endpoint: AIEmbeddingEndpoint,
  texts: string[],
  signal?: AbortSignal,
  cfg?: AIConfig,
  options?: EmbedTextsOptions,
): Promise<number[][]> {
  const batchSize =
    endpoint.provider === "builtin"
      ? BUILTIN_EMBEDDING_BATCH_SIZE
      : resolveEmbeddingBatchSize(endpoint);
  const all: number[][] = [];

  if (endpoint.provider === "builtin") {
    if (!cfg) throw new Error("内置嵌入需要完整 AI 配置");
    await ensureBuiltinModelReady(cfg);
    for (let i = 0; i < texts.length; i += batchSize) {
      if (signal?.aborted) {
        throw createAbortError();
      }
      const batch = texts.slice(i, i + batchSize);
      const part = await embedBuiltinTexts(cfg, batch, signal);
      all.push(...part);
    }
  } else {
    for (let i = 0; i < texts.length; i += batchSize) {
      if (signal?.aborted) {
        throw createAbortError();
      }
      const batch = texts.slice(i, i + batchSize);
      const part = await postEmbeddingOnce(endpoint, batch, signal, {
        requestId: options?.requestId ?? null,
        onRetryStatus: options?.onRetryStatus,
        allowSendDimensions: true,
      });
      if (part.length !== batch.length) {
        throw new Error(
          `Embedding 响应条数 (${part.length}) 与请求条数 (${batch.length}) 不符`,
        );
      }
      all.push(...part);
    }
  }

  const dim = endpoint.dimension;
  for (const vec of all) {
    if (vec.length !== dim) {
      throw new Error(
        `向量维度 ${vec.length} 与配置 dimension=${dim} 不符`,
      );
    }
  }

  return all;
}

export function isEmbeddingBuiltin(endpoint: AIEmbeddingEndpoint): boolean {
  return endpoint.provider === "builtin";
}

export function assertBuiltinModelId(model: string): void {
  if (!isBuiltinEmbeddingModel(model)) {
    throw new Error(`未知内置模型: ${model}`);
  }
}
