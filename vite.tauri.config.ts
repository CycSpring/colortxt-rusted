import {
  createReadStream,
  existsSync,
  readFileSync,
  statSync,
  cpSync,
} from "node:fs";
import { defineConfig, type Plugin } from "vite";
import vue from "@vitejs/plugin-vue";
import monacoEditorPluginPkg from "vite-plugin-monaco-editor";
import {
  dirname,
  extname,
  isAbsolute,
  join,
  relative,
  resolve,
} from "node:path";
import { fileURLToPath } from "node:url";
import type { IncomingMessage, ServerResponse } from "node:http";

const __tauriViteConfigDir = dirname(fileURLToPath(import.meta.url));
const packageJsonPath = resolve(__tauriViteConfigDir, "package.json");
const packageJson = JSON.parse(readFileSync(packageJsonPath, "utf-8")) as {
  name?: string;
  homepage?: string;
  build?: { productName?: string };
};

const DEFAULT_GITHUB_REPO_URL = "https://github.com/ssnangua/ColorTxt";

function readPackageGithubRepoUrl(): string {
  const hp =
    typeof packageJson.homepage === "string" ? packageJson.homepage.trim() : "";
  const base = hp || DEFAULT_GITHUB_REPO_URL;
  return base.replace(/\/+$/, "");
}

function readPackageDisplayName(): string {
  const fromBuild =
    typeof packageJson.build?.productName === "string"
      ? packageJson.build.productName.trim()
      : "";
  if (fromBuild) return fromBuild;
  const fromName =
    typeof packageJson.name === "string" ? packageJson.name.trim() : "";
  return fromName || "ColorTxt";
}

const APP_DISPLAY_NAME_LITERAL = readPackageDisplayName();
const APP_DISPLAY_NAME_JSON = JSON.stringify(APP_DISPLAY_NAME_LITERAL);
const GITHUB_REPO_URL_LITERAL = readPackageGithubRepoUrl();
const GITHUB_REPO_URL_JSON = JSON.stringify(GITHUB_REPO_URL_LITERAL);

const monacoEditorPlugin =
  (monacoEditorPluginPkg as unknown as { default?: any }).default ??
  (monacoEditorPluginPkg as any);

/** 与 vite-plugin-monaco-editor 默认 publicPath 一致 */
const MONACO_EDITOR_WORKERS_PUBLIC_PATH = "monacoeditorwork";

const monacoStringsJsPath = resolve(
  __tauriViteConfigDir,
  "node_modules/monaco-editor/esm/vs/base/common/strings.js",
);
const cjkWrapStringsPath = resolve(
  __tauriViteConfigDir,
  "src/renderer/src/monaco/cjkWrapStrings.ts",
);
const cjkWrapOptimizePath = resolve(
  __tauriViteConfigDir,
  "src/renderer/src/monaco/cjkWrapOptimize.ts",
).replace(/\\/g, "/");
const lineSpacingPath = resolve(
  __tauriViteConfigDir,
  "src/renderer/src/monaco/lineSpacing.ts",
).replace(/\\/g, "/");

