import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { registerHooks } from "node:module";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import {
  BAISHAN_API_BASE_URL,
  BAISHAN_PLATFORM_LABEL,
  CHAT_API_PROVIDER_PRESETS,
  applyOpenAiCompatAuthHeaders,
  openAiCompatEmbeddingsUrl,
  openAiCompatModelsUrl,
} from "../../../../shared/apiEndpointPresets.ts";
import {
  CHUNK_OVERLAP_RATIO_MAX,
  CHUNK_OVERLAP_RATIO_MIN,
  CHUNK_TARGET_TOKENS_MAX,
  CHUNK_TARGET_TOKENS_MIN,
  DEFAULT_REMOTE_EMBEDDING_BATCH_SIZE,
  DEFAULT_REMOTE_EMBEDDING_DELAY_MS,
  DEFAULT_REMOTE_EMBEDDING_ENCODING_FORMAT,
  DEFAULT_REMOTE_EMBEDDING_MAX_QPM,
  DEFAULT_REMOTE_EMBEDDING_MAX_RETRIES,
  DEFAULT_REMOTE_EMBEDDING_SEND_DIMENSIONS,
  DEFAULT_REMOTE_EMBEDDING_TIMEOUT_MS,
  REMOTE_EMBEDDING_BATCH_SIZE_MAX,
  REMOTE_EMBEDDING_DELAY_MS_MAX,
  REMOTE_EMBEDDING_MAX_QPM_MAX,
  REMOTE_EMBEDDING_MAX_RETRIES_MAX,
  REMOTE_EMBEDDING_TIMEOUT_MS_MAX,
  REMOTE_EMBEDDING_TIMEOUT_MS_MIN,
  normalizeChunkOverlapRatio,
  normalizeChunkTargetTokens,
  normalizeRemoteEmbeddingParams,
  resolveEffectiveEmbeddingSpacingMs,
  type AIEmbeddingRetryStatusEvent,
} from "../../../../shared/aiEmbeddingParams.ts";
import {
  buildRemoteEmbeddingRequestBody,
  computeEffectiveSpacingMs,
  computeRetryDelayMs,
  createEndpointRateLimiter,
  decodeBase64Float32Vector,
  formatEmbeddingHttpError,
  isAbortError,
  parseEmbeddingVectors,
  parseRetryAfterMs,
  postRemoteEmbeddingWithRetry,
  type RemoteEmbeddingRequestEndpoint,
} from "./remoteClient.ts";

// Resolve extensionless relative `.ts` imports inside `src/shared/aiTypes.ts` so we can
// test the real `normalizeEmbeddingEndpoint` directly under `node --experimental-strip-types`.
const sharedDir = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../../../shared",
);
registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier.startsWith("@shared/")) {
      const candidate = path.join(sharedDir, `${specifier.slice("@shared/".length)}.ts`);
      if (existsSync(candidate)) {
        return { url: pathToFileURL(candidate).href, shortCircuit: true };
      }
    }
    if (
      (specifier.startsWith("./") || specifier.startsWith("../")) &&
      !path.extname(specifier) &&
      context.parentURL?.startsWith("file:")
    ) {
      const parentDir = path.dirname(fileURLToPath(context.parentURL));
      const candidate = path.resolve(parentDir, `${specifier}.ts`);
      if (existsSync(candidate)) {
        return { url: pathToFileURL(candidate).href, shortCircuit: true };
      }
    }
    return nextResolve(specifier, context);
  },
});

const { normalizeEmbeddingEndpoint } = await import(
  "../../../../shared/aiTypes.ts"
);

function encodeFloat32Base64(values: number[]): string {
  const buf = Buffer.alloc(values.length * 4);
  for (let i = 0; i < values.length; i++) {
    buf.writeFloatLE(values[i]!, i * 4);
  }
  return buf.toString("base64");
}

function makeResponse(
  status: number,
  body: unknown,
  headers?: Record<string, string>,
): Response {
  const text = typeof body === "string" ? body : JSON.stringify(body);
  return new Response(text, {
    status,
    headers: {
      "Content-Type": "application/json",
      ...(headers ?? {}),
    },
  });
}

