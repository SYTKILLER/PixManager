// 用实际的本地作品列表和浏览器滚动锚定行为验证触底追加。无需读写图库。
import { runBrowserTest } from "./browser-test.mjs";

const fixture = `
import { createRoot } from "react-dom/client";
import { Sidebar } from "./src/components/sidebar/Sidebar";
import { ArtworkList } from "./src/components/wall/ArtworkList";
import { useUi } from "./src/stores/ui";
import "./src/styles/global.css";

const root = document.querySelector(".view-scroll");
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const pages = [];
let shortPage = false;
let imports = 0;
let statsCalls = 0;
const batches = [];
let measuring = false;
let queryMs = 0;
let size = 0;
window.__TAURI_INTERNALS__ = {
  convertFileSrc: path => path,
  invoke: async (cmd, args) => {
    if (cmd === "get_stats") { statsCalls++; return null; }
    if (!args?.query?.page) return null;
    const { page, page_size } = args.query;
    const batch = cmd === "refresh_artworks" ? args.pageCount : 1;
    if (cmd === "refresh_artworks") batches.push([page, batch]);
    pages.push(page);
    size = page_size;
    const start = performance.now();
    const version = imports;
    await wait(measuring ? 2 : 50);
    queryMs += performance.now() - start;
    // 短页让哨兵在追加后仍留在 800px 预加载范围内。
    const count = shortPage && page === 2 ? 1 : page_size * batch;
    const items = Array.from({ length: count }, (_, i) => {
      const id = 10000 + version - ((page - 1) * page_size + i);
      return { id, pixiv_id: id, title: String(id), author_name: "test",
        page_count: 1, cover_width: 300, cover_height: 200 + (id % 5) * 50 };
    });
    const total = page_size * (measuring ? 40 : 5) + version;
    return { items, page: page + batch - 1, total, total_pages: Math.ceil(total / page_size) };
  },
};
const send = data => fetch("/result", { method: "POST", body: JSON.stringify(data) });
window.onerror = message => send({ error: String(message) });
async function check(layout, short = false, depth = 0) {
  const measure = depth > 0;
  measuring = measure;
  imports = 0;
  batches.length = 0;
  shortPage = short;
  pages.length = 0;
  useUi.setState({ layout });
  const mount = document.createElement("div");
  mount.style.height = "100%";
  root.replaceChildren(mount);
  const app = createRoot(mount);
  app.render(<>{measure && <div hidden><Sidebar /></div>}<ArtworkList refreshOnImport={measure} /></>);
  const until = async condition => {
    for (let n = 0; n < 100; n++) {
      if (condition()) return;
      await wait(30);
    }
    throw Error(layout + " 超时，页码 " + pages + "，内容 " + root.innerText.slice(-120));
  };
  await until(() => root.scrollHeight > 2 * root.clientHeight);
  await wait(200);
  const sequence = Array.from({ length: depth || 3 }, (_, i) => i + 1);
  for (const page of sequence.slice(1)) {
    if (short && page === 3) {
      // 先离开预加载区，再进入才能触发下一页。
      root.scrollTop = 0;
      await wait(150);
    }
    const height = root.scrollHeight;
    root.scrollTop = height;
    const top = root.scrollTop;
    await until(() => root.scrollHeight > height);
    await wait(measure ? 100 : 500);
    if (Math.abs(root.scrollTop - top) > 1 || pages.join() !== sequence.slice(0, page).join()) {
      throw Error(layout + " scrollTop " + top + " -> " + root.scrollTop + ", pages " + pages);
    }
  }
  if (measure) {
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "a", ctrlKey: true, bubbles: true }));
    await until(() => root.querySelector("[data-selecting]"));
    const top = root.scrollTop;
    pages.length = 0;
    statsCalls = 0;
    queryMs = 0;
    const start = performance.now();
    for (let i = 0; i < 10; i++) {
      if (i) await wait(100);
      imports++;
      useUi.getState().markArtworkImported();
    }
    await until(() => root.innerText.includes((size * 40 + imports) + " 件作品"));
    const elapsed = Math.round(performance.now() - start);
    await wait(500);
    if (Math.abs(root.scrollTop - top) > 1 || !root.querySelector("[data-selecting]")) {
      throw Error("连续入库后丢失滚动位置或勾选");
    }
    const stats = pages.length + " calls, " + Math.round(queryMs) + " ms mock IPC, " + elapsed + " ms elapsed";
    const expected = depth === 31 ? [[1, 30], [31, 1]] : [[1, depth]];
    if (pages.length !== expected.length || JSON.stringify(batches) !== JSON.stringify(expected) || statsCalls !== 1) {
      throw Error(stats + ": " + pages + " batches " + batches + " stats " + statsCalls);
    }
    root.scrollTop = 0;
    await until(() => root.querySelector('[title="10010"]'));
    for (const id of [10010, 10001, 10000]) {
      const card = root.querySelector('[title="' + id + '"]')?.closest("[data-selected]");
      if (card?.dataset.selected !== String(id <= 10000)) throw Error("错误勾选 " + id);
    }
    app.unmount();
    return layout + " import burst (" + depth + " pages): " + stats + " passed";
  }
  app.unmount();
  return layout + (short ? " short page" : "") + " passed";
}
(async () => {
  const results = [];
  for (const layout of ["grid", "masonry"]) {
    try { results.push(await check(layout)); }
    catch (error) { results.push(String(error)); }
  }
  results.push(await check("grid", true));
  results.push(await check("grid", false, 15));
  results.push(await check("masonry", false, 15));
  results.push(await check("grid", false, 31));
  send(results.every(value => value.endsWith("passed")) ? results : {error: results.join("; ")});
})().catch(error => send({ error: String(error) }));
`;

await runBrowserTest("wall-scroll", fixture);
