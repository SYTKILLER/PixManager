import { runBrowserTest } from "./browser-test.mjs";

await runBrowserTest("online-thumbnail", `
import { createRoot } from "react-dom/client";
import { WallCard } from "./src/components/wall/WallCard";
import { OnlineCard } from "./src/components/online/OnlineCard";
import "./src/styles/global.css";

const send = data => fetch("/result", { method: "POST", body: JSON.stringify(data) });
window.addEventListener("error", e => send({ error: e.message }));
const wait = ms => new Promise(done => setTimeout(done, ms));
const check = (ok, msg) => { if (!ok) throw Error(msg); };
const until = async (test, msg) => {
  for (let i = 0; i < 120; i++) {
    if (test()) return;
    await wait(25);
  }
  throw Error(msg);
};

const root = createRoot(document.querySelector(".view-scroll"));
const image = () => document.querySelector("img.online-tile-img");
const gif = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";
let errors = 0;
const render = (src, online = true) => root.render(
  <WallCard src={src} layout="grid" title="test" badges={{}}
    onImageError={online ? () => errors++ : undefined} />
);
const requests = [];
const logs = [];
const reports = status => logs.filter(message => message.includes(status));
window.__TAURI_INTERNALS__ = {
  convertFileSrc: path => path === "broken" ? "data:image/png;base64,AA==" : gif,
  invoke: async (cmd, args) => {
    if (cmd === "log_frontend") logs.push(args.message);
    if (cmd === "online_image") {
      requests.push(args);
      if (args.url === "network") throw { code: "INTERNAL", message: "offline" };
      return args.url === "broken" && !args.manualRetry ? "broken" : "test.jpg";
    }
    return null;
  },
};

(async () => {
  render(gif, false);
  await until(() => document.querySelector("img")?.loading === "lazy", "本地卡片应保留懒加载");
  render(gif + "#a");
  await until(() => image()?.dataset.loaded === "true", "在线图片应在 load 后就绪");
  const old = image();
  check(old.loading === "eager", "在线图不应二次懒加载");

  // 暂缓第二张图的 load 事件，确认仅拿到 src 时不会提前标记成功。
  const hold = event => {
    if (event.target === image()) event.stopPropagation();
  };
  document.addEventListener("load", hold, true);
  render(gif + "#b");
  await until(() => image() !== old && image()?.naturalWidth, "切换地址应创建新图片节点");
  old.dispatchEvent(new Event("error"));
  check(!image().dataset.loaded && errors === 0, "旧事件污染了新图");
  document.removeEventListener("load", hold, true);
  image().dispatchEvent(new Event("load"));
  check(image().dataset.loaded === "true", "load 后未标记成功");
  image().dispatchEvent(new Event("error"));
  check(errors === 0, "迟到的错误覆盖了成功状态");

  const card = (id, url) => root.render(<OnlineCard key={id} layout="masonry" item={{ illust_id: id,
    title: "test", user_name: "A", url_medium: url, width: 100, height: 120, page_count: 1, tags: [],
    total_bookmarks: 0 }} />);
  const retry = () => document.querySelector('[aria-label="图片加载失败，点击重试"]');

  // 把首次真实 load 换成 error，再让重建的节点正常加载。
  const failOnce = event => {
    if (event.target !== image()) return;
    document.removeEventListener("load", failOnce, true);
    event.stopPropagation();
    event.target.dispatchEvent(new Event("error"));
    event.target.dispatchEvent(new Event("error"));
  };
  document.addEventListener("load", failOnce, true);
  card(1, "transient");
  await until(() => reports("id=1 recovered local_retry=1").length, "首次静默重建未恢复");
  check(requests.length === 1 && !retry() && reports("display_failed").length === 1, "重复事件或额外网络请求");

  const sources = [];
  const record = event => { if (event.target === image()) sources.push(event.target.src); };
  document.addEventListener("error", record, true);
  card(2, "broken");
  await until(() => sources.length === 2, "第一次本地重试");
  check(!retry() && sources[0] === sources[1], "第一次重试不应更换地址或显示按钮");
  await until(retry, "两次重试失败后应保留手动重试");
  document.removeEventListener("error", record, true);
  check(sources.length === 3 && sources[2].startsWith(sources[0] + "?v="), "最后一次应刷新本地地址");
  check(requests.length === 2 && reports("id=2 exhausted local_retry=2").length === 1, "静默重试不得重新下载");
  retry().click();
  await until(() => image()?.dataset.loaded === "true", "手动重试后没有正常显示");
  check(requests.length === 3 && requests[2].manualRetry && requests[2].thumbnailId === 2 && !retry(), "手动重试标记异常");

  document.addEventListener("load", failOnce, true);
  card(3, "cancel");
  await until(() => reports("id=3 display_failed").length, "卡片取消前应收到错误");
  card(4, "replacement");
  await until(() => image()?.dataset.loaded === "true", "替换卡片未显示");
  await wait(300);
  check(reports("id=3 ").length === 1 && !reports("id=4 ").length, "旧定时器未取消或正常图片产生异常日志");
  card(5, "network");
  await until(retry, "后端失败应直接保留手动按钮");
  check(requests.length === 6 && !reports("id=5 ").length, "后端错误不应触发本地重试");
  send("在线缩略图静默恢复、刷新地址、次数限制、换图取消、手动重试和本地懒加载通过");
})().catch(error => send({error: String(error)}));
`);
