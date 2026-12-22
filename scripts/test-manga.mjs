import { runBrowserTest } from "./browser-test.mjs";

await runBrowserTest("manga", `
import { createRoot } from "react-dom/client";
import { OnlineAuthProvider } from "./src/components/online/OnlineAuth";
import { OnlineAuthorView } from "./src/views/online/OnlineAuthorView";
import { Recommended } from "./src/views/online/Recommended";
import { OnlineViewer } from "./src/components/online/OnlineViewer";
import { WallCard } from "./src/components/wall/WallCard";
import { ViewStack } from "./src/components/layout/ViewStack";
import { isRankMode, DEFAULT_RANK_MODES } from "./src/components/online/rankModes";
import { useUi } from "./src/stores/ui";
import "./src/styles/global.css";

const send = data => fetch("/result", { method: "POST", body: JSON.stringify(data) });
const wait = ms => new Promise(done => setTimeout(done, ms));
const check = (ok, msg) => { if (!ok) throw Error(msg); };
const until = async (test, msg) => {
  for (let i = 0; i < 100; i++) {
    if (test()) return;
    await wait(30);
  }
  throw Error(msg + " " + document.body.innerText.slice(0, 180));
};
window.addEventListener("error", e => send({ error: e.message }));
const calls = [];
const item = { illust_id: 33, title: "test", artwork_type: "manga", tags: [], page_count: 3,
  total_view: 1, total_bookmarks: 1, user_name: "A", user_id: 1, history_page: 1 };
window.__TAURI_INTERNALS__ = {
  transformCallback: () => 1,
  convertFileSrc: path => "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==#" + path,
  invoke: async (cmd, args) => {
    calls.push({ cmd, ...args });
    if (cmd === "get_settings") return { has_token: true, online_detail_quality: "original" };
    if (cmd === "online_user_detail") return { name: "A", total_illusts: 2, total_manga: 1, total_follows: 0 };
    if (cmd === "online_illust_detail") return { ...item, author_name: "A", description: "",
      image_urls: ["first", args.refresh ? "second" : "", "third"], original_urls: ["one", "", "three"] };
    if (cmd === "online_image") return args.url;
    if (["online_user_illusts", "online_recommended", "online_discovery", "online_illust_related"].includes(cmd)) return { items: [], next: null };
    return null;
  },
};
const find = sel => document.querySelector(sel);
const button = name => [...document.querySelectorAll("button")].find(el => el.textContent === name);
const feed = cmd => calls.filter(c => c.cmd === cmd);
const root = createRoot(find(".view-scroll"));
(async () => {
  check(isRankMode("day_manga") && !DEFAULT_RANK_MODES.includes("day_manga"), "漫画日榜默认配置");
  root.render(<>{["grid","masonry"].map(layout =>
    <WallCard layout={layout} key={layout} title="test" badges={{ manga: true, pages: 1 }} />)}</>);
  await until(() => document.querySelectorAll('svg[aria-label="漫画"]').length === 2, "单页漫画角标");
  root.render(<div className="flex flex-col h-full"><ViewStack active="a" order={["a"]} visible
    render={() => <><OnlineAuthorView userId={1} /><div style={{height: 2000}} /></>} /></div>);
  await until(() => button("漫画") && feed("online_user_illusts").length, "作者页");
  const main = find("main");
  main.scrollTop = 100;
  await wait(100);
  button("漫画").click();
  await until(() => feed("online_user_illusts").some(c => c.manga) && main.scrollTop === 0, "漫画分类");
  main.scrollTop = 50;
  await wait(100);
  button("插画").click();
  await until(() => main.scrollTop === 100, "插画位置");
  check(feed("online_user_illusts").length === 2 && !feed("online_user_illusts")[0].manga, "作者页重复加载");
  useUi.setState({ mode: "online", onlineView: "recommended" });
  root.render(<OnlineAuthProvider><Recommended /><OnlineViewer /></OnlineAuthProvider>);
  await until(() => feed("online_recommended").length, "插画推荐");
  check(!("manga" in feed("online_recommended")[0]), "插画推荐携带了额外的分类参数");
  useUi.getState().setOnlineRecommendedMode("r18");
  await until(() => feed("online_discovery").some(c => c.mode === "r18"), "R18 发现");
  useUi.getState().setOnlineRecommendedMode("home");
  useUi.getState().openOnlineViewer(item);
  await until(() => button("图片加载失败，重试") && document.body.innerText.includes("第 2 页"), "缺页提示");
  button("图片加载失败，重试").click();
  await until(() => find('img.viewer-primary-image[src$="#second"]'), "缺原图时重试回到第二页大图");
  check(feed("online_illust_detail").some(c => c.refresh), "重试未更新详情");
  find('[aria-label="下一页"]').click();
  await until(() => find('img.viewer-primary-image[src$="#three"]'), "第三页原图");
  send("漫画分类、滚动恢复、推荐来源、日榜、单页角标和缺页重试通过");
})().catch(error => send({ error: String(error) }));
`);
