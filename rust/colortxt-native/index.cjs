"use strict";

const fs = require("node:fs");
const path = require("node:path");

function resolvePlatformBinaryName() {
  const { platform, arch } = process;
  if (platform === "win32") {
    if (arch === "x64") return "colortxt_native.win32-x64-msvc.node";
    if (arch === "arm64") return "colortxt_native.win32-arm64-msvc.node";
    if (arch === "ia32") return "colortxt_native.win32-ia32-msvc.node";
  } else if (platform === "darwin") {
    if (arch === "arm64") return "colortxt_native.darwin-arm64.node";
    if (arch === "x64") return "colortxt_native.darwin-x64.node";
  } else if (platform === "linux") {
    if (arch === "x64") return "colortxt_native.linux-x64-gnu.node";
    if (arch === "arm64") return "colortxt_native.linux-arm64-gnu.node";
  }
  return `colortxt_native.${platform}-${arch}.node`;
}

function loadNativeBinding() {
  const platformName = resolvePlatformBinaryName();
  const candidates = [
    path.join(__dirname, platformName),
    path.join(__dirname, "colortxt_native.node"),
    path.resolve(__dirname, "..", "target", "release", platformName),
    path.resolve(__dirname, "..", "target", "release", "colortxt_native.node"),
  ];

  const loadErrors = [];
  for (const candidate of candidates) {
    if (!fs.existsSync(candidate)) continue;
    try {
      return require(candidate);
    } catch (err) {
      loadErrors.push(`${candidate}: ${err && err.message ? err.message : String(err)}`);
    }
  }

  const detail =
    loadErrors.length > 0
      ? `Load errors: ${loadErrors.join("; ")}`
      : `Checked paths: ${candidates.join(", ")}`;
  throw new Error(
    `Failed to load colortxt-native addon (${process.platform}-${process.arch}). ${detail}`,
  );
}

module.exports = loadNativeBinding();