describe("apiEndpointPresets URL hardening & Baishan preset", () => {
  it("registers Baishan Cloud (EdgeFN) preset", () => {
    const baishan = CHAT_API_PROVIDER_PRESETS.find((p) => p.id === "baishan");
    assert.ok(baishan, "baishan preset should exist");
    assert.equal(baishan.label, BAISHAN_PLATFORM_LABEL);
    assert.equal(baishan.label, "白山智算（EdgeFN）");
    assert.equal(baishan.baseUrl, BAISHAN_API_BASE_URL);
    assert.equal(baishan.baseUrl, "https://api.edgefn.net/v1");
    assert.equal(baishan.deepThinkingAdapted, true);
  });

  it("deduplicates /embeddings in openAiCompatEmbeddingsUrl", () => {
    assert.equal(
      openAiCompatEmbeddingsUrl("https://api.edgefn.net/v1"),
      "https://api.edgefn.net/v1/embeddings",
    );
    assert.equal(
      openAiCompatEmbeddingsUrl("https://api.edgefn.net/v1/"),
      "https://api.edgefn.net/v1/embeddings",
    );
    assert.equal(
      openAiCompatEmbeddingsUrl("https://api.edgefn.net/v1/embeddings"),
      "https://api.edgefn.net/v1/embeddings",
    );
    assert.equal(
      openAiCompatEmbeddingsUrl("https://api.edgefn.net/v1/embeddings/"),
      "https://api.edgefn.net/v1/embeddings",
    );
    assert.equal(
      openAiCompatEmbeddingsUrl("https://api.edgefn.net/v1/EMBEDDINGS/"),
      "https://api.edgefn.net/v1/EMBEDDINGS",
    );
    assert.equal(openAiCompatEmbeddingsUrl("   "), "");
  });

  it("strips trailing /embeddings before appending /models in openAiCompatModelsUrl", () => {
    assert.equal(
      openAiCompatModelsUrl("https://api.edgefn.net/v1"),
      "https://api.edgefn.net/v1/models",
    );
    assert.equal(
      openAiCompatModelsUrl("https://api.edgefn.net/v1/embeddings"),
      "https://api.edgefn.net/v1/models",
    );
    assert.equal(
      openAiCompatModelsUrl("https://api.edgefn.net/v1/embeddings/"),
      "https://api.edgefn.net/v1/models",
    );
    assert.equal(
      openAiCompatModelsUrl("https://api.edgefn.net/v1/models"),
      "https://api.edgefn.net/v1/models",
    );
    assert.equal(openAiCompatModelsUrl(""), "");
  });
});

