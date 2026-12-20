#!/usr/bin/env node
"use strict";

const crypto = require("node:crypto");
const fs = require("node:fs");
const https = require("node:https");
const path = require("node:path");

const pkg = require("../package.json");

const REPO = process.env.SUZU_RELEASE_REPO || "sylin-org/suzu";
const VENDOR_DIR = path.join(__dirname, "..", "vendor");

const TARGET_MAP = {
  "win32-x64": { asset: "suzu-windows-x86_64.exe", bin: "suzu.exe" },
  "linux-x64": { asset: "suzu-linux-x86_64", bin: "suzu" },
  "linux-ia32": { asset: "suzu-linux-i686", bin: "suzu" },
  "linux-arm64": { asset: "suzu-linux-aarch64", bin: "suzu" },
};

function resolveTarget() {
  const key = `${process.platform}-${process.arch}`;
  const entry = TARGET_MAP[key];
  if (!entry) {
    throw new Error(
      `Unsupported platform '${key}'. Supported: ${Object.keys(TARGET_MAP).join(", ")}`
    );
  }
  return entry;
}

function binaryPath() {
  return path.join(VENDOR_DIR, resolveTarget().bin);
}

function downloadBuffer(url, redirects = 0) {
  if (redirects > 5) {
    return Promise.reject(new Error(`Too many redirects fetching ${url}`));
  }
  return new Promise((resolve, reject) => {
    const req = https.get(
      url,
      { headers: { "User-Agent": `@sylin-org/suzu/${pkg.version}` } },
      (res) => {
        if (
          res.statusCode >= 300 &&
          res.statusCode < 400 &&
          res.headers.location
        ) {
          res.resume();
          const next = new URL(res.headers.location, url).toString();
          resolve(downloadBuffer(next, redirects + 1));
          return;
        }
        if (res.statusCode !== 200) {
          res.resume();
          reject(new Error(`HTTP ${res.statusCode} fetching ${url}`));
          return;
        }
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () => resolve(Buffer.concat(chunks)));
        res.on("error", reject);
      }
    );
    req.on("error", reject);
  });
}

async function ensureBinary() {
  const target = resolveTarget();
  const dest = path.join(VENDOR_DIR, target.bin);
  if (fs.existsSync(dest)) {
    return dest;
  }

  const tag = process.env.SUZU_RELEASE_TAG || `v${pkg.version}`;
  const baseUrl = `https://github.com/${REPO}/releases/download/${tag}`;

  const [binData, sumsRaw] = await Promise.all([
    downloadBuffer(`${baseUrl}/${target.asset}`),
    downloadBuffer(`${baseUrl}/SHA256SUMS.txt`),
  ]);

  const sumsText = sumsRaw.toString("utf8");
  const expectedLine = sumsText
    .split(/\r?\n/)
    .find((line) => line.trim().endsWith(` ${target.asset}`));
  if (!expectedLine) {
    throw new Error(`Checksum for ${target.asset} not found in SHA256SUMS.txt`);
  }
  const expected = expectedLine.trim().split(/\s+/)[0].toLowerCase();
  const actual = crypto.createHash("sha256").update(binData).digest("hex");
  if (actual !== expected) {
    throw new Error(
      `SHA-256 mismatch for ${target.asset}: expected ${expected}, got ${actual}`
    );
  }

  fs.mkdirSync(VENDOR_DIR, { recursive: true });
  const tmp = `${dest}.tmp-${process.pid}`;
  fs.writeFileSync(tmp, binData, { mode: 0o755 });
  fs.renameSync(tmp, dest);
  if (process.platform !== "win32") {
    fs.chmodSync(dest, 0o755);
  }
  return dest;
}

module.exports = { ensureBinary, binaryPath, resolveTarget };

if (require.main === module) {
  if (process.env.SUZU_SKIP_DOWNLOAD === "1") {
    process.exit(0);
  }
  ensureBinary()
    .then((p) => {
      console.log(`suzu: ready at ${p}`);
    })
    .catch((err) => {
      console.warn(`suzu: deferred download (${err.message})`);
    });
}
