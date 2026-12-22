import { runBrowserTest } from "./browser-test.mjs";

await runBrowserTest("subscription-preview", `
import { createRoot } from "react-dom/client";
import { BookmarkSubs } from "./src/views/BookmarkSubs";
import { useUi } from "./src/stores/ui";
import "./src/styles/global.css";

const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const send = data => fetch("/result", { method: "POST", body: JSON.stringify(data) });
const queries = [];
const writes = [];
let release;
window.__TAURI_INTERNALS__ = {
  transformCallback: () => 1,
  invoke: async (cmd, args) => {
    if (cmd === "list_bookmark_subs") return [{ pixiv_user_id: 42, name: "Alice", auto_download: true }];
    if (cmd === "preview_bookmark_sub") {
      const id = args.pixivUserId;
      queries.push(id);
      if (id === 11) await new Promise(done => { release = done; });
      if (id === 404) throw { code: "NOT_FOUND", message: "missing" };
      return { pixiv_user_id: id, name: id === 33 ? "" : "User" + id, total_bookmarks: null };
    }
    if (cmd === "add_bookmark_sub") writes.push(args.pixivUserId);
    return null;
  },
};
const find = sel => document.querySelector(sel);
const dialog = () => find('[role="dialog"]');
const field = () => find('[role="dialog"] input');
const button = text => [...document.querySelectorAll("button")].find(el => el.textContent === text);
const check = (ok, msg) => { if (!ok) throw Error(msg + " " + document.body.innerText); };
const until = async predicate => {
  for (let n = 0; n < 150; n++) {
    if (predicate()) return;
    await wait(20);
  }
  check(false, "超时 " + predicate.toString());
};
async function type(text) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(field(), text);
  field().dispatchEvent(new Event("input", { bubbles: true }));
  await wait(20);
}
async function press(key = "Enter") {
  field().dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
  await wait(20);
}
async function open() {
  const trigger = button("添加订阅");
  trigger.focus();
  trigger.click();
  await until(() => field() && document.activeElement === field());
  return trigger;
}
(async () => {
  useUi.setState({ mode: "local", view: "bookmarkSubs" });
  createRoot(find(".view-scroll")).render(<BookmarkSubs />);
  await until(() => find("tbody tr"));
  const trigger = await open();
  for (const bad of ["0", "1e3", "2.1", "9007199254740992", "https://evilpixiv.net/users/1", "https://www.pixiv.net/artworks/42"]) {
    await type(bad);
    await press();
    check(button("查询")?.disabled && !queries.length, "无效链接发出请求");
  }
  await type("11");
  await press();
  check(button("查询中…")?.disabled, "缺少查询进度");
  await type("https://www.pixiv.net/en/users/22/bookmarks/artworks?tag=x");
  await press();
  await until(() => dialog().innerText.includes("User22"));
  release();
  await wait(40);
  check(!dialog().innerText.includes("User11") && !dialog().innerText.includes("未知"), "旧响应或未知数量");
  await press();
  await until(() => !dialog());
  check(writes.join() === "22", "提交目标错误");
  await open();
  await type("404");
  await press();
  check(button("订阅")?.disabled && dialog().innerText.includes("未找到"), "不存在的账号");
  await type("33");
  await press();
  await press();
  check(writes.length === 1 && button("仍按 ID 添加"), "未核实用户被直接提交");
  button("仍按 ID 添加").click();
  await until(() => !dialog());
  check(writes.join() === "22,33", "按 ID 添加失败");
  await open();
  await press("Escape");
  await until(() => !dialog() && document.activeElement === trigger);
  useUi.getState().setPageSearch("bookmarkSubs", "other");
  await until(() => !find("tbody tr"));
  await open();
  await type("https://www.pixiv.net/users/42");
  check(button("查看已有订阅") && !queries.includes(42), "重复订阅");
  await press();
  await until(() => !dialog() && document.activeElement === find("tbody tr"));
  check(writes.length === 2, "重复写入");
  send("订阅预览、输入校验、过期响应、身份确认、键盘焦点和重复定位通过");
})().catch(error => send({ error: String(error) }));
`);