/** 段间距（物理行后常数 px）：与 electron.vite.config.ts 保持 1:1 一致 */
function monacoLineSpacingPlugin(): Plugin {
  const linesLayoutPath =
    "/monaco-editor/esm/vs/editor/common/viewLayout/linesLayout.js";
  const viewModelImplPath =
    "/monaco-editor/esm/vs/editor/common/viewModel/viewModelImpl.js";
  const lineSpacingImport = `import { lineSpacingGapsBeforeViewLine, lineSpacingTotalGaps, lineSpacingGapAfterViewLine, setLineSpacingBridgeForLayout, subscribeLineSpacingHeightInvalidation } from ${JSON.stringify(lineSpacingPath)};\n`;
  return {
    name: "monaco-line-spacing",
    enforce: "pre",
    transform(code: string, id: string) {
      const norm = (id.split("?")[0] ?? "").replace(/\\/g, "/");
      if (norm.includes(linesLayoutPath)) {
        let patched = code;
        const totalNeedle =
          "return linesHeight + whitespacesHeight + this._paddingTop + this._paddingBottom;";
        const totalNext =
          "return linesHeight + whitespacesHeight + this._paddingTop + this._paddingBottom + lineSpacingTotalGaps(this);";
        if (!patched.includes(totalNeedle)) return null;
        patched = patched.replace(totalNeedle, totalNext);

        const offsetNeedle =
          "return previousLinesHeight + previousWhitespacesHeight + this._paddingTop;\n    }\n    getLineHeightForLineNumber(lineNumber) {";
        const offsetNext =
          "return previousLinesHeight + previousWhitespacesHeight + this._paddingTop + lineSpacingGapsBeforeViewLine(this, lineNumber);\n    }\n    getLineHeightForLineNumber(lineNumber) {";
        if (!patched.includes(offsetNeedle)) return null;
        patched = patched.replace(offsetNeedle, offsetNext);

        const afterNeedle =
          "getVerticalOffsetAfterLineNumber(lineNumber, includeViewZones = false) {\n        lineNumber = lineNumber | 0;\n        const previousLinesHeight = this._lineHeightsManager.getAccumulatedLineHeightsIncludingLineNumber(lineNumber);\n        const previousWhitespacesHeight = this.getWhitespaceAccumulatedHeightBeforeLineNumber(lineNumber + (includeViewZones ? 1 : 0));\n        return previousLinesHeight + previousWhitespacesHeight + this._paddingTop;\n    }";
        const afterNext =
          "getVerticalOffsetAfterLineNumber(lineNumber, includeViewZones = false) {\n        lineNumber = lineNumber | 0;\n        const previousLinesHeight = this._lineHeightsManager.getAccumulatedLineHeightsIncludingLineNumber(lineNumber);\n        const previousWhitespacesHeight = this.getWhitespaceAccumulatedHeightBeforeLineNumber(lineNumber + (includeViewZones ? 1 : 0));\n        return previousLinesHeight + previousWhitespacesHeight + this._paddingTop + lineSpacingGapsBeforeViewLine(this, lineNumber) + lineSpacingGapAfterViewLine(this, lineNumber, this._lineCount);\n    }";
        if (!patched.includes(afterNeedle)) return null;
        patched = patched.replace(afterNeedle, afterNext);

        const wsOffsetNeedle =
          "return previousLinesHeight + previousWhitespacesHeight + this._paddingTop;\n    }\n    getWhitespaceIndexAtOrAfterVerticallOffset(verticalOffset) {";
        const wsOffsetNext =
          "return previousLinesHeight + previousWhitespacesHeight + this._paddingTop + lineSpacingGapsBeforeViewLine(this, afterLineNumber) + lineSpacingGapAfterViewLine(this, afterLineNumber, this._lineCount);\n    }\n    getWhitespaceIndexAtOrAfterVerticallOffset(verticalOffset) {";
        if (!patched.includes(wsOffsetNeedle)) return null;
        patched = patched.replace(wsOffsetNeedle, wsOffsetNext);

        const viewportNeedle =
          "            // Count current line height in the vertical offsets\n            currentVerticalOffset += lineHeight;\n            linesOffsets[lineNumber - startLineNumber] = currentLineRelativeOffset;\n            // Next line starts immediately after this one\n            currentLineRelativeOffset += lineHeight;\n            while (currentWhitespaceAfterLineNumber === lineNumber) {";
        const viewportNext =
          "            // Count current line height in the vertical offsets\n            currentVerticalOffset += lineHeight;\n            linesOffsets[lineNumber - startLineNumber] = currentLineRelativeOffset;\n            // Next line starts immediately after this one\n            currentLineRelativeOffset += lineHeight;\n            {\n                const __lineSpacingGap = lineSpacingGapAfterViewLine(this, lineNumber, this._lineCount);\n                if (__lineSpacingGap) {\n                    currentVerticalOffset += __lineSpacingGap;\n                    currentLineRelativeOffset += __lineSpacingGap;\n                }\n            }\n            while (currentWhitespaceAfterLineNumber === lineNumber) {";
        if (!patched.includes(viewportNeedle)) return null;
        patched = patched.replace(viewportNeedle, viewportNext);

        if (!patched.includes(lineSpacingPath)) {
          patched = lineSpacingImport + patched;
        }
        return { code: patched, map: null };
      }
      if (norm.includes(viewModelImplPath)) {
        const needle =
          "        this.viewLayout = this._register(new ViewLayout(this._configuration, this.getLineCount(), this._getCustomLineHeights(), scheduleAtNextAnimationFrame));\n        this._register(this.viewLayout.onDidScroll((e) => {";
        if (!code.includes(needle)) return null;
        const injection = `        this.viewLayout = this._register(new ViewLayout(this._configuration, this.getLineCount(), this._getCustomLineHeights(), scheduleAtNextAnimationFrame));
        {
            const __linesLayout = this.viewLayout._linesLayout;
            setLineSpacingBridgeForLayout(__linesLayout, (viewLineNumber) => {
                if (typeof this._lines.getViewLineInfo === "function") {
                    return this._lines.getViewLineInfo(viewLineNumber).modelLineNumber;
                }
                return viewLineNumber;
            }, () => this.model.getLineCount());
            const __unsubLineSpacing = subscribeLineSpacingHeightInvalidation(() => {
                this.viewLayout.onHeightMaybeChanged();
            });
            this._register({ dispose: () => {
                    __unsubLineSpacing();
                    setLineSpacingBridgeForLayout(__linesLayout, null, null);
                } });
        }
        this._register(this.viewLayout.onDidScroll((e) => {`;
        let patched = code.replace(needle, injection);
        if (!patched.includes(lineSpacingPath)) {
          patched = lineSpacingImport + patched;
        }
        return { code: patched, map: null };
      }
      return null;
    },
  };
}

