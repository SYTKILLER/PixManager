import { build } from "vite";
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const browser = process.env.BROWSER_BIN || [
  "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
  "C:/Program Files/Google/Chrome/Application/chrome.exe",
  "/usr/bin/chromium",
  "/usr/bin/google-chrome",
].find((file) => existsSync(file));
if (!browser) throw Error("请用 BROWSER_BIN 指定 Edge 或 Chrome 路径");

export async function runBrowserTest(name, fixture) {
  const entryName = name + "-test.jsx";
  const entry = resolve(entryName).replaceAll("\\", "/");
  const bundle = await build({
    configFile: false, logLevel: "error",
    oxc: { jsx: { runtime: "automatic" } },
    plugins: [{
      name: "browser-fixture",
      resolveId(id) { if (id.endsWith(entryName)) return entry; },
      load(id) { if (id === entry) return fixture; },
    }],
    build: { write: false, lib: { entry, formats: ["iife"], name: "BrowserFixture" } },
    define: { "process.env.NODE_ENV": '"production"' },
  });
  const output = [bundle].flat()[0].output;
  const js = output.find(file => file.type === "chunk").code;
  const css = output.find(file => file.fileName.endsWith(".css")).source;
  const profile = mkdtempSync(join(tmpdir(), "pixowo-" + name + "-"));
  const { promise, resolve: finish, reject: fail } = Promise.withResolvers();
  const server = createServer((req, res) => {
    if (req.url === "/result" && req.method === "POST") {
      let data = "";
      req.on("data", chunk => { data += chunk; });
      req.on("end", () => {
        res.end();
        const result = JSON.parse(data);
        if (result.error) fail(Error(result.error));
        else finish(result);
      });
    } else if (req.url === "/test.js") {
      res.setHeader("Content-Type", "text/javascript");
      res.end(js);
    } else {
      res.setHeader("Content-Type", "text/html; charset=utf-8");
      res.end('<!doctype html><style>' + css + '</style><div class="view-scroll" style="height:640px;overflow:auto;width:980px"></div><script src="/test.js"></script>');
    }
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const child = spawn(browser, [
    "--headless=new", "--disable-gpu", "--no-first-run", "--window-size=1100,800",
    "--user-data-dir=" + profile, "http://127.0.0.1:" + server.address().port,
  ], { windowsHide: true, stdio: "ignore" });
  child.once("error", fail);
  const timer = setTimeout(() => fail(Error("浏览器测试超时")), 60000);
  try {
    console.log(await promise);
  } finally {
    clearTimeout(timer);
    server.close();
    child.kill();
    if (child.exitCode == null && !child.signalCode) await new Promise(resolve => child.once("exit", resolve));
    try {
      rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    } catch (error) {
      if (error.code !== "EPERM") throw error;
      console.warn("浏览器临时目录未清理", profile);
    }
  }
}
