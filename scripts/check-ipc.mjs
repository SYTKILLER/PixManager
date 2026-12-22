#!/usr/bin/env node
/**
 * 只读 IPC 契约校验，三件事：
 *
 *   1. 命令名：前端 CMD（src/lib/ipc.ts）↔ Rust generate_handler!（src-tauri/src/lib.rs）
 *   2. 事件名：前端 EVENT（src/lib/ipc.ts）↔ Rust commands/*.rs 里的 `*_EVENT` 常量
 *   3. 事件/返回载荷字段：src/types/ipc.fixtures.json ↔ src/types/ipc.ts 接口
 *
 * 载荷夹具由 Rust 序列化生成（src-tauri/src/ipc_contract.rs），不是手写清单：
 *   pnpm ipc:fixtures      # 结构体加字段后重新生成
 *   pnpm check:ipc         # 校验命令名、事件名与两侧字段键集
 *
 * 比对规则（刻意保持字面、不做任何名字变换）：
 *   - 前端只取 `键: "字面量"` 形式的值，键名不参与比较，也不做 camel→snake 推导；
 *     取块前先剥注释，且剥离过程识别字符串，注释里的名字不会被误收。
 *   - Rust 命令名 = generate_handler! 条目路径最后一段；事件名只认
 *     `pub const *_EVENT: &str = "..."`，其它常量不参与比较。
 *   - 夹具键必须是 TS 接口名，字段键集双向精确比较；嵌套接口递归校验。
 *   - 任一项不一致即退出码 1；文件缺失/结构无法解析为 2。
 *
 * 仅使用 Node 内置模块与项目 devDependency `typescript`，只读，不写任何文件。
 */

import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const FRONTEND_REL = "src/lib/ipc.ts";
const TYPES_REL = "src/types/ipc.ts";
const FIXTURE_REL = "src/types/ipc.fixtures.json";
const RUST_REL = "src-tauri/src/lib.rs";
const RUST_COMMANDS_REL = "src-tauri/src/commands";

/** 单字符字面量（Rust `'x'` / `'\n'`）；用于把撇号与生命周期区分开。 */
const CHAR_LITERAL = /^'(?:\\.|[^\\'\n])'/;

/**
 * 从 source 中定位 keyword 之后的第一个 open，返回配对 close 之间的正文。
 * 正文保留字符串原样，注释被替换成空白（换行保留），便于后续按行解析。
 */
export function extractBlock(source, keyword, open = "{", close = "}") {
  const keywordAt = source.indexOf(keyword);
  if (keywordAt < 0) {
    throw new Error(`找不到 ${keyword}`);
  }
  const start = source.indexOf(open, keywordAt + keyword.length);
  if (start < 0) {
    throw new Error(`${keyword} 之后缺少 ${open}`);
  }

  let out = "";
  let depth = 1;
  let i = start + 1;

  while (i < source.length) {
    const ch = source[i];
    const next = source[i + 1];

    if (ch === "/" && next === "/") {
      const newline = source.indexOf("\n", i);
      if (newline < 0) {
        return out; // 行注释一直延伸到文件末尾，说明块未闭合
      }
      out += "\n";
      i = newline + 1;
      continue;
    }

    if (ch === "/" && next === "*") {
      let nest = 1;
      i += 2;
      while (i < source.length && nest > 0) {
        if (source[i] === "/" && source[i + 1] === "*") {
          nest += 1;
          i += 2;
        } else if (source[i] === "*" && source[i + 1] === "/") {
          nest -= 1;
          i += 2;
        } else {
          if (source[i] === "\n") {
            out += "\n";
          }
          i += 1;
        }
      }
      continue;
    }

    if (ch === '"' || ch === "`") {
      const quote = ch;
      out += ch;
      i += 1;
      while (i < source.length) {
        const c = source[i];
        out += c;
        if (c === "\\" && i + 1 < source.length) {
          out += source[i + 1];
          i += 2;
          continue;
        }
        i += 1;
        if (c === quote) {
          break;
        }
      }
      continue;
    }

    if (ch === "'") {
      const literal = CHAR_LITERAL.exec(source.slice(i));
      if (literal) {
        out += literal[0];
        i += literal[0].length;
        continue;
      }
      out += ch;
      i += 1;
      continue;
    }

    if (ch === open) {
      depth += 1;
      out += ch;
      i += 1;
      continue;
    }

    if (ch === close) {
      depth -= 1;
      if (depth === 0) {
        return out;
      }
      out += ch;
      i += 1;
      continue;
    }

    out += ch;
    i += 1;
  }

  throw new Error(`${keyword} 的 ${open} 没有闭合`);
}