function monacoCjkWrapStringsPlugin(): Plugin {
  const normalizedStringsPath = monacoStringsJsPath.replace(/\\/g, "/");
  const normalizedWrapPath = cjkWrapStringsPath.replace(/\\/g, "/");
  return {
    name: "monaco-cjk-wrap-strings",
    enforce: "pre",
    resolveId(id: string, importer: string | undefined) {
      const bareId = id.split("?")[0] ?? "";
      let candidate = bareId.replace(/\\/g, "/");
      if ((bareId.startsWith(".") || bareId.startsWith("/")) && importer) {
        candidate = resolve(dirname(importer), bareId).replace(/\\/g, "/");
      }
      const isMonacoStrings =
        candidate === normalizedStringsPath ||
        candidate.endsWith("/monaco-editor/esm/vs/base/common/strings.js");
      if (!isMonacoStrings) return null;
      const importerNorm = (importer ?? "").replace(/\\/g, "/");
      if (
        importerNorm.includes("/monaco/cjkWrapStrings") ||
        importerNorm === normalizedWrapPath
      ) {
        return null;
      }
      return cjkWrapStringsPath;
    },
  };
}

function monacoCjkWrapOptimizePlugin(): Plugin {
  const lineBreaksPath =
    "/monaco-editor/esm/vs/editor/common/viewModel/monospaceLineBreaksComputer.js";
  const fontMeasurePath =
    "/monaco-editor/esm/vs/editor/browser/config/fontMeasurements.js";
  const optimizeImport = `import { isCjkWrapOptimizeEnabled, isCjkWrapOptimizeFullWidthCodePoint } from ${JSON.stringify(cjkWrapOptimizePath)};\n`;
  return {
    name: "monaco-cjk-wrap-optimize",
    enforce: "pre",
    transform(code: string, id: string) {
      const norm = (id.split("?")[0] ?? "").replace(/\\/g, "/");
      if (norm.includes(fontMeasurePath)) {
        const next = code.replace(
          "this._createRequest('\\uff4d', 0 /* CharWidthRequestType.Regular */, all, null)",
          "this._createRequest('\u6C49', 0 /* CharWidthRequestType.Regular */, all, null)",
        );
        if (next === code) {
          const next2 = code.replace(
            'this._createRequest("\\uff4d", 0 /* CharWidthRequestType.Regular */, all, null)',
            'this._createRequest("\u6C49", 0 /* CharWidthRequestType.Regular */, all, null)',
          );
          return next2 === code ? null : { code: next2, map: null };
        }
        return { code: next, map: null };
      }
      if (!norm.includes(lineBreaksPath)) return null;
      let patched = code;
      let changed = false;
      const computeWidthNeedle =
        "function computeCharWidth(charCode, visibleColumn, tabSize, columnsForFullWidthChar) {\n    if (charCode === 9 /* CharCode.Tab */) {\n        return (tabSize - (visibleColumn % tabSize));\n    }\n    if (isFullWidthCharacter(charCode)) {\n        return columnsForFullWidthChar;\n    }";
      const computeWidthReplacement = `function computeCharWidth(charCode, visibleColumn, tabSize, columnsForFullWidthChar) {
    if (charCode === 9 /* CharCode.Tab */) {
        return (tabSize - (visibleColumn % tabSize));
    }
    if (isCjkWrapOptimizeEnabled() && isCjkWrapOptimizeFullWidthCodePoint(charCode)) {
        return columnsForFullWidthChar;
    }
    if (isFullWidthCharacter(charCode)) {
        return columnsForFullWidthChar;
    }`;
      if (patched.includes(computeWidthNeedle)) {
        patched = patched.replace(computeWidthNeedle, computeWidthReplacement);
        changed = true;
      }
      if (!changed) return null;
      if (
        !patched.includes(cjkWrapOptimizePath.replace(/\\/g, "/")) &&
        !patched.includes(cjkWrapOptimizePath)
      ) {
        patched = optimizeImport + patched;
      }
      return { code: patched, map: null };
    },
  };
}

