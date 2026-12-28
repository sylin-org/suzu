#!/usr/bin/env node
"use strict";

const crypto = require("node:crypto");
const fs = require("node:fs");
const https = require("node:https");
const path = require("node:path");

const pkg = require("../package.json");
const checksums = require("../checksums.json");

const REPO = process.env.SUZU_RELEASE_REPO || "sylin-org/suzu";
const VENDOR_DIR = path.join(__dirname, "..", "vendor");

const TARGET_MAP = {
  "win32-x64": { asset: "suzu-windows-x86_64.exe", bin: "suzu.exe" },
  "linux-x64": { asset: "suzu-linux-x86_64", bin: "suzu" },
  "linux-ia32": { asset: "suzu-linux-i686", bin: "suzu" },
  "linux-arm64": { asset: "suzu-linux-aarch64", bin: "suzu" },
  "freebsd-x64": { asset: "suzu-freebsd-x86_64", bin: "suzu" },
};

function resolveTarget(platform = process.platform, arch = process.arch) {
  const key = `${platform}-${arch}`;
  const entry = TARGET_MAP[key];
  if (!entry) {
    throw new Error(
      `Unsupported platform '${key}'. Supported: ${Object.keys(TARGET_MAP).join(", ")}`
    );
  }
  return entry;
}

function binaryPath(platform = process.platform, arch = process.arch) {
  return path.join(VENDOR_DIR, resolveTarget(platform, arch).bin);
}

function sha256Hex(buffer) {
  return crypto.createHash("sha256").update(buffer).digest("hex");
}

function verifyChecksum(buffer, expectedHash, label) {
  if (!/^[0-9a-f]{64}$/i.test(expectedHash || "")) {
    throw new Error(`Invalid expected SHA-256 hash for ${label}`);
  }
  const actual = sha256Hex(buffer);
  if (actual !== expectedHash.toLowerCase()) {
    throw new Error(
      `SHA-256 mismatch for ${label}: expected ${expectedHash.toLowerCase()}, got ${actual}`
    );
  }
  return actual;
}

function pinnedChecksumFor(asset, manifest = checksums) {
  if (
    manifest &&
    manifest.binaries &&
    typeof manifest.binaries[asset] === "string" &&
    /^[a-f0-9]{64}$/i.test(manifest.binaries[asset])
  ) {
    return manifest.binaries[asset].toLowerCase();
  }
  return null;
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

function cachedBinary(dest, asset, expected, version = pkg.version) {
  if (!fs.existsSync(dest)) return false;
  // Development checkouts have no baked pins. Only reuse a previously verified
  // download of this exact package version and platform when offline.
  if (!expected) {
    const receipt = dest + ".sha256";
    if (!fs.existsSync(receipt)) return false;
    const record = JSON.parse(fs.readFileSync(receipt, "utf8"));
    if (record.version !== version || record.asset !== asset) return false;
    expected = record.digest;
  }
  verifyChecksum(fs.readFileSync(dest), expected, asset);
  return true;
}

function replaceFile(dest, data, mode) {
  const tmp = dest + ".tmp-" + process.pid + "-" + crypto.randomBytes(8).toString("hex");
  const fd = fs.openSync(tmp, "wx", mode);
  try {
    try {
      fs.writeFileSync(fd, data);
    } finally {
      fs.closeSync(fd);
    }
    fs.renameSync(tmp, dest);
  } catch (err) {
    fs.rmSync(tmp, { force: true });
    throw err;
  }
}

async function ensureBinary() {
  const target = resolveTarget();
  const dest = path.join(VENDOR_DIR, target.bin);
  const pin = pinnedChecksumFor(target.asset);
  if (cachedBinary(dest, target.asset, pin)) return dest;

  const tag = process.env.SUZU_RELEASE_TAG || `v${pkg.version}`;
  const baseUrl = `https://github.com/${REPO}/releases/download/${tag}`;

  let expected = pin;
  let binData;
  if (expected) {
    binData = await downloadBuffer(`${baseUrl}/${target.asset}`);
  } else {
    const [downloaded, sumsRaw] = await Promise.all([
      downloadBuffer(`${baseUrl}/${target.asset}`),
      downloadBuffer(`${baseUrl}/SHA256SUMS.txt`),
    ]);
    binData = downloaded;
    const expectedLine = sumsRaw
      .toString("utf8")
      .split(/\r?\n/)
      .find((line) => line.trim().endsWith(` ${target.asset}`));
    if (!expectedLine) {
      throw new Error(
        `Checksum for ${target.asset} not found in SHA256SUMS.txt`
      );
    }
    expected = expectedLine.trim().split(/\s+/)[0].toLowerCase();
  }

  verifyChecksum(binData, expected, target.asset);

  fs.mkdirSync(VENDOR_DIR, { recursive: true });
  replaceFile(dest, binData, 0o755);
  if (!pin) {
    const receipt = { asset: target.asset, version: pkg.version, digest: expected };
    replaceFile(dest + ".sha256", JSON.stringify(receipt), 0o644);
  }
  return dest;
}

module.exports = {
  ensureBinary,
  cachedBinary,
  binaryPath,
  resolveTarget,
  pinnedChecksumFor,
  verifyChecksum,
  sha256Hex,
  TARGET_MAP,
};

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