/**
 * 解析前端 `export const NAME = { 键: "字面量", ... }` 对象。
 * 只接受单行 `键: "字符串"` 条目；结构变化时抛错而不是静默跳过。
 */
export function collectStringMap(source, keyword, fileLabel) {
  const keywordAt = source.indexOf(keyword);
  if (keywordAt < 0) {
    throw new Error(`${fileLabel} 中找不到 ${keyword}`);
  }
  // 注释被替换成同样的换行数，所以块起始行 + 块内行号即源码行号。
  const startLine = source.slice(0, keywordAt).split("\n").length;
  const body = extractBlock(source, keyword, "{", "}");
  const entry = /^\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*:\s*"([^"\n]+)"\s*,?\s*$/;

  const entries = [];
  body.split(/\r?\n/).forEach((line, index) => {
    if (line.trim() === "") {
      return;
    }
    const match = entry.exec(line);
    if (!match) {
      throw new Error(
        `无法解析 ${fileLabel} 条目（${fileLabel}:${startLine + index}）：${line.trim()}`,
      );
    }
    entries.push({ key: match[1], value: match[2], line: startLine + index });
  });

  if (entries.length === 0) {
    throw new Error(`${fileLabel} 的 ${keyword} 为空或结构已变化`);
  }
  return entries;
}

/** 前端 CMD 命令表：`[{ key, command, line }]`。 */
export function collectFrontendCommands(source) {
  return collectStringMap(source, "export const CMD =", FRONTEND_REL).map((entry) => ({
    key: entry.key,
    command: entry.value,
    line: entry.line,
  }));
}

/** 前端 EVENT 事件表；值必须与 Rust 的事件常量逐字一致。 */
export function collectFrontendEvents(source) {
  return collectStringMap(source, "export const EVENT =", FRONTEND_REL).map((entry) => ({
    key: entry.key,
    event: entry.value,
    line: entry.line,
  }));
}

/**
 * 解析 generate_handler! 宏，返回 `[{ command, path }]`。
 * 每个条目必须是纯路径，命令名取路径最后一段。
 */
export function collectRustCommands(source) {
  const body = extractBlock(source, "tauri::generate_handler!", "[", "]");
  const ident = /^[A-Za-z_][A-Za-z0-9_]*$/;
  const path = /^[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)*$/;

  const commands = [];
  for (const raw of body.split(",")) {
    const entry = raw.trim();
    if (entry === "") {
      continue;
    }
    if (!path.test(entry) || !ident.test(entry.split("::").at(-1) ?? "")) {
      throw new Error(`无法解析 generate_handler! 条目：${entry}`);
    }
    commands.push({ command: entry.split("::").at(-1), path: entry });
  }

  if (commands.length === 0) {
    throw new Error(`${RUST_REL} 的 generate_handler! 为空或结构已变化`);
  }
  return commands;
}

/**
 * 扫描 Rust commands 目录，收集 `pub const *_EVENT: &str = "..."`。
 * 事件名统一由常量声明，脚本只读常量值，不再维护另一份手写事件列表。
 */
export function collectRustEvents() {
  const dir = join(ROOT, RUST_COMMANDS_REL);
  const constant = /pub\s+const\s+([A-Z][A-Z0-9_]*_EVENT)\s*:\s*&str\s*=\s*"([^"\n]+)"\s*;/g;

  const events = [];
  for (const file of readdirSync(dir).filter((name) => name.endsWith(".rs")).sort()) {
    const source = readFileSync(join(dir, file), "utf8");
    for (const match of source.matchAll(constant)) {
      events.push({
        constant: match[1],
        event: match[2],
        file: `${RUST_COMMANDS_REL}/${file}`,
      });
    }
  }

  if (events.length === 0) {
    throw new Error(`${RUST_COMMANDS_REL} 里没有找到 *_EVENT 常量`);
  }
  return events;
}