const PDFJS_ASSET_DIRS = ["cmaps", "wasm", "standard_fonts", "iccs"] as const;
const PDFJS_DIST_ROOT = resolve(
  __tauriViteConfigDir,
  "node_modules/pdfjs-dist",
);

function mimeForPdfjsAsset(filePath: string): string {
  switch (extname(filePath).toLowerCase()) {
    case ".wasm":
      return "application/wasm";
    case ".js":
      return "text/javascript; charset=utf-8";
    default:
      return "application/octet-stream";
  }
}

function isPathInside(parent: string, child: string): boolean {
  const rel = relative(parent, child);
  return rel !== "" && !rel.startsWith("..") && !isAbsolute(rel);
}

function copyPdfjsAssetsTo(destRoot: string): void {
  for (const dir of PDFJS_ASSET_DIRS) {
    const from = join(PDFJS_DIST_ROOT, dir);
    if (!existsSync(from)) continue;
    cpSync(from, join(destRoot, dir), { recursive: true });
  }
}

function tryServePdfjsAsset(
  req: IncomingMessage,
  res: ServerResponse,
  next: () => void,
): void {
  const raw = (req.url ?? "").split("?")[0] ?? "";
  if (!raw.startsWith("/pdfjs/")) {
    next();
    return;
  }
  let rel = decodeURIComponent(raw.slice("/pdfjs/".length));
  rel = rel.replace(/\\/g, "/");
  const top = rel.split("/")[0] ?? "";
  if (
    !rel ||
    rel.includes("..") ||
    !(PDFJS_ASSET_DIRS as readonly string[]).includes(top)
  ) {
    res.statusCode = 400;
    res.end();
    return;
  }
  const file = resolve(PDFJS_DIST_ROOT, rel);
  if (
    !isPathInside(PDFJS_DIST_ROOT, file) ||
    !existsSync(file) ||
    !statSync(file).isFile()
  ) {
    res.statusCode = 404;
    res.end();
    return;
  }
  res.setHeader("Content-Type", mimeForPdfjsAsset(file));
  createReadStream(file).pipe(res);
}