describe("normalizeEmbeddingEndpoint & chunk bounds", () => {
  it("preserves backwards compatibility for legacy config objects", () => {
    const legacy = normalizeEmbeddingEndpoint({
      baseUrl: "https://api.edgefn.net/v1/",
      apiKey: "test-key",
      model: "BAAI/bge-m3",
      dimension: 1024,
    });
    assert.equal(legacy.provider, "remote");
    assert.equal(legacy.baseUrl, "https://api.edgefn.net/v1");
    assert.equal(legacy.remoteModel, "BAAI/bge-m3");
    assert.equal(legacy.dimension, 1024);
    assert.equal(legacy.remoteEmbedBatchSize, DEFAULT_REMOTE_EMBEDDING_BATCH_SIZE);
    assert.equal(legacy.remoteEmbedMaxQpm, DEFAULT_REMOTE_EMBEDDING_MAX_QPM);
    assert.equal(legacy.remoteEmbedDelayMs, DEFAULT_REMOTE_EMBEDDING_DELAY_MS);
    assert.equal(legacy.remoteEmbedMaxRetries, DEFAULT_REMOTE_EMBEDDING_MAX_RETRIES);
    assert.equal(legacy.remoteEmbedTimeoutMs, DEFAULT_REMOTE_EMBEDDING_TIMEOUT_MS);
    assert.equal(
      legacy.remoteEmbedEncodingFormat,
      DEFAULT_REMOTE_EMBEDDING_ENCODING_FORMAT,
    );
    assert.equal(
      legacy.remoteEmbedSendDimensions,
      DEFAULT_REMOTE_EMBEDDING_SEND_DIMENSIONS,
    );
  });

  it("clamps all tunable fields within strict bounds", () => {
    const high = normalizeEmbeddingEndpoint({
      provider: "remote",
      remoteEmbedBatchSize: 999,
      remoteEmbedMaxQpm: 99999,
      remoteEmbedDelayMs: 999999,
      remoteEmbedMaxRetries: 99,
      remoteEmbedTimeoutMs: 9999999,
      remoteEmbedEncodingFormat: "base64",
      remoteEmbedSendDimensions: true,
    });
    assert.equal(high.remoteEmbedBatchSize, REMOTE_EMBEDDING_BATCH_SIZE_MAX);
    assert.equal(high.remoteEmbedBatchSize, 128);
    assert.equal(high.remoteEmbedMaxQpm, REMOTE_EMBEDDING_MAX_QPM_MAX);
    assert.equal(high.remoteEmbedDelayMs, REMOTE_EMBEDDING_DELAY_MS_MAX);
    assert.equal(high.remoteEmbedMaxRetries, REMOTE_EMBEDDING_MAX_RETRIES_MAX);
    assert.equal(high.remoteEmbedTimeoutMs, REMOTE_EMBEDDING_TIMEOUT_MS_MAX);
    assert.equal(high.remoteEmbedEncodingFormat, "base64");
    assert.equal(high.remoteEmbedSendDimensions, true);

    const low = normalizeEmbeddingEndpoint({
      provider: "remote",
      remoteEmbedBatchSize: -5,
      remoteEmbedMaxQpm: -10,
      remoteEmbedDelayMs: -1,
      remoteEmbedMaxRetries: -2,
      remoteEmbedTimeoutMs: 100,
      remoteEmbedEncodingFormat: "invalid-format",
      remoteEmbedSendDimensions: "yes",
    });
    assert.equal(low.remoteEmbedBatchSize, 1);
    assert.equal(low.remoteEmbedMaxQpm, 0);
    assert.equal(low.remoteEmbedDelayMs, 0);
    assert.equal(low.remoteEmbedMaxRetries, 0);
    assert.equal(low.remoteEmbedTimeoutMs, REMOTE_EMBEDDING_TIMEOUT_MS_MIN);
    assert.equal(low.remoteEmbedEncodingFormat, "float");
    assert.equal(low.remoteEmbedSendDimensions, false);

    const autoParams = normalizeRemoteEmbeddingParams({
      remoteEmbedEncodingFormat: "auto",
      remoteEmbedBatchSize: 64.9,
      remoteEmbedMaxQpm: 30.7,
    });
    assert.equal(autoParams.remoteEmbedEncodingFormat, "auto");
    assert.equal(autoParams.remoteEmbedBatchSize, 64);
    assert.equal(autoParams.remoteEmbedMaxQpm, 30);
    assert.equal(
      resolveEffectiveEmbeddingSpacingMs({
        remoteEmbedMaxQpm: 30,
        remoteEmbedDelayMs: 500,
      }),
      2000,
    );
    assert.equal(
      resolveEffectiveEmbeddingSpacingMs({
        remoteEmbedMaxQpm: 60,
        remoteEmbedDelayMs: 2500,
      }),
      2500,
    );
  });

  it("clamps chunkTargetTokens and chunkOverlapRatio bounds", () => {
    assert.equal(normalizeChunkTargetTokens(undefined), 300);
    assert.equal(normalizeChunkTargetTokens(10), CHUNK_TARGET_TOKENS_MIN);
    assert.equal(normalizeChunkTargetTokens(9999), CHUNK_TARGET_TOKENS_MAX);
    assert.equal(normalizeChunkTargetTokens(1200.8), 1200);

    assert.equal(normalizeChunkOverlapRatio(undefined), 0.2);
    assert.equal(normalizeChunkOverlapRatio(-0.5), CHUNK_OVERLAP_RATIO_MIN);
    assert.equal(normalizeChunkOverlapRatio(0.9), CHUNK_OVERLAP_RATIO_MAX);
    assert.equal(normalizeChunkOverlapRatio(0.15), 0.15);
  });
});

