import { CMD, call } from "./ipc";
import type { CacheKind, OnlineCacheStats } from "../types/ipc";

type Key = string | number;
const MAX_PATHS = 512;
const paths = new Map<Key, { name: string; src: string }>();
const mounted = new Map<Key, { count: number; name?: string }>();
const touched = new Set<string>();
let timer: ReturnType<typeof setTimeout> | undefined;
let queue = Promise.resolve();

function activeFiles() {
  return [...new Set([...mounted.values()].flatMap(({ name }) => name ? [name] : []))];
}

// 连续滚动时合并访问记录，串行提交，避免清理和淘汰互相覆盖。
function schedule() {
  timer ??= setTimeout(() => {
    timer = undefined;
    void maintainOnlineCache().catch(() => undefined);
  }, 1000);
}

export function maintainOnlineCache() {
  const task = queue.then(async () => {
    const names = [...touched];
    touched.clear();
    const removed = new Set(await call<string[]>(CMD.onlineCacheMaintain, {
      active: activeFiles(), touched: names,
    }));
    if (removed.size) {
      for (const [key, item] of paths) if (removed.has(item.name)) paths.delete(key);
    }
  });
  queue = task.catch(() => undefined);
  return task;
}

export async function clearOnlineImageCache(category?: CacheKind) {
  const task = queue.then(async () => {
    try {
      return await call<OnlineCacheStats>(CMD.onlineCacheClear, {
        category: category ?? null, active: activeFiles(),
      });
    } finally {
      // 即使部分文件被占用导致清理失败，也不能继续复用已删除的路径。
      for (const key of paths.keys()) if (!mounted.has(key)) paths.delete(key);
    }
  });
  queue = task.then(() => undefined, () => undefined);
  return task;
}

export function trackImage(key: Key) {
  const entry = mounted.get(key) ?? { count: 0, name: paths.get(key)?.name };
  entry.count++;
  mounted.set(key, entry);
  return () => {
    if (--entry.count === 0) {
      mounted.delete(key);
      schedule();
    }
  };
}

export function noteAccess(key: Key, path: string) {
  const name = path.split(/[\\/]/).pop()!;
  const entry = mounted.get(key);
  if (entry) entry.name = name;
  touched.add(name);
  schedule();
  return name;
}

export function rememberPath(key: Key, name: string, src: string) {
  paths.delete(key);
  paths.set(key, { name, src });
  if (paths.size > MAX_PATHS) paths.delete(paths.keys().next().value!);
}

export function cachedPath(key: Key, peek = false) {
  const hit = paths.get(key);
  if (hit && !peek) {
    noteAccess(key, hit.name);
    rememberPath(key, hit.name, hit.src);
  }
  return hit?.src;
}

export function forgetPath(key: Key) {
  paths.delete(key);
}
