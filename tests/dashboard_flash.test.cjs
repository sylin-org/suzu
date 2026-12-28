// Exercise the actual embedded client with synthetic inventory and no network.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");

test("replacement invalidates a pending flash, fresh confirmation posts the exact plan", async () => {
  const elements = new Map();
  function element(id) {
    if (!elements.has(id)) {
      const handlers = {};
      elements.set(id, {
        dataset: {}, style: {removeProperty() {}, setProperty() {}}, classList: { add() {}, remove() {}, toggle() {} },
        querySelectorAll: () => [], querySelector: () => null,
        replaceChildren() {}, setAttribute() {}, removeAttribute() {},
        addEventListener(key, fn) { handlers[key] = fn; },
        click() { return handlers.click(); },
        showModal() { this.open = true; },
        close(value = "") { this.open = false; this.returnValue = value; handlers.close?.(); },
      });
    }
    return elements.get(id);
  }
  const tab = element("tab");
  tab.dataset.view = "displays";
  const document = {
    body: element("body"), getElementById: element, addEventListener() {},
    querySelectorAll: selector => selector === ".tab[data-view]" ? [tab] : [],
  };
  const events = {};
  const posts = [];
  const images = { "esp8266-oled": { sha256: "a".repeat(64), pack: "b".repeat(64) } };
  let token;
  function inventory(next) {
    token = next;
    events.devices({ data: JSON.stringify({
      targets: { COM5: token }, devices: [],
      ports: [{ port: "COM5", status: "candidate", matching_boards: Object.keys(images) }],
    }) });
  }
  const source = readFileSync(join(__dirname, "../crates/suzu/ui/app.js"), "utf8");
  vm.runInNewContext(source, {
    document, HTMLDialogElement: class {}, setInterval() {}, setTimeout() {}, clearTimeout() {},
    EventSource: class { addEventListener(name, handler) { events[name] = handler; } },
    async fetch(url, options) {
      if (options?.method === "POST") posts.push([url, JSON.parse(options.body)]);
      return { ok: true, json: async () => ({ token, images }), text: async () => "ok" };
    },
  });
  inventory("first");
  tab.click();
  const dialog = element("confirm-dialog");
  await element("act-flash-port").click();
  assert.equal(dialog.open, true);
  inventory("second");
  assert.equal(dialog.open, false);
  dialog.close("flash");
  assert.equal(posts.length, 0);
  await element("act-flash-port").click();
  dialog.close("flash");
  assert.deepEqual(posts, [["/api/v1/devices/COM5/flash/verified", { plan: {token: "second", images} }]]);
});
