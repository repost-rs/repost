const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { resolve } = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const script = readFileSync(resolve(__dirname, "../static/appearance.js"), "utf8");
const key = "repost-appearance";

function appearance(storage = new Map()) {
  const dataset = {};
  const window = {};
  vm.runInNewContext(script, {
    window,
    localStorage: {
      getItem: (name) => storage.get(name) ?? null,
      setItem: (name, value) => storage.set(name, value),
    },
    document: {
      documentElement: { dataset },
      createElement(tag) {
        const children = [];
        const listeners = new Map();
        return {
          tag, children, dataset: {},
          append: (...nodes) => children.push(...nodes),
          setAttribute() {},
          addEventListener: (event, callback) => listeners.set(event, callback),
          dispatch: (event) => listeners.get(event)(),
        };
      },
    },
  });
  return { dataset, ...window.RepostAppearance };
}

function find(node, predicate) {
  if (predicate(node)) return node;
  for (const child of node.children) {
    const result = find(child, predicate);
    if (result) return result;
  }
}

test("legacy preferences gain a default font; font changes and resets persist", () => {
  const storage = new Map([[key, JSON.stringify({ accent: "teal", density: "compact" })]]);
  const page = appearance(storage);
  page.configure({ default_theme: "dark", default_accent: "blue" });
  assert.equal(page.dataset.font, "editorial");
  assert.equal(page.dataset.accent, "teal");

  const panel = page.panel();
  const mono = find(panel, (node) => node.tag === "input" && node.value === "mono");
  mono.checked = true;
  mono.dispatch("change");
  assert.equal(page.dataset.font, "mono");
  const reloaded = appearance(storage);
  reloaded.apply();
  assert.equal(reloaded.dataset.font, "mono");
  assert.equal(reloaded.dataset.density, "compact");

  find(panel, (node) => node.tag === "button" && node.textContent === "Reset appearance").dispatch("click");
  assert.equal(page.dataset.font, "editorial");
  assert.equal(page.dataset.accent, "blue");
  assert.equal(page.dataset.theme, "dark");
  assert.equal(mono.checked, false);
  assert.equal(JSON.parse(storage.get(key)).font, "editorial");
});

test("unrecognized font settings fall back without discarding valid preferences", () => {
  const page = appearance(new Map([[key, JSON.stringify({ font: "unknown", theme: "dark" })]]));
  page.apply();
  assert.equal(page.dataset.font, "editorial");
  assert.equal(page.dataset.theme, "dark");
});