/** 双向差集 + 重复定义；返回 `{ frontendOnly, rustOnly, duplicates }`。 */
export function diffCommands(frontendCommands, rustCommands) {
  const frontend = new Map();
  const rust = new Map();
  const duplicates = [];

  for (const { key, command } of frontendCommands) {
    if (frontend.has(command)) {
      duplicates.push(
        `前端 CMD 重复命令 "${command}"（键 ${frontend.get(command).key} / ${key}）`,
      );
      continue;
    }
    frontend.set(command, { key });
  }
  for (const { command, path } of rustCommands) {
    if (rust.has(command)) {
      duplicates.push(`Rust 重复注册命令 "${command}"（${rust.get(command).path} / ${path}）`);
      continue;
    }
    rust.set(command, { path });
  }

  const frontendOnly = [...frontend.keys()].filter((command) => !rust.has(command)).sort();
  const rustOnly = [...rust.keys()].filter((command) => !frontend.has(command)).sort();

  return { frontendOnly, rustOnly, duplicates };
}

/** 事件名双向差集；键名只是前端变量名，比较只看事件字符串本身。 */
export function diffEvents(frontendEvents, rustEvents) {
  const frontend = new Map();
  const rust = new Map();
  const duplicates = [];

  for (const { key, event } of frontendEvents) {
    if (frontend.has(event)) {
      duplicates.push(`前端 EVENT 重复事件 "${event}"（键 ${frontend.get(event).key} / ${key}）`);
      continue;
    }
    frontend.set(event, { key });
  }
  for (const { constant, event } of rustEvents) {
    if (rust.has(event)) {
      duplicates.push(`Rust 重复事件 "${event}"（${rust.get(event).constant} / ${constant}）`);
      continue;
    }
    rust.set(event, { constant });
  }

  const frontendOnly = [...frontend.keys()].filter((event) => !rust.has(event)).sort();
  const rustOnly = [...rust.keys()].filter((event) => !frontend.has(event)).sort();

  return { frontendOnly, rustOnly, duplicates };
}

/**
 * 用 TypeScript 编译器读取 types/ipc.ts 的接口定义。
 * 返回 Map<接口名, Map<字段名, { refs, optional }>>，refs 是字段类型里出现的
 * 接口名（用于嵌套递归）。项目里没有同名接口声明合并，后出现的声明会覆盖前者。
 */
export function collectInterfaces(ts, source, fileName) {
  const sourceFile = ts.createSourceFile(fileName, source, ts.ScriptTarget.Latest, true);
  const interfaces = new Map();

  sourceFile.forEachChild((node) => {
    if (!ts.isInterfaceDeclaration(node)) {
      return;
    }
    const props = new Map();
    for (const member of node.members) {
      if (!ts.isPropertySignature(member) || !member.name || !ts.isIdentifier(member.name)) {
        throw new Error(`${fileName}: 接口 ${node.name.text} 有无法解析的成员`);
      }
      const refs = [];
      const walk = (typeNode) => {
        if (!typeNode) {
          return;
        }
        if (ts.isTypeReferenceNode(typeNode) && ts.isIdentifier(typeNode.typeName)) {
          refs.push(typeNode.typeName.text);
        }
        ts.forEachChild(typeNode, walk);
      };
      walk(member.type);
      props.set(member.name.text, { refs, optional: Boolean(member.questionToken) });
    }
    interfaces.set(node.name.text, props);
  });

  return interfaces;
}

/** 递归校验一个夹具对象：字段键集必须与同名 TS 接口双向完全一致。 */
export function validateFixtureInterfaces(interfaces, typeName, value, path = typeName) {
  const props = interfaces.get(typeName);
  if (!props) {
    return [`${path}: src/types/ipc.ts 里没有同名接口 ${typeName}`];
  }
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return [`${path}: 夹具值不是对象（接口 ${typeName}）`];
  }

  const errors = [];
  const fixtureKeys = new Set(Object.keys(value));
  const tsKeys = new Set(props.keys());

  for (const key of tsKeys) {
    if (!fixtureKeys.has(key)) {
      errors.push(`${path}: 夹具缺少字段 "${key}"（TS 接口有）`);
    }
  }
  for (const key of fixtureKeys) {
    if (!tsKeys.has(key)) {
      errors.push(`${path}: 夹具多出字段 "${key}"（TS 接口没有）`);
    }
  }

  for (const [key, prop] of props) {
    const child = value[key];
    if (child === null || child === undefined || typeof child !== "object" || Array.isArray(child)) {
      continue;
    }
    const nested = prop.refs.find((ref) => interfaces.has(ref));
    if (nested) {
      errors.push(...validateFixtureInterfaces(interfaces, nested, child, `${path}.${key}`));
    }
  }

  return errors;
}

