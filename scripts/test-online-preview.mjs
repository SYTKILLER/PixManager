import assert from "node:assert/strict";
import test from "node:test";
import { createPreviewLoader, selectPreview } from "../src/lib/onlinePreview.ts";

const item = { illust_id: 1, url_medium: "medium", url_square: "square", url_large: "large", url_original: "original" };
const missing = (id) => selectPreview({ ...item, illust_id: id, url_original: "" }, "original");
const flush = () => new Promise((resolve) => setImmediate(resolve));

function setup(t, loadDetail) {
  const previous = globalThis.IntersectionObserver;
  const root = {};
  globalThis.IntersectionObserver = class {
    constructor(callback, options) {
      this.callback = callback;
      this.options = options;
    }
    observe(target) {
      this.target = target;
      target.options = this.options;
      target.show = (isIntersecting) => this.callback([{ isIntersecting }]);
    }
    disconnect() { this.target.disconnected = true; }
  };
  t.after(() => {
    if (previous) globalThis.IntersectionObserver = previous;
    else delete globalThis.IntersectionObserver;
  });
  const observe = createPreviewLoader(loadDetail);
  return (source) => {
    const card = { closest: (selector) => selector === ".view-scroll" ? root : null, urls: [] };
    card.stop = observe(card, source, (url) => card.urls.push(url));
    assert.equal(card.options.root, root);
    return card;
  };
}

test("列表只在接近视口时首次加载，现有原图地址无需详情请求", (t) => {
  const mount = setup(t, () => assert.fail("不应补查详情"));
  for (const quality of ["medium", "large", "original"]) {
    const card = mount(selectPreview(item, quality));
    assert.equal(card.options.rootMargin, "240px 0px");
    card.show(false);
    assert.deepEqual(card.urls, []);
    card.show(true);
    card.show(true);
    assert.deepEqual(card.urls, [quality]);
    assert.equal(card.disconnected, true);
  }
  const stale = mount(selectPreview(item, "large"));
  stale.stop();
  stale.show(true);
  assert.deepEqual(stale.urls, []);
});

test("缺少原图时只给可见卡片补详情，合并重复请求并移除已滚出的排队任务", async (t) => {
  const called = [];
  const requests = new Map();
  const mount = setup(t, (id) => {
    called.push(id);
    return new Promise((resolve) => requests.set(id, resolve));
  });
  const first = mount(missing(1));
  assert.equal(first.options.rootMargin, "0px");
  first.show(false);
  assert.deepEqual(called, []);
  first.show(true);
  first.show(false);
  const same = mount(missing(1));
  same.show(true);
  const gone = mount(missing(2));
  gone.show(true);
  gone.show(false);
  const second = mount(missing(3));
  second.show(true);
  const third = mount(missing(4));
  third.show(true);
  assert.deepEqual(called, [1]);
  await new Promise((resolve) => setTimeout(resolve, 950));
  assert.deepEqual(called, [1, 3]);
  requests.get(1)({ original_urls: ["p0", "p1"], page_count: 2 });
  await flush();
  assert.deepEqual(called, [1, 3, 4]);
  assert.deepEqual(first.urls, []);
  assert.deepEqual(same.urls, ["p0"]);
  assert.deepEqual(gone.urls, []);
  second.stop();
  requests.get(3)({ original_urls: ["stale"], page_count: 1 });
  requests.get(4)({ original_urls: ["p1"], page_count: 2 });
  await flush();
  assert.deepEqual(second.urls, []);
  assert.deepEqual(third.urls, ["large"]);
});

test("补查异常时回退大图，普通画质缺图时回退方图", async (t) => {
  const mount = setup(t, async () => { throw new Error("offline"); });
  const card = mount(missing(5));
  card.show(true);
  await flush();
  assert.deepEqual(card.urls, ["large"]);
  assert.equal(selectPreview({ ...item, url_medium: "", url_large: "" }, "large").url, "square");
});
