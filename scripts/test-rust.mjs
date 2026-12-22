#!/usr/bin/env node
/**
 * 在项目实际平台（Windows / MSVC）上跑 Rust 单元测试。
 *
 * 背景：`cargo test --lib` 生成的测试 harness 不带 Common Controls v6 清单，
 * 直接运行会在启动阶段以 0xC0000139（STATUS_ENTRYPOINT_NOT_FOUND）退出；
 * 应用主程序由 tauri-build 嵌了清单，所以只有测试二进制受影响。
 *
 * 处理刻意保持窄且可复现：
 *   1. `cargo test --lib --no-run --message-format=json` 先编译并拿到测试 exe；
 *   2. 用 Windows SDK 的 mt.exe 把 src-tauri/msvc-test.manifest 注入该 exe；
 *   3. 直接运行 exe，参数原样转发（`--nocapture`、测试名过滤等）。
 * 非 Windows 平台直接 `cargo test --lib -- ...`，不做任何改写。
 *
 * 用法：
 *   node scripts/test-rust.mjs                 # 全部 lib 测试
 *   node scripts/test-rust.mjs ipc_contract    # 只跑契约夹具测试
 *   node scripts/test-rust.mjs --update-fixture  # 重新生成 src/types/ipc.fixtures.json
 */

import { spawnSync } from "node:child_process";
import { existsSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const TAURI_DIR = join(ROOT, "src-tauri");
const MANIFEST_PATH = join(TAURI_DIR, "msvc-test.manifest");

const rawArgs = process.argv.slice(2);
const updateFixture = rawArgs.includes("--update-fixture");
const testArgs = rawArgs.filter((arg) => arg !== "--update-fixture");
const env = { ...process.env };
if (updateFixture) {
  env.PIXOWO_UPDATE_IPC_FIXTURE = "1";
}

if (testArgs.length > 0) {
  console.log(`Rust 测试过滤：${testArgs.join(" ")}`);
}
if (updateFixture) {
  console.log("PIXOWO_UPDATE_IPC_FIXTURE=1：测试会重写 src/types/ipc.fixtures.json");
}

if (process.platform !== "win32") {
  const args = ["test", "--locked", "--lib"];
  if (testArgs.length > 0) {
    args.push("--", ...testArgs);
  }
  const result = spawnSync("cargo", args, { cwd: TAURI_DIR, stdio: "inherit", env });
  process.exit(result.status ?? 1);
}

/** 编译测试二进制：JSON 走 stdout，普通编译输出走 stderr。 */
const build = spawnSync(
  "cargo",
  ["test", "--locked", "--lib", "--no-run", "--message-format=json"],
  {
    cwd: TAURI_DIR,
    env,
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
  },
);

if (build.stderr) {
  process.stderr.write(build.stderr);
}
if (build.error) {
  console.error(`无法执行 cargo：${build.error.message}`);
  process.exit(1);
}
if (build.status !== 0) {
  console.error(`cargo test --no-run 失败（退出码 ${build.status}）`);
  process.exit(build.status ?? 1);
}

let executable = null;
for (const line of build.stdout.split(/\r?\n/)) {
  if (line.trim() === "") {
    continue;
  }
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    continue;
  }
  if (
    message.reason === "compiler-artifact" &&
    message.profile?.test === true &&
    typeof message.executable === "string"
  ) {
    executable = message.executable;
  }
}

if (!executable) {
  console.error("找不到 lib 测试二进制（cargo --message-format=json 输出里没有 executable）");
  process.exit(1);
}

/** Windows SDK 的 mt.exe：优先 MT_EXE，其次按版本号从新到旧找。 */
function findMt() {
  if (process.env.MT_EXE && existsSync(process.env.MT_EXE)) {
    return process.env.MT_EXE;
  }
  const roots = [process.env["ProgramFiles(x86)"], process.env.ProgramFiles].filter(Boolean);
  for (const root of roots) {
    const bin = join(root, "Windows Kits", "10", "bin");
    if (!existsSync(bin)) {
      continue;
    }
    const versions = readdirSync(bin)
      .filter((name) => /^\d+\.\d+\.\d+\.\d+$/.test(name))
      .sort()
      .reverse();
    for (const version of versions) {
      for (const arch of ["x64", "x86", "arm64"]) {
        const candidate = join(bin, version, arch, "mt.exe");
        if (existsSync(candidate)) {
          return candidate;
        }
      }
    }
  }
  const where = spawnSync("where", ["mt.exe"], { encoding: "utf8" });
  if (where.status === 0) {
    const first = where.stdout.split(/\r?\n/).find((line) => line.trim() !== "");
    if (first && existsSync(first.trim())) {
      return first.trim();
    }
  }
  return null;
}

const mt = findMt();
if (!mt) {
  console.error(
    "找不到 mt.exe：需要 Windows SDK（或设置 MT_EXE 指向 mt.exe），" +
      "否则测试二进制会因缺少 Common Controls v6 清单无法启动。",
  );
  process.exit(1);
}

const injection = spawnSync(
  mt,
  ["-nologo", "-manifest", MANIFEST_PATH, `-outputresource:${executable};#1`],
  { cwd: TAURI_DIR, encoding: "utf8" },
);
if (injection.status !== 0) {
  console.error("注入 Common Controls v6 清单失败：");
  if (injection.stdout) process.stderr.write(injection.stdout);
  if (injection.stderr) process.stderr.write(injection.stderr);
  process.exit(injection.status ?? 1);
}

const run = spawnSync(executable, testArgs, {
  cwd: TAURI_DIR,
  stdio: "inherit",
  env,
});
process.exit(run.status ?? 1);