describe("base64 float32 decoding & response parsing", () => {
  it("decodes IEEE-754 LE float32 base64 vectors with exact parity", () => {
    const original = [0, -0.5, 0.12345679, 1.5, -42.25, 1e-6, 3.1415927];
    const b64 = encodeFloat32Base64(original);
    const decoded = decodeBase64Float32Vector(b64);
    assert.equal(decoded.length, original.length);
    for (let i = 0; i < original.length; i++) {
      assert.ok(
        Math.abs(decoded[i]! - Math.fround(original[i]!)) < 1e-7,
        `mismatch at index ${i}: got ${decoded[i]} vs ${Math.fround(original[i]!)}`,
      );
    }
  });

  it("rejects empty or misaligned base64 payloads", () => {
    assert.throws(() => decodeBase64Float32Vector(""), /为空/);
    const badBuf = Buffer.from([1, 2, 3]).toString("base64");
    assert.throws(() => decodeBase64Float32Vector(badBuf), /字节长度无效/);
  });

  it("sorts out-of-order response data by index and decodes base64 strings", () => {
    const v0 = [0.25, -0.75];
    const v1 = [1.0, 2.0];
    const parsed = parseEmbeddingVectors({
      data: [
        { index: 1, embedding: encodeFloat32Base64(v1) },
        { index: 0, embedding: encodeFloat32Base64(v0) },
      ],
    });
    assert.equal(parsed.length, 2);
    assert.deepEqual(parsed[0], v0);
    assert.deepEqual(parsed[1], v1);
  });
});

describe("endpoint rate limiter (QPM & inter-batch delay)", () => {
  it("computes effective spacing from maxQpm and delayMs", () => {
    assert.equal(computeEffectiveSpacingMs(0, 0), 0);
    assert.equal(computeEffectiveSpacingMs(60, 0), 1000);
    assert.equal(computeEffectiveSpacingMs(40, 500), 1500);
    assert.equal(computeEffectiveSpacingMs(120, 800), 800);
  });

  it("enforces serialized spacing across sequential and concurrent callers", async () => {
    let fakeNow = 10_000;
    const sleeps: number[] = [];
    const limiter = createEndpointRateLimiter({
      now: () => fakeNow,
      sleep: async (ms) => {
        sleeps.push(ms);
        await new Promise((r) => setImmediate(r));
        fakeNow += ms;
      },
    });

    const dispatchTimes: number[] = [];
    const runOne = async () => {
      await limiter.acquire("https://api.edgefn.net/v1/embeddings", 1500);
      dispatchTimes.push(fakeNow);
    };

    await Promise.all([runOne(), runOne(), runOne()]);
    assert.deepEqual(dispatchTimes, [10_000, 11_500, 13_000]);
    assert.deepEqual(sleeps, [1500, 1500]);
  });

  it("aborts a queued caller cleanly without stalling subsequent callers", async () => {
    let fakeNow = 0;
    let releaseFirstSleep!: () => void;
    let firstSleepStarted!: () => void;
    const firstSleepPromise = new Promise<void>((r) => {
      firstSleepStarted = r;
    });

    let sleepCall = 0;
    const limiter = createEndpointRateLimiter({
      now: () => fakeNow,
      sleep: async (ms, signal) => {
        sleepCall++;
        if (sleepCall === 1) {
          firstSleepStarted();
          await new Promise<void>((resolve, reject) => {
            const onAbort = () => reject(Object.assign(new Error("Aborted"), { name: "AbortError" }));
            signal?.addEventListener("abort", onAbort, { once: true });
            releaseFirstSleep = () => {
              signal?.removeEventListener("abort", onAbort);
              fakeNow += ms;
              resolve();
            };
          });
          return;
        }
        fakeNow += ms;
      },
    });

    // First call takes t=0 immediately
    await limiter.acquire("https://api.example.com/v1/embeddings", 1000);
    // Second call enters sleep (waiting for t=1000)
    const p2 = limiter.acquire("https://api.example.com/v1/embeddings", 1000);
    await firstSleepPromise;

    // Third call queues behind second, then aborts before second finishes
    const ac3 = new AbortController();
    const p3 = limiter.acquire(
      "https://api.example.com/v1/embeddings",
      1000,
      ac3.signal,
    );
    // Fourth call queues behind third
    const p4 = limiter.acquire("https://api.example.com/v1/embeddings", 1000);

    ac3.abort();
    await assert.rejects(p3, (err) => isAbortError(err));

    releaseFirstSleep();
    await p2;
    await p4;
    // p2 dispatched at 1000, p3 was aborted (no slot consumed), p4 dispatched at 2000
    assert.equal(fakeNow, 2000);
  });
});

