import { runBrowserTest } from "./browser-test.mjs";

await runBrowserTest("viewer", `
import { createRoot } from "react-dom/client";
import { OnlineViewer } from "./src/components/online/OnlineViewer";
import { useUi } from "./src/stores/ui";
import "./src/styles/global.css";
import "./src/lib/contextMenu";

const send = data => fetch("/result", { method: "POST", body: JSON.stringify(data) });
window.addEventListener("error", e => send({ error: e.message }));
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const check = (ok, msg) => { if (!ok) throw Error(msg); };
const find = sel => document.querySelector(sel);
const requests = [];
const saves = [];
let link, copied;
Object.defineProperty(navigator, "clipboard", { value: {
  writeText: async text => { link = text; },
  write: async ([entry]) => { copied = await entry.getType("image/png"); },
}});
const cdn = (index, size) => "https://i.pximg.net/c/" + size + "x" + size +
  "_70/img-master/img/2025/07/15/12/00/10/4_p" + index + "_master1200.jpg";
const until = async (test, msg) => {
  for (let i = 0; i < 100; i++) {
    if (test()) return;
    await wait(20);
  }
  throw Error(msg + " " + JSON.stringify(requests));
};
const item = id => ({ illust_id: id, is_r18: id === 3, url_square: id === 3 ? "square" : undefined, artwork_type: "manga", page_count: id === 3 ? 1000 : id === 5 || id === 6 ? id : 50, title: "test",
  user_id: 1, user_name: "A", author_name: "A", description: "", tags: [], total_view: 0, total_bookmarks: 0 });
let release;
let releasePrefetch;
const held = new Promise(done => { releasePrefetch = done; });
window.__TAURI_INTERNALS__ = {
  transformCallback: () => 1,
  convertFileSrc: path => "data:image/svg+xml," + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="1600"/>') + "#" + path,
  invoke: async (cmd, args) => {
    if (cmd === "online_save_image") { saves.push(args); return true; }
    if (cmd === "online_illust_detail") {
      const urls = size => Array.from({ length: item(args.illustId).page_count }, (_, i) => args.illustId + size + (i + 1));
      const thumbnail_urls = urls("t");
      if (args.illustId === 4) thumbnail_urls.splice(0, 5, cdn(0, 540), cdn(1, 540), "square-only", "", "other");
      return { ...item(args.illustId), image_urls: urls("p"), thumbnail_urls, original_urls: urls("o") };
    }
    if (cmd === "online_image") {
      requests.push(args.url);
      if (args.url === "1o20") throw Error("original unavailable");
      if (args.url === cdn(1, 360)) throw Error("size unavailable");
      if (args.url === "6p2" || args.url === "6p3") await held;
      if (args.url === "1p30") await new Promise(done => { release = done; });
      return args.url;
    }
    if (cmd === "online_illust_related") return { items: [], next: null };
    return null;
  }
};
const open = id => useUi.getState().openOnlineViewer(item(id));
const image = () => find(".viewer-primary-image");
const showing = path => image()?.src.endsWith("#" + path) && image().naturalWidth;
const rightClick = target => target.dispatchEvent(new MouseEvent("contextmenu", {
  button: 2, clientX: 160, clientY: 120, bubbles: true, cancelable: true,
}));
const menuButtons = () => Array.from(document.querySelectorAll(".ctx-menu .ctx-item"));
const menuEntry = label => menuButtons().find(b => b.lastChild.textContent === label);
const choose = async label => {
  check(!rightClick(image()), "主图应取消原生菜单");
  await until(() => menuEntry(label), "右键菜单 " + label);
  check(!menuEntry(label).disabled, "菜单应可用 " + label);
  menuEntry(label).click();
  await until(() => !find(".ctx-menu"), "选择后关闭菜单");
};
const jump = page => {
  const input = find(".viewer-page-jump input");
  input.focus();
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(input, String(page));
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.form.requestSubmit();
};
(async () => {
  useUi.setState({ mode: "online", wheelPages: false });
  createRoot(find(".view-scroll")).render(<OnlineViewer />);
  open(1);
  await until(() => showing("1p1") && requests.includes("1p4") && document.querySelectorAll(".viewer-thumbnail img").length === 5, "首屏");
  check(requests.length === 9 && !requests.includes("1p5"), "首屏仅取五张小图和四张大图");
  const stage = find(".viewer-stage");
  const before = image().getBoundingClientRect();
  const x = Math.round(before.left + before.width * 0.7);
  const y = Math.round(before.top + before.height * 0.3);
  stage.dispatchEvent(new WheelEvent("wheel", { clientX: x, clientY: y, deltaY: -100, cancelable: true }));
  await until(() => image().getBoundingClientRect().width > before.width, "滚轮缩放");
  await wait(100);
  const after = image().getBoundingClientRect();
  const dx = after.left + (x - before.left) * after.width / before.width - x;
  const dy = after.top + (y - before.top) * after.height / before.height - y;
  check(Math.hypot(dx, dy) < 1, "缩放锚点偏移 " + [dx,dy]);
  check(!rightClick(document.body), "空白区域禁用原生菜单");
  check(rightClick(find(".viewer-page-jump input")), "保留输入框原生菜单");
  const editor = document.createElement("div");
  editor.contentEditable = "true";
  editor.innerHTML = "<span>文字</span>";
  document.body.append(editor);
  check(rightClick(editor.firstChild), "保留可编辑区域原生菜单");
  editor.remove();
  const originalButton = () => Array.from(document.querySelectorAll(".viewer-toolbar-buttons button")).find(b => b.textContent === "查看原图");
  check(!originalButton(), "查看原图仅在右键菜单显示");
  rightClick(image());
  await until(() => menuButtons().length === 7, "七项菜单");
  check(menuButtons().map(b => b.lastChild.textContent).join("|") ===
    "查看原图|复制图片|图片另存为…|收藏|下载到本地库|复制作品链接|在浏览器打开", "菜单分组与顺序");
  menuEntry("复制作品链接").click();
  await until(() => link === "https://www.pixiv.net/artworks/1" && !find(".ctx-menu"), "复制作品链接");
  await choose("复制图片");
  await until(() => copied, "写入剪贴板");
  const bitmap = await createImageBitmap(copied);
  check(bitmap.width === 1200 && bitmap.height === 1600, "复制完整图片");
  bitmap.close();
  await choose("图片另存为…");
  check(saves[0].url === "1p1" && !saves[0].original && saves[0].page === 0, "另存当前页大图");
  await choose("收藏");
  await choose("取消收藏");
  useUi.setState({ safeMode: true, safeModePolicy: "all" });
  rightClick(image());
  await until(() => menuEntry("复制图片")?.disabled && menuEntry("图片另存为…")?.disabled, "安全模式禁用导出");
  menuEntry("复制作品链接").click();
  useUi.setState({ safeMode: false });
  await until(() => !find(".ctx-menu"), "关闭安全模式菜单");
  const transform = image().style.transform;
  const decode = HTMLImageElement.prototype.decode;
  const holdOriginal = async () => {
    let finish;
    HTMLImageElement.prototype.decode = function () {
      if (!this.src.endsWith("#1o1")) return decode.call(this);
      return new Promise(resolve => { finish = resolve; });
    };
    await choose("查看原图");
    await until(() => finish, "开始解码原图");
    HTMLImageElement.prototype.decode = decode;
    return finish;
  };
  const finishDecode = await holdOriginal();
  check(showing("1p1") && document.body.textContent.includes("正在加载原图"), "解码前保留大图");
  finishDecode();
  await until(() => showing("1o1"), "菜单切换当前页原图");
  check(!originalButton(), "原图不应重复提供入口");
  await choose("图片另存为…");
  check(saves[1].url === "1o1" && saves[1].original, "另存原图");
  check(image().style.transform === transform, "切换画质不应复位缩放");
  check(!requests.includes("1o2"), "不应预取相邻原图");
  check(!Array.from(document.querySelectorAll("button")).some(b => /^(返回|回到)大图$/.test(b.textContent)),
    "查看原图后不应出现独立的回到大图按钮");
  await choose("回到大图");
  await until(() => showing("1p1"), "返回大图");
  check(!originalButton(), "回到大图后不应新增工具栏按钮");
  check(image().style.transform === transform, "返回大图保留缩放");
  HTMLImageElement.prototype.decode = function () {
    return this.src.endsWith("#1o1") ? Promise.reject(Error("decode failed")) : decode.call(this);
  };
  await choose("查看原图");
  const retry = () => Array.from(document.querySelectorAll("button")).find(b => b.textContent.includes("原图加载失败"));
  await until(retry, "原图解码失败可重试");
  check(showing("1p1"), "解码失败保留大图");
  HTMLImageElement.prototype.decode = decode;
  retry().click();
  await until(() => showing("1o1"), "再次查看原图");
  const input = find(".viewer-page-jump input");
  input.focus();
  input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  check(document.activeElement !== input && showing("1o1"), "Esc 应取消跳页");
  const media = find(".viewer-media");
  media.style.width = "420px";
  await wait(80);
  const nav = find(".viewer-pagination").getBoundingClientRect();
  const zoom = find(".viewer-zoom").getBoundingClientRect();
  check(nav.width <= 420 && nav.bottom <= zoom.top, "窄窗口页码导航与缩放控件重叠");
  media.style.width = "";
  await choose("回到大图");
  await until(() => showing("1p1"), "翻页前返回大图");
  const cancelled = await holdOriginal();
  await choose("取消加载原图");
  cancelled();
  await wait(40);
  check(showing("1p1"), "取消后不应切换原图");
  const lateDecode = await holdOriginal();
  rightClick(image());
  await until(() => menuEntry("取消加载原图"), "解码时可取消");
  jump(20);
  await until(() => showing("1p20") && [19,21,22,23].every(n => requests.includes("1p" + n)), "跳页和正向预取");
  check(image().style.transform.includes("scale(1)"), "翻页未复位");
  lateDecode();
  check(!requests.includes("1p18") && !requests.includes("1p24"), "正向范围超限");
  await wait(40);
  check(showing("1p20") && !find(".ctx-menu"), "翻页关闭菜单并忽略旧页解码结果");
  await choose("查看原图");
  await until(() => document.body.textContent.includes("原图加载失败"), "原图失败后提供重试");
  check(showing("1p20"), "原图失败时保留大图");
  jump(12);
  await until(() => showing("1p12") && [9,10,11,13].every(n => requests.includes("1p" + n)), "反向预取");
  check(!requests.includes("1p8") && !requests.includes("1p14"), "反向范围超限");
  jump(30);
  await until(() => release, "延迟响应");
  open(2);
  await until(() => showing("2p1"), "切换作品");
  release();
  await wait(250);
  check(showing("2p1"), "旧图覆盖新作品");
  jump(99);
  await until(() => showing("2p50"), "超出页数时定位末页");
  useUi.getState().closeOnlineViewer();
  await wait(300);
  check(!requests.includes("2p49"), "关闭后仍启动预取");
  open(6);
  await until(() => showing("6p1") && requests.includes("6p2") && requests.includes("6p3"), "六页作品预取");
  check(!requests.includes("6p4"), "预取并发超限");
  useUi.getState().openOnlineViewer({ ...item(5), history_page: 2 });
  await until(() => showing("5p3"), "短篇从历史页打开");
  check(!find(".viewer-strip-track") && !find(".viewer-sheet-toggle"), "五页作品保持简洁");
  releasePrefetch();
  await until(() => [1,2,3,4,5].every(n => requests.includes("5p" + n)), "五页作品未全部预取");
  check(!requests.includes("6p4"), "切换后仍加载旧作品的排队页");
  open(6);
  await until(() => requests.includes("6p4"), "六页作品未预取到第四页");
  await wait(100);
  check(!requests.includes("6p5") && !requests.includes("6p6"), "六页作品不应全量加载");
  const strip = () => find(".viewer-strip");
  const first = () => Number(find(".viewer-strip button span")?.textContent);
  const wheel = (deltaY, deltaX = 0) => strip().dispatchEvent(
    new WheelEvent("wheel", { deltaY, deltaX, bubbles: true, cancelable: true }));
  check(!find(".viewer-sheet-toggle"), "六页作品无需总览");
  wheel(100);
  await until(() => first() === 2 && showing("6p1"), "六页作品滚动至末尾");
  open(3);
  await until(() => showing("3p1") && first() === 1 && requests.includes("3p4"), "打开长作品");
  const rail = find(".viewer-strip-track input");
  const browse = value => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(rail, String(value));
    rail.dispatchEvent(new Event("input", { bubbles: true }));
  };
  const mains = () => requests.filter(url => url.startsWith("3p")).length;
  const beforeBrowse = mains();
  const preview = () => find(".viewer-thumbnail-preview img");
  const point = slot => {
    const rect = strip().querySelectorAll("button")[slot].getBoundingClientRect();
    return { clientX: rect.left + rect.width / 2, clientY: rect.top + rect.height / 2 };
  };
  const hover = slot => strip().dispatchEvent(new PointerEvent("pointermove",
    { ...point(slot), pointerType: "mouse", bubbles: true }));
  await until(() => strip().querySelectorAll("img").length === 5, "长作品首屏缩略图");
  check(strip().querySelector("img").src.endsWith("#3t1"), "首页应使用详情缩略图而非方形封面");
  const requestsBeforeHover = requests.length;
  hover(2);
  await wait(100);
  check(!preview(), "快速划过不应弹出预览");
  await until(() => preview()?.src.endsWith("#3t3") && preview().naturalWidth, "悬停第三页");
  const bounds = find(".viewer-media").getBoundingClientRect();
  const box = preview().getBoundingClientRect();
  const overlay = preview().parentElement;
  const style = getComputedStyle(overlay);
  check(!overlay.textContent.trim() && overlay.children.length === 1 && style.boxShadow === "none" &&
    style.backgroundColor === "rgba(0, 0, 0, 0)" && overlay.offsetWidth === preview().offsetWidth &&
    overlay.offsetHeight === preview().offsetHeight, "悬停只展示图片，不应有外框、背景或页码");
  check(box.height > 280 && box.height <= bounds.height * 0.7 + 1 && box.width <= 400,
    "预览应根据可用区域放大");
  check(Math.abs(box.width / box.height - 0.75) < 0.01 && box.top >= bounds.top &&
    box.bottom < strip().getBoundingClientRect().top,
    "预览应放大并位于缩略图上方");
  document.documentElement.dataset.safeMode = "r18";
  check(preview().dataset.r18 === "true" && getComputedStyle(preview()).filter.includes("blur"),
    "安全模式下放大图应保持模糊");
  delete document.documentElement.dataset.safeMode;
  hover(3);
  await until(() => preview()?.src.endsWith("#3t4"), "切换相邻预览");
  check(showing("3p1") && requests.length === requestsBeforeHover, "悬停不应翻页或请求图片");
  strip().dispatchEvent(new WheelEvent("wheel", { ...point(3), deltaY: 100, bubbles: true, cancelable: true }));
  await until(() => !preview() && first() === 4, "滚动时隐藏预览");
  await until(() => preview()?.src.endsWith("#3t7"), "指针不动时应显示新位置的缩略图");
  strip().dispatchEvent(new PointerEvent("pointerleave", { pointerType: "mouse" }));
  await until(() => !preview(), "移出后关闭预览");
  await until(() => first() === 4, "滚轮向后浏览三张");
  wheel(0, -100);
  await until(() => first() === 1, "水平滚动回到首页");
  useUi.setState({ wheelPages: true });
  wheel(100);
  wheel(100);
  await until(() => first() === 7 && showing("3p1"), "连续滚动应累加，不受主图滚轮设置影响");
  browse(995);
  await until(() => find(".viewer-strip img[src$='#3t1000']"), "定位末页缩略图");
  check(first() === 996 && showing("3p1") && mains() === beforeBrowse, "浏览不应加载中间主图");
  find(".viewer-strip button:nth-child(2)").click();
  await until(() => showing("3p997"), "点击缩略图跳页");
  check(first() === 996, "点击缩略图后窗口应保持");
  document.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true }));
  await until(() => showing("3p998"), "方向键翻页");
  jump(1000);
  await until(() => showing("3p1000"), "跳转末页");
  find(".viewer-sheet-toggle").click();
  await until(() => find(".viewer-sheet [aria-current]")?.textContent === "1000", "定位当前页");
  hover(2);
  await wait(320);
  check(!preview(), "展开总览时不应显示悬停预览");
  check(document.querySelectorAll(".viewer-sheet button").length < 50, "不应挂载全部页");
  find(".viewer-stage").click();
  await until(() => !find(".viewer-sheet"), "空白收起");
  find(".viewer-sheet-toggle").click();
  await until(() => find(".viewer-sheet button"), "重新展开");
  find(".viewer-sheet").dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  await until(() => !find(".viewer-sheet") && showing("3p1000"), "Esc 只关闭总览");
  find(".viewer-sheet-toggle").click();
  await until(() => find(".viewer-sheet button"), "Esc 后重新展开");
  find(".viewer-sheet").scrollTop = 0;
  await until(() => find(".viewer-sheet button")?.textContent === "1", "滚动到首页");
  find(".viewer-sheet button").click();
  await until(() => showing("3p1") && !find(".viewer-sheet") && rail.value === "0", "选页并同步进度");
  open(4);
  await until(() => showing("4p1") && strip().querySelectorAll("img").length === 4, "导航缩略图回退");
  const sources = Array.from(strip().querySelectorAll("img"), img => img.src.split("#").pop());
  check(sources.join(",") === [cdn(0, 360), cdn(1, 540), "square-only", "other"].join(","),
    "首页和分页使用 360，失败回退 medium，保留方图、未知地址及缺页位置");
  check(!requests.includes(cdn(0, 540)) && requests.filter(url => url === cdn(1, 360)).length === 1,
    "正常缩略图不应重复下载，失败的尺寸只试一次");
  find(".viewer-sheet-toggle").click();
  await until(() => find(".viewer-sheet img")?.src.endsWith("#" + cdn(0, 360)), "总览复用 360 缩略图");
  send("5、6、50、1000 页作品通过预取范围、并发、取消、缩放、跳页、滚轮浏览、悬停放大和缩略图抽屉测试");
})().catch(error => send({error: String(error)}));
`);
