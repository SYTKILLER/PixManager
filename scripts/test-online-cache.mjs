import { runBrowserTest } from "./browser-test.mjs";

await runBrowserTest("online-cache", `
import { createRoot } from "react-dom/client";
import { StorageSection } from "./src/components/settings/sections/StorageSection";
import { resolveOnlineImage, useOnlineImage } from "./src/lib/onlineImage";
import { cachedPath, clearOnlineImageCache, maintainOnlineCache } from "./src/lib/onlineCache";
import "./src/styles/global.css";

const send = data => fetch("/result", { method: "POST", body: JSON.stringify(data) });
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const check = (ok, msg) => { if (!ok) throw Error(msg); };
const url = i => "https://i.pximg.net/img-original/" + i + ".jpg";
let loads = 0;
let maintenance;
let cleared;
let evict = [];
const stats = { bytes: 10240, files: 2, categories: {
  original: { bytes: 8192, files: 1 }, avatar: { bytes: 2048, files: 1 }
}};
window.__TAURI_INTERNALS__ = {
  convertFileSrc: path => path,
  invoke: async (cmd, args) => {
    if (cmd === "online_image") { loads++; return "cache/" + args.url.split("/").pop(); }
    if (cmd === "online_cache_maintain") { maintenance = args; return evict; }
    if (cmd === "online_cache_clear") { cleared = args; return stats; }
    throw Error(cmd);
  },
};
function Visible() {
  const image = useOnlineImage(url(9999));
  return <span data-visible={image.src} />;
}
(async () => {
  await Promise.all([resolveOnlineImage(url(0)), resolveOnlineImage(url(0))]);
  check(loads === 1, "相同请求没有合并");
  for (let i=1; i<10000; i++) await resolveOnlineImage(url(i));
  const retained = Array.from({length:10000}, (_,i) => cachedPath(url(i), true)).filter(Boolean).length;
  check(retained === 512 && !cachedPath(url(0)), "地址缓存无界");
  await resolveOnlineImage(url(9488));
  await resolveOnlineImage(url(10000));
  check(cachedPath(url(9488), true) && !cachedPath(url(9489)), "最近访问未保留");
  const root = createRoot(document.querySelector(".view-scroll"));
  const render = show => root.render(<>
    {show && <Visible />}
    <StorageSection sizes={null} cacheStats={stats} cacheLimit="512" cacheBusy={false}
      onClearCache={kind => clearOnlineImageCache(kind)} migrating={false}/>
  </>);
  render(true);
  for (let i=0; i<80 && !document.querySelector("[data-visible]"); i++) await wait(20);
  await wait(50);
  evict = ["9488.jpg"];
  await maintainOnlineCache();
  check(maintenance.active.includes("9999.jpg") && !cachedPath(url(9488)), "使用中保护或淘汰同步失败");
  const before = loads;
  await resolveOnlineImage(url(9488));
  check(loads === before + 1, "淘汰后没有重新请求");
  check(document.body.innerText.includes("10.0 KB"), "未显示缓存占用");
  document.querySelector('[aria-label="清理原图预览"]').click();
  await wait(20);
  check(cleared.category === "original" && cleared.active.includes("9999.jpg"), "分类清理参数错误");
  check(document.querySelector("[data-visible]") && cachedPath(url(9999), true), "当前图片丢失");
  render(false);
  await wait(100);
  await clearOnlineImageCache();
  check(!cleared.active.length && cleared.category === null, "已卸载的图片仍被保护");
  send("10000 URLs -> " + retained + " paths; LRU, request merging, eviction, active protection and category controls passed");
})().catch(error => send({error:String(error)}));
`);