describe("request body shaping & auth headers", () => {
  const baseEndpoint: RemoteEmbeddingRequestEndpoint = {
    baseUrl: "https://api.edgefn.net/v1",
    apiKey: "dummy-key",
    remoteModel: "BAAI/bge-m3",
    dimension: 1024,
  };

  it("shapes encoding_format for auto / float / base64 and dimensions toggle", () => {
    const bodyDefault = buildRemoteEmbeddingRequestBody(baseEndpoint, ["hello"]);
    assert.deepEqual(bodyDefault, {
      model: "BAAI/bge-m3",
      input: "hello",
      encoding_format: "float",
    });
    assert.equal("dimensions" in bodyDefault, false);

    const bodyAuto = buildRemoteEmbeddingRequestBody(
      { ...baseEndpoint, remoteEmbedEncodingFormat: "auto" },
      ["a", "b"],
    );
    assert.deepEqual(bodyAuto, {
      model: "BAAI/bge-m3",
      input: ["a", "b"],
    });
    assert.equal("encoding_format" in bodyAuto, false);

    const bodyBase64WithDim = buildRemoteEmbeddingRequestBody(
      {
        ...baseEndpoint,
        remoteEmbedEncodingFormat: "base64",
        remoteEmbedSendDimensions: true,
        dimension: 512,
      },
      ["a"],
    );
    assert.deepEqual(bodyBase64WithDim, {
      model: "BAAI/bge-m3",
      input: "a",
      encoding_format: "base64",
      dimensions: 512,
    });

    const bodyProbeDisallowed = buildRemoteEmbeddingRequestBody(
      {
        ...baseEndpoint,
        remoteEmbedSendDimensions: true,
        dimension: 512,
      },
      ["a"],
      false,
    );
    assert.equal("dimensions" in bodyProbeDisallowed, false);
  });

  it("uses applyOpenAiCompatAuthHeaders for Bearer and MiMo api-key", async () => {
    const seenHeaders: Record<string, string>[] = [];
    const fetchMock: typeof fetch = async (_url, init) => {
      seenHeaders.push({ ...(init?.headers as Record<string, string>) });
      return makeResponse(200, {
        model: "BAAI/bge-m3",
        data: [{ index: 0, embedding: [0.1, 0.2] }],
      });
    };

    await postRemoteEmbeddingWithRetry(baseEndpoint, ["hi"], {
      fetchImpl: fetchMock,
      resolveEmbeddingsUrl: openAiCompatEmbeddingsUrl,
      applyAuthHeaders: applyOpenAiCompatAuthHeaders,
      rateLimiter: createEndpointRateLimiter(),
    });
    assert.equal(seenHeaders[0]?.Authorization, "Bearer dummy-key");

    await postRemoteEmbeddingWithRetry(
      { ...baseEndpoint, baseUrl: "https://api.xiaomimimo.com/v1" },
      ["hi"],
      {
        fetchImpl: fetchMock,
        resolveEmbeddingsUrl: openAiCompatEmbeddingsUrl,
        applyAuthHeaders: applyOpenAiCompatAuthHeaders,
        rateLimiter: createEndpointRateLimiter(),
      },
    );
    assert.equal(seenHeaders[1]?.["api-key"], "dummy-key");
    assert.equal(seenHeaders[1]?.Authorization, undefined);
  });
});

