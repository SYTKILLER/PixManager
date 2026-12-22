import { runBrowserTest } from "./browser-test.mjs";

await runBrowserTest("web-session", `
import { createRoot } from "react-dom/client";
import { OnlineAuthProvider } from "./src/components/online/OnlineAuth";
import { NetworkSection } from "./src/components/settings/sections/NetworkSection";
import { Recommended } from "./src/views/online/Recommended";
import { useUi } from "./src/stores/ui";
import "./src/styles/global.css";

const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const send = data => fetch("/result", { method: "POST", body: JSON.stringify(data) });
window.addEventListener("error", e => send({error: e.message}));
const check = (ok, msg) => { if (!ok) throw Error(msg); };
const until = async (test, msg) => {
  for (let i = 0; i < 100; i++) {
    if (test()) return;
    await wait(25);
  }
  throw Error(msg + " " + document.body.innerText.slice(0, 200));
};
const button = (root, text) => [...document.querySelectorAll(root + " button")].find(el => el.textContent === text);
const update = () => button("#feed", "更新网页会话");
const settings = () => button("#network", "更新网页会话");
const click = async (getter, msg) => {
  await until(() => getter() && !getter().disabled, msg);
  getter().click();
};
const empty = { items: [], next: null };
const requests = [];
let release;
let refreshed = 0;
const calls = cmd => requests.filter(r => r.cmd === cmd);
window.__TAURI_INTERNALS__ = {
  transformCallback: () => 1,
  invoke: async (cmd, args) => {
    requests.push({ cmd, args });
    if (cmd === "get_settings") return { has_token: true, active_account_id: "a1" };
    if (cmd === "online_recommended") return empty;
    if (cmd === "online_discovery") {
      switch (calls(cmd).length) {
        case 1: throw {code: "WEB_SESSION_MISSING", message: "没有网页会话"};
        case 2: return empty;
        case 3: return new Promise((_, reject) => { release = () => reject({ code: "AUTH", message: "旧请求失败" }); });
        case 4: throw {code: "WEB_SESSION_REJECTED", message: "会话被拒绝"};
        case 5: throw {code: "INTERNAL", message: "网络异常"};
        default: return empty;
      }
    }
    if (cmd === "refresh_web_session") {
      await wait(60);
      if (calls(cmd).length === 1) throw {code:"CANCELLED", message:"取消"};
    }
    return null;
  },
};
(async () => {
  useUi.setState({ mode: "online", onlineView: "recommended" });
  const session = useUi.getState().onlineSession;
  createRoot(document.querySelector(".view-scroll")).render(<>
    <div id="feed"><OnlineAuthProvider><Recommended /></OnlineAuthProvider></div>
    <div id="network"><NetworkSection accounts={[{id:"a1",name:"Alice",has_token:true,is_active:true}]}
      onRefreshAccounts={() => refreshed++} onDialogOpenChange={() => {}} token="" /></div>
  </>);
  await until(() => calls("online_recommended").length && settings(), "设置入口");
  useUi.getState().setOnlineRecommendedMode("r18");
  await until(() => update() && !update().disabled, "缺少会话");
  await click(update, "首次更新");
  await until(() => !useUi.getState().webSessionBusy && calls("refresh_web_session").length, "取消后恢复");
  check(calls("online_discovery").length === 1, "取消不应刷新");
  await click(update, "取消后重试");
  await until(() => button("#feed", "重新加载"), "更新后重新取首屏");
  check(document.body.innerText.includes("暂未获取到 R18 作品"), "空列表提示");
  await click(() => button("#feed", "重新加载"), "普通刷新入口");
  await until(() => release, "普通刷新");
  await click(settings, "设置按钮");
  await until(() => document.body.innerText.includes("会话被拒绝") && update(), "设置入口刷新");
  release();
  await wait(100);
  check(!document.body.innerText.includes("旧请求失败") && refreshed === 1, "旧请求覆盖新会话");
  await click(update, "拒绝后重试");
  await until(() => document.body.innerText.includes("网络异常"), "网络错误");
  check(!update(), "网络异常不应要求登录");
  await click(() => button("#feed", "重试"), "网络异常后重试");
  await until(() => button("#feed", "重新加载"), "重试后加载空列表");
  check(calls("online_reset_client").length === 1, "发现重试不应重建 App 客户端");
  check(calls("refresh_web_session").every(r => r.args.id === "a1"), "账号不匹配");
  check(calls("online_discovery").every(r => !r.args.cursor), "未重置游标");
  check(useUi.getState().onlineSession === session && calls("online_recommended").length === 1, "其他在线列表被重置");
  send("网页会话双入口、取消、空列表、拒绝访问、网络异常和旧请求隔离通过");
})().catch(error => send({error: String(error) + " " + JSON.stringify(requests.map(r => r.cmd))}));
`);
