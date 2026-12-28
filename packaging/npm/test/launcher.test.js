"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");

const pkg = require("../package.json");
const checksums = require("../checksums.json");
const {
  resolveTarget,
  pinnedChecksumFor,
  verifyChecksum,
  sha256Hex,
} = require("../bin/install");

test("resolves all supported platform/arch combinations", () => {
  assert.deepEqual(resolveTarget("win32", "x64"), {
    asset: "suzu-windows-x86_64.exe",
    bin: "suzu.exe",
  });
  assert.deepEqual(resolveTarget("linux", "x64"), {
    asset: "suzu-linux-x86_64",
    bin: "suzu",
  });
  assert.deepEqual(resolveTarget("linux", "ia32"), {
    asset: "suzu-linux-i686",
    bin: "suzu",
  });
  assert.deepEqual(resolveTarget("linux", "arm64"), {
    asset: "suzu-linux-aarch64",
    bin: "suzu",
  });
  assert.deepEqual(resolveTarget("freebsd", "x64"), {
    asset: "suzu-freebsd-x86_64",
    bin: "suzu",
  });
  assert.throws(() => resolveTarget("darwin", "x64"), /Unsupported platform/);
});

test("checksums.json version matches package.json", () => {
  assert.equal(checksums.version, pkg.version);
  assert.equal(checksums.algorithm, "sha256");
});

test("verifyChecksum accepts exact digest and rejects tampered bytes", () => {
  const payload = Buffer.from("suzu-test-binary-bytes");
  const digest = sha256Hex(payload);
  assert.equal(verifyChecksum(payload, digest, "suzu-test"), digest);
  assert.throws(
    () => verifyChecksum(Buffer.from("tampered"), digest, "suzu-test"),
    /SHA-256 mismatch/
  );
  assert.throws(
    () => verifyChecksum(payload, "not-a-hash", "suzu-test"),
    /Invalid expected SHA-256/
  );
});

test("pinnedChecksumFor reads 64-hex hashes and ignores empty dev manifests", () => {
  const digest = "a".repeat(64);
  assert.equal(
    pinnedChecksumFor("suzu-linux-i686", {
      binaries: { "suzu-linux-i686": digest },
    }),
    digest
  );
  assert.equal(pinnedChecksumFor("suzu-linux-i686", { binaries: {} }), null);
});

test("cached launcher verifies bytes and receipt identity before execution", () => {
  const fs = require("node:fs");
  const { cachedBinary } = require("../bin/install");
  const dir = fs.mkdtempSync(require("node:path").join(require("node:os").tmpdir(), "suzu-cache-"));
  try {
    const file = dir + "/binary";
    fs.writeFileSync(file, "checked");
    const pin = sha256Hex(Buffer.from("checked"));
    assert.ok(cachedBinary(file, "asset", pin));
    assert.equal(cachedBinary(file, "asset", null), false);
    fs.writeFileSync(file + ".sha256", JSON.stringify({version: pkg.version, asset: "asset", digest: pin}));
    assert.equal(cachedBinary(file, "asset", null, "old"), false);
    assert.ok(cachedBinary(file, "asset", null));
    fs.writeFileSync(file, "changed");
    assert.throws(() => cachedBinary(file, "asset", pin), /SHA-256 mismatch/i);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
