import assert from "node:assert/strict";
import { setImmediate as flush } from "node:timers/promises";
import { test } from "node:test";
import { createServer } from "vite";

test("下载按点击顺序入队，重复点击和迟到事件不能复活已取消的任务", async (t) => {
  const server = await createServer({
    configFile: false,
    server: { middlewareMode: true, ws: false, hmr: false, watch: null },
    optimizeDeps: { noDiscovery: true },
  });
  t.after(() => server.close());

  const controls = [];
  const downloads = [];
  const storage = new Map();
  let writes = 0;
  globalThis.window = {
    localStorage: {
      getItem: (key) => storage.get(key) ?? null,
      setItem: (key, value) => { writes++; storage.set(key, value); },
    },
    __TAURI_INTERNALS__: {
      transformCallback: () => downloads.length,
      invoke(command, args) {
        if (command === "online_download") {
          return new Promise((resolve, reject) => {
            downloads.push({ token: args.attempt, id: args.illustId, progress: args.onProgress.onmessage, resolve, reject });
          });
        }
        if (command === "online_control_download") {
          controls.push(args);
          if (args.attempt !== null) {
            const job = downloads.find((row) => row.token === args.attempt);
            assert.equal(job.id, args.illustId);
            job.reject({ code: args.action === "pause" ? "PAUSED" : "CANCELLED", message: "停止" });
          }
          return true;
        }
        throw new Error(command);
      },
    },
  };
  t.after(() => { delete globalThis.window; });
  const { downloadOnlineIllust, stopDownload, pauseAll, startAll, useLiveDownload } = await server.ssrLoadModule("/src/lib/onlineDownload.ts");
  const { useUi } = await server.ssrLoadModule("/src/stores/ui.ts");
  const submit = (id) => downloadOnlineIllust({ illust_id: id, title: String(id), url_square: "", is_r18: false });
  const statuses = () => useUi.getState().onlineDownloads.map((row) => row.status);

  for (const id of [1, 2, 2, 3]) submit(id);
  await flush();
  assert.deepEqual(downloads.map((d) => d.id), [1]);
  stopDownload(1, "pause");
  assert.equal(controls.length, 0);
  downloads[0].progress({ phase: "running" });
  await flush();
  downloads[0].progress({ phase: "importing" });
  downloads[1].progress({ phase: "running" });
  assert.deepEqual(statuses(), ["paused", "running", "waiting"]);
  const before = writes;
  const snapshot = { pages: 10, completed: 3, percent: 37 };
  const tick = { ...snapshot, phase: "transfer", bytes_per_second: 102400 };
  downloads[1].progress(tick);
  downloads[1].progress({ ...tick, bytes_per_second: 204800 });
  assert.equal(writes, before, "实时速度不应触发本地持久化");
  assert.equal(useLiveDownload.getState().current.bytes_per_second, 204800);
  submit(1);
  assert.deepEqual(statuses(), ["waiting", "running", "waiting"]);
  pauseAll();
  await flush();
  assert.deepEqual(statuses(), ["paused", "paused", "paused"]);
  assert.deepEqual(useUi.getState().onlineDownloads[1].snapshot, snapshot);
  assert.deepEqual(JSON.parse(storage.get("pixiv-archive-ui")).state.onlineDownloads[1].snapshot, snapshot);
  downloads[1].progress(tick);
  assert.equal(useLiveDownload.getState().current, null);
  useUi.getState().clearOnlineDownloadHistory();
  startAll();
  await flush();
  assert.deepEqual(downloads.map((d) => d.id), [1, 2, 1]);
  downloads[2].progress({ phase: "running" });
  const saved = () => JSON.parse(storage.get("pixiv-archive-ui")).state.onlineDownloads;
  assert.deepEqual(saved().map((row) => row.status), ["paused", "paused", "paused"]);
  stopDownload(2, "cancel");
  stopDownload(3, "pause");
  stopDownload(3, "cancel");
  await flush();
  assert.deepEqual(statuses(), ["running", "cancelled", "cancelled"]);
  assert.equal(useUi.getState().onlineDownloads[1].snapshot, undefined);
  downloads[2].progress({ phase: "encoding" });
  stopDownload(1, "pause");
  assert.equal(saved()[0].status, "interrupted");
  stopDownload(1, "cancel");
  await flush();
  assert.deepEqual(statuses(), ["cancelled", "cancelled", "cancelled"]);
  submit(2);
  submit(4);
  await flush();
  downloads[3].reject({ code: "IO", message: "目录不可用" });
  await flush();
  assert.equal(downloads[4].id, 4);
  downloads[4].progress({ phase: "importing" });
  stopDownload(4, "cancel");
  downloads[4].resolve({ pages: 1, directory: "C" });
  await flush();
  assert.deepEqual(statuses(), ["cancelled", "cancelled", "failed", "done"]);
  assert.deepEqual(controls.map((c) => c.action), ["pause", "pause", "cancel", "cancel", "cancel"]);
});