describe("429 Retry-After, exponential backoff, abort & Chinese error formatting", () => {
  it("parses Retry-After seconds and HTTP-date", () => {
    const now = Date.UTC(2026, 0, 1, 0, 0, 0);
    assert.equal(parseRetryAfterMs("3", now), 3000);
    assert.equal(parseRetryAfterMs("1.5", now), 1500);
    // HTTP-date format has 1-second resolution
    assert.equal(
      parseRetryAfterMs(new Date(now + 5000).toUTCString(), now),
      5000,
    );
    assert.equal(parseRetryAfterMs("not-a-date", now), null);
  });

  it("computes QPM 429 floor (>= 3000ms) and exponential cap (30000ms)", () => {
    const qpmFirst = computeRetryDelayMs({
      attemptIndex: 0,
      httpStatus: 429,
      bodyText: JSON.stringify({
        code: 429,
        reason: "RateLimitExceeded",
        metadata: { reason: "qpm limit exceeded" },
      }),
      random: () => 0,
    });
    assert.equal(qpmFirst, 3000);

    const normalFirst = computeRetryDelayMs({
      attemptIndex: 0,
      httpStatus: 503,
      random: () => 0,
    });
    assert.equal(normalFirst, 2000);

    const capped = computeRetryDelayMs({
      attemptIndex: 6,
      httpStatus: 429,
      random: () => 1,
    });
    assert.equal(capped, 30_000);
  });

  it("retries 429 with Retry-After and exponential backoff, succeeding on attempt 3", async () => {
    const sleeps: number[] = [];
    const statuses: AIEmbeddingRetryStatusEvent[] = [];
    let calls = 0;

    const fetchMock: typeof fetch = async () => {
      calls++;
      if (calls === 1) {
        return makeResponse(
          429,
          {
            code: 429,
            reason: "RateLimitExceeded",
            message: "请求过于频繁，请稍后再试",
            metadata: { reason: "qpm limit exceeded" },
          },
          { "Retry-After": "4" },
        );
      }
      if (calls === 2) {
        return makeResponse(429, {
          code: 429,
          reason: "RateLimitExceeded",
          metadata: { reason: "qpm limit exceeded" },
        });
      }
      return makeResponse(200, {
        model: "BAAI/bge-m3",
        data: [{ index: 0, embedding: encodeFloat32Base64([0.5, -0.25]) }],
      });
    };

    const vecs = await postRemoteEmbeddingWithRetry(
      {
        baseUrl: "https://api.edgefn.net/v1",
        apiKey: "dummy-key",
        remoteModel: "BAAI/bge-m3",
        remoteEmbedMaxRetries: 5,
        remoteEmbedEncodingFormat: "base64",
      },
      ["第一章 序幕"],
      {
        requestId: 42,
        fetchImpl: fetchMock,
        rateLimiter: createEndpointRateLimiter(),
        clock: {
          now: () => 1_000_000,
          sleep: async (ms) => {
            sleeps.push(ms);
          },
          random: () => 0,
        },
        onRetryStatus: (ev) => statuses.push(ev),
      },
    );

    assert.equal(calls, 3);
    assert.deepEqual(vecs, [[0.5, -0.25]]);
    // Attempt 1 honored Retry-After: 4 -> 4000ms; Attempt 2 used exponential 2000 * 2^1 = 4000ms
    assert.deepEqual(sleeps, [4000, 4000]);
    assert.equal(statuses.length, 3);
    assert.equal(statuses[0]?.phase, "waiting");
    assert.equal(statuses[0]?.attempt, 1);
    assert.equal(statuses[0]?.requestId, 42);
    assert.match(statuses[0]!.message, /触发限流 \(429\).*4s.*\(1\/5\)/);
    assert.equal(statuses[1]?.phase, "waiting");
    assert.equal(statuses[1]?.attempt, 2);
    assert.equal(statuses[2]?.phase, "cleared");
    assert.equal(statuses[2]?.requestId, 42);
  });

  it("aborts immediately during retry backoff sleep and clears retry status", async () => {
    const ac = new AbortController();
    const statuses: AIEmbeddingRetryStatusEvent[] = [];
    let calls = 0;

    const fetchMock: typeof fetch = async () => {
      calls++;
      return makeResponse(429, {
        code: 429,
        reason: "RateLimitExceeded",
        metadata: { reason: "qpm limit exceeded" },
      });
    };

    const promise = postRemoteEmbeddingWithRetry(
      {
        baseUrl: "https://api.edgefn.net/v1",
        apiKey: "dummy-key",
        remoteModel: "BAAI/bge-m3",
        remoteEmbedMaxRetries: 5,
      },
      ["test"],
      {
        signal: ac.signal,
        fetchImpl: fetchMock,
        rateLimiter: createEndpointRateLimiter(),
        onRetryStatus: (ev) => {
          statuses.push(ev);
          if (ev.phase === "waiting") {
            ac.abort();
          }
        },
      },
    );

    await assert.rejects(promise, (err) => isAbortError(err));
    assert.equal(calls, 1);
    assert.equal(statuses[0]?.phase, "waiting");
    assert.equal(statuses[statuses.length - 1]?.phase, "cleared");
  });

  it("does not retry non-retryable 403 ModelNotAllowed and emits friendly Chinese error", async () => {
    let calls = 0;
    const fetchMock: typeof fetch = async () => {
      calls++;
      return makeResponse(403, {
        code: 403,
        reason: "ModelNotAllowed",
        message: "model bge-m3 is not allowed",
      });
    };

    await assert.rejects(
      postRemoteEmbeddingWithRetry(
        {
          baseUrl: "https://api.edgefn.net/v1",
          apiKey: "dummy-key",
          remoteModel: "bge-m3",
          remoteEmbedMaxRetries: 5,
        },
        ["test"],
        {
          fetchImpl: fetchMock,
          rateLimiter: createEndpointRateLimiter(),
        },
      ),
      (err: Error) => {
        assert.match(err.message, /HTTP 403/);
        assert.match(err.message, /BAAI\/bge-m3/);
        assert.match(err.message, /权限/);
        return true;
      },
    );
    assert.equal(calls, 1);
  });

  it("formats 429 QPM and 400 dimensions errors with actionable Chinese guidance", () => {
    const err429 = formatEmbeddingHttpError(
      429,
      JSON.stringify({
        code: 429,
        reason: "RateLimitExceeded",
        message: "请求过于频繁，请稍后再试",
        metadata: { reason: "qpm limit exceeded" },
      }),
      5,
    );
    assert.match(err429, /HTTP 429/);
    assert.match(err429, /分块目标 Token/);
    assert.match(err429, /单次嵌入条数/);
    assert.match(err429, /每分钟请求上限（QPM）/);
    assert.match(err429, /已自动重试 5 次/);

    const err400Dim = formatEmbeddingHttpError(
      400,
      JSON.stringify({
        error: { message: "dimensions parameter is not supported for this model" },
      }),
    );
    assert.match(err400Dim, /HTTP 400/);
    assert.match(err400Dim, /请求体传递 dimensions/);

    const err403InvalidToken = formatEmbeddingHttpError(
      403,
      JSON.stringify({
        code: 403,
        reason: "InvalidToken",
        message: "无效的Token",
        metadata: { reason: "令牌验证失败" },
      }),
    );
    assert.match(err403InvalidToken, /鉴权失败/);
    assert.match(err403InvalidToken, /API 密钥/);
  });

  it("retries 503 and transient network errors, and respects remoteEmbedMaxRetries = 0", async () => {
    let calls = 0;
    const fetchMock: typeof fetch = async () => {
      calls++;
      if (calls === 1) return makeResponse(503, "Service Unavailable");
      if (calls === 2) throw new TypeError("fetch failed");
      return makeResponse(200, {
        model: "BAAI/bge-m3",
        data: [{ index: 0, embedding: [1, 2, 3] }],
      });
    };

    const vecs = await postRemoteEmbeddingWithRetry(
      {
        baseUrl: "https://api.edgefn.net/v1",
        apiKey: "dummy-key",
        remoteModel: "BAAI/bge-m3",
        remoteEmbedMaxRetries: 3,
      },
      ["ok"],
      {
        fetchImpl: fetchMock,
        rateLimiter: createEndpointRateLimiter(),
        clock: { sleep: async () => {}, random: () => 0 },
      },
    );
    assert.equal(calls, 3);
    assert.deepEqual(vecs, [[1, 2, 3]]);

    let zeroRetryCalls = 0;
    await assert.rejects(
      postRemoteEmbeddingWithRetry(
        {
          baseUrl: "https://api.edgefn.net/v1",
          apiKey: "dummy-key",
          remoteModel: "BAAI/bge-m3",
          remoteEmbedMaxRetries: 0,
        },
        ["ok"],
        {
          fetchImpl: async () => {
            zeroRetryCalls++;
            return makeResponse(429, { reason: "RateLimitExceeded" });
          },
          rateLimiter: createEndpointRateLimiter(),
        },
      ),
      /HTTP 429/,
    );
    assert.equal(zeroRetryCalls, 1);
  });
});
