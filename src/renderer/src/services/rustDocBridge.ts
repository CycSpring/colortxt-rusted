import type {
  MetaStorePreloadApi,
  NativeEpubConvertRequest,
  NativeEpubConvertResult,
  RustDocPreloadApi,
} from "@shared/rustDocIpc";

export type ExtendedRustDocApi = RustDocPreloadApi;

type ColorTxtRustBridgeSurface = {
  rustDoc?: ExtendedRustDocApi;
  convertEpubNative?: (
    req: NativeEpubConvertRequest,
  ) => Promise<NativeEpubConvertResult>;
  metaStore?: MetaStorePreloadApi;
};

function bridgeSurface(): ColorTxtRustBridgeSurface | undefined {
  if (typeof window === "undefined") return undefined;
  return window.colorTxt as unknown as ColorTxtRustBridgeSurface | undefined;
}

export function getRustDocApi(): ExtendedRustDocApi | null {
  const api = bridgeSurface()?.rustDoc;
  if (!api || typeof api.open !== "function" || typeof api.getSlice !== "function") {
    return null;
  }
  return api;
}

export function getConvertEpubNativeApi():
  | ((req: NativeEpubConvertRequest) => Promise<NativeEpubConvertResult>)
  | null {
  const fn = bridgeSurface()?.convertEpubNative;
  return typeof fn === "function" ? fn : null;
}

export function getMetaStoreApi(): MetaStorePreloadApi | null {
  const api = bridgeSurface()?.metaStore;
  if (!api || typeof api.set !== "function" || typeof api.get !== "function") {
    return null;
  }
  return api;
}

/** 异步镜像到主进程 SQLite metaStore，绝不阻塞渲染线程，失败静默回退 localStorage */
export function mirrorToMetaStoreAsync(key: string, jsonValue: string): void {
  const store = getMetaStoreApi();
  if (!store) return;
  try {
    void store.set(key, jsonValue).catch(() => {
      // ignore fallback errors
    });
  } catch {
    // ignore
  }
}

export function deleteFromMetaStoreAsync(key: string): void {
  const store = getMetaStoreApi();
  if (!store) return;
  try {
    void store.delete(key).catch(() => {
      // ignore
    });
  } catch {
    // ignore
  }
}
