const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const window = {};
function createElement(tag) {
  return {
    tag, children: [], attributes: {}, events: {},
    append(...nodes) { this.children.push(...nodes); },
    prepend(node) { this.children.unshift(node); },
    setAttribute(name, value) { this.attributes[name] = value; },
    addEventListener(name, handler) { this.events[name] = handler; },
    focus() {},
    remove() { this.removed = true; },
  };
}
vm.runInNewContext(fs.readFileSync(path.join(__dirname, "../static/media.js"), "utf8"), {
  window, URL, document: { createElement },
});
const match = (url) => window.RepostMedia.match(new URL(url));

test("normalizes only supported cloud preview URLs", () => {
  const key = "k".repeat(43);
  const mega = match(`https://mega.nz/file/ABCDef12#${key}`);
  assert.equal(mega.url, `https://mega.nz/embed/ABCDef12#${key}`);
  assert.equal(mega.cloud, true);
  const drive = match("https://drive.google.com/file/d/aZ1-_a/view?resourcekey=0-shared&next=evil");
  assert.equal(drive.url, "https://drive.google.com/file/d/aZ1-_a/preview?resourcekey=0-shared");
  const onedrive = match("https://onedrive.live.com/embed?resid=ABCD%21100&authkey=%21public&other=https://evil.example");
  assert.equal(onedrive.url, "https://onedrive.live.com/embed?resid=ABCD%21100&authkey=%21public");
  assert.equal(match("https://filedn.eu/account/public/preview.AVIF").type, "img");
  assert.equal(match("https://filedn.com/account/public/clip.mp4").type, "video");
});

test("keeps encrypted or non-embeddable shares as external cards", () => {
  for (const [url, provider] of [
    ["https://drive.proton.me/urls/ABCDef12#secret", "Proton Drive"],
    ["https://u.pcloud.link/publink/show?code=Xz123", "pCloud"],
    ["https://e.pcloud.link/publink/show?code=Xz123", "pCloud"],
    ["https://1drv.ms/v/s!hello?e=abcd", "OneDrive"],
    ["https://mega.nz/folder/ABCDef12#secret", "MEGA"],
  ]) {
    const media = match(url);
    assert.equal(media.type, "link");
    assert.equal(media.provider, provider);
    assert.equal(media.url, url);
  }
});

test("does not create previews for lookalike hosts, unsafe URLs, or HTML files", () => {
  for (const url of [
    "https://drive.google.com.evil.example/file/d/example/view",
    "https://drive.google.com@evil.example/file/d/example/view",
    "https://user:password@drive.google.com/file/d/example/view",
    "https://drive.google.com:444/file/d/example/view",
    "http://filedn.com/account/video.mp4",
    "https://filedn.com/account/not-media.html",
    "javascript:alert(1)",
  ]) assert.equal(match(url), undefined, url);
  assert.equal(match("https://youtu.be/aqz-KE-bpKQ").type, "iframe");
  assert.equal(match("https://i.imgur.com/example.webp").type, "img");
});

test("cloud cards do not create external frames until a reader opts in", () => {
  const source = "https://drive.google.com/file/d/example/view";
  const card = window.RepostMedia.render(match(source), source);
  assert.deepEqual(card.children.map((item) => item.tag), ["figcaption"]);
  const [, preview, original] = card.children[0].children;
  assert.equal(original.href, source);
  assert.equal(original.rel, "noopener noreferrer nofollow ugc");
  preview.events.click();
  const iframe = card.children[0];
  assert.equal(iframe.tag, "iframe");
  assert.equal(iframe.src, "https://drive.google.com/file/d/example/preview");
  assert.equal(iframe.referrerPolicy, "no-referrer");
  assert.equal(iframe.attributes.sandbox, "allow-scripts allow-same-origin allow-presentation");
  assert.equal(preview.removed, true);
  const proton = "https://drive.proton.me/urls/example#key";
  const external = window.RepostMedia.render(match(proton), proton);
  assert.deepEqual(external.children[0].children.map((item) => item.tag), ["strong", "a"]);
});
