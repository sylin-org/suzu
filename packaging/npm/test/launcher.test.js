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