async function loadTypeScript() {
  try {
    const module = await import("typescript");
    return module.default ?? module;
  } catch (error) {
    throw new Error(`无法加载 typescript（先 pnpm install）：${error.message}`);
  }
}

function report(title, items) {
  if (items.length === 0) {
    return;
  }
  console.error(`\n${title} ${items.length} 条：`);
  for (const item of items) {
    console.error(`  - ${item}`);
  }
}

async function main() {
  let frontendSource;
  let rustSource;
  let typesSource;
  let fixtureSource;
  try {
    frontendSource = readFileSync(join(ROOT, FRONTEND_REL), "utf8");
    rustSource = readFileSync(join(ROOT, RUST_REL), "utf8");
    typesSource = readFileSync(join(ROOT, TYPES_REL), "utf8");
    fixtureSource = readFileSync(join(ROOT, FIXTURE_REL), "utf8");
  } catch (error) {
    console.error(`check-ipc: 读取源码失败：${error.message}`);
    process.exitCode = 2;
    return;
  }

  let frontendCommands;
  let rustCommands;
  let frontendEvents;
  let rustEvents;
  let interfaces;
  let fixture;
  try {
    frontendCommands = collectFrontendCommands(frontendSource);
    rustCommands = collectRustCommands(rustSource);
    frontendEvents = collectFrontendEvents(frontendSource);
    rustEvents = collectRustEvents();
    const ts = await loadTypeScript();
    interfaces = collectInterfaces(ts, typesSource, TYPES_REL);
    fixture = JSON.parse(fixtureSource);
  } catch (error) {
    console.error(`check-ipc: 解析失败：${error.message}`);
    process.exitCode = 2;
    return;
  }

  const commands = diffCommands(frontendCommands, rustCommands);
  const events = diffEvents(frontendEvents, rustEvents);

  const payloadErrors = [];
  const payloadTypes = Object.keys(fixture).sort();
  if (payloadTypes.length === 0) {
    payloadErrors.push(`${FIXTURE_REL} 为空：先运行 pnpm ipc:fixtures`);
  }
  for (const typeName of payloadTypes) {
    payloadErrors.push(...validateFixtureInterfaces(interfaces, typeName, fixture[typeName]));
  }

  console.log("IPC 契约校验");
  console.log(`  前端 CMD        ${FRONTEND_REL}（${frontendCommands.length} 条）`);
  console.log(`  Rust handler    ${RUST_REL}（${rustCommands.length} 条）`);
  console.log(`  前端 EVENT      ${FRONTEND_REL}（${frontendEvents.length} 条）`);
  console.log(`  Rust *_EVENT    ${RUST_COMMANDS_REL}（${rustEvents.length} 条）`);
  console.log(`  载荷夹具        ${FIXTURE_REL}（${payloadTypes.length} 个类型）`);

  const failed =
    commands.frontendOnly.length +
      commands.rustOnly.length +
      commands.duplicates.length +
      events.frontendOnly.length +
      events.rustOnly.length +
      events.duplicates.length +
      payloadErrors.length >
    0;

  if (!failed) {
    console.log("  结果：命令名、事件名与载荷字段双向一致。");
    return;
  }

  report("[前端有、Rust 未注册]", commands.frontendOnly);
  report("[Rust 已注册、前端未声明]", commands.rustOnly);
  report("[命令重复定义]", commands.duplicates);
  report("[前端有、Rust 无对应事件常量]", events.frontendOnly);
  report("[Rust 有、前端 EVENT 未声明]", events.rustOnly);
  report("[事件重复定义]", events.duplicates);
  report("[载荷字段不一致]", payloadErrors);
  if (payloadErrors.length > 0) {
    console.error("提示：先改 src/types/ipc.ts 接口，再运行 pnpm ipc:fixtures 重新生成夹具。");
  }

  console.error("\ncheck-ipc: IPC 契约不一致。");
  process.exitCode = 1;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main();
}