function pdfjsAssetsPlugin(): Plugin {
  return {
    name: "pdfjs-assets",
    configureServer(server) {
      server.middlewares.use(tryServePdfjsAsset);
    },
    configurePreviewServer(server) {
      server.middlewares.use(tryServePdfjsAsset);
    },
    writeBundle(options) {
      if (!options.dir) return;
      copyPdfjsAssetsTo(join(options.dir, "pdfjs"));
    },
  };
}

const TAURI_WEBVIEW_CSP = [
  "default-src 'self' ipc: http://ipc.localhost tauri: http://tauri.localhost",
  "script-src 'self' 'unsafe-inline' 'unsafe-eval'",
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data: blob: asset: http://asset.localhost colortxt-local: http://colortxt-local.localhost https: http:",
  "media-src 'self' blob: data: colortxt-local: http://colortxt-local.localhost",
  "font-src 'self' data: blob: colortxt-local: http://colortxt-local.localhost https://colortxt-local.localhost",
  "frame-src 'self' blob:",
  "connect-src 'self' ipc: http://ipc.localhost tauri: http://tauri.localhost colortxt-local: http://colortxt-local.localhost ws: http://localhost:* http://127.0.0.1:* https:",
  "worker-src 'self' blob:",
].join("; ");

/**
 * Standalone Vite config for Tauri 2 dual-shell frontend (WebView2).
 * Outputs to `dist-tauri/` without touching Electron's `dist/`.
 */
export default defineConfig({
  root: resolve(__tauriViteConfigDir, "src/renderer"),
  base: "./",
  clearScreen: false,
  server: {
    port: 5178,
    strictPort: true,
  },
  resolve: {
    alias: {
      "@shared": resolve(__tauriViteConfigDir, "src/shared"),
      "@renderer": resolve(__tauriViteConfigDir, "src/renderer/src"),
      "node:sqlite": resolve(
        __tauriViteConfigDir,
        "scripts/stubs/node-sqlite-stub.ts",
      ),
    },
  },
  define: {
    __APP_DISPLAY_NAME__: APP_DISPLAY_NAME_JSON,
    __GITHUB_REPO_URL__: GITHUB_REPO_URL_JSON,
  },
  plugins: [
    monacoCjkWrapStringsPlugin(),
    monacoCjkWrapOptimizePlugin(),
    monacoLineSpacingPlugin(),
    pdfjsAssetsPlugin(),
    {
      name: "inject-app-display-name-and-tauri-csp-in-html",
      transformIndexHtml(html: string) {
        const withName = html.replaceAll(
          "%APP_DISPLAY_NAME%",
          APP_DISPLAY_NAME_LITERAL,
        );
        return withName.replace(
          /<meta\s+http-equiv="Content-Security-Policy"[\s\S]*?\/>/i,
          `<meta\n      http-equiv="Content-Security-Policy"\n      content="${TAURI_WEBVIEW_CSP}"\n    />`,
        );
      },
    },
    vue(),
    monacoEditorPlugin({
      languageWorkers: ["editorWorkerService", "typescript", "json"],
      customWorkers: [],
      publicPath: MONACO_EDITOR_WORKERS_PUBLIC_PATH,
      customDistPath(_root: string, outDir: string, base: string) {
        const normalizedBase =
          base === "/" || base === "./" || base === ""
            ? ""
            : String(base).replace(/^\.?\//, "");
        return join(
          resolve(outDir),
          normalizedBase,
          MONACO_EDITOR_WORKERS_PUBLIC_PATH,
        );
      },
    }),
  ],
  optimizeDeps: {
    include: ["markmap-lib", "markmap-view", "d3-cloud", "d3-scale"],
    exclude: ["monaco-editor"],
  },
  build: {
    outDir: resolve(__tauriViteConfigDir, "dist-tauri"),
    emptyOutDir: true,
    rollupOptions: {
      input: {
        index: resolve(__tauriViteConfigDir, "src/renderer/index.html"),
      },
    },
  },
});
