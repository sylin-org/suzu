#!/usr/bin/env node
"use strict";

const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const { binaryPath, ensureBinary } = require("./install");

async function main() {
  let bin = binaryPath();
  if (!fs.existsSync(bin)) {
    bin = await ensureBinary();
  }
  const res = spawnSync(bin, process.argv.slice(2), { stdio: "inherit" });
  if (res.error) {
    console.error(`suzu: failed to launch ${bin}: ${res.error.message}`);
    process.exit(1);
  }
  process.exit(res.status ?? 0);
}

main().catch((err) => {
  console.error(`suzu: ${err.message}`);
  process.exit(1);
});
