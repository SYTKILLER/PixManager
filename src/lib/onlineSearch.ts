import type { OnlineIllust, OnlinePage, OnlineUserBrief } from "../types/ipc";

export type AuthorMatch = "smart" | "exact" | "fuzzy";
export type Condition = { kind: "tag"; name: string } | { kind: "author"; name: string; id?: number };
export interface SearchQuery {
  conditions: Condition[];
  keyword: string;
}

export const emptySearch: SearchQuery = { conditions: [], keyword: "" };
export const normalize = (s: string) => s.trim().normalize("NFKC").toLowerCase();

export function field(text: string): Condition | undefined {
  const raw = text.trim();
  const name = raw.slice(1).trim();
  if (/^[#＃]/.test(raw)) return { kind: "tag", name };
  if (!/^[@＠]/.test(raw)) return;
  if (/^\d+$/.test(name)) {
    const id = Number(name);
    return { kind: "author", name, id: Number.isSafeInteger(id) && id > 0 ? id : 0 };
  }
  return { kind: "author", name };
}

export function addCondition(list: Condition[], item: Condition) {
  if (item.kind === "author") return [...list.filter((x) => x.kind !== "author"), item];
  return list.some((x) => x.kind === "tag" && normalize(x.name) === normalize(item.name)) ? list : [...list, item];
}

export function describe(query: SearchQuery) {
  return [...query.conditions.map((x) => (x.kind === "tag" ? "#" : "@") + x.name), query.keyword].join(" ").trim();
}

export function readHistory(raw: string | null): SearchQuery[] {
  try {
    const data: unknown = JSON.parse(raw || "[]");
    if (!Array.isArray(data)) return [];
    return data.map((q) => typeof q === "string" ? { ...emptySearch, keyword: q } : q)
      .filter((q) => typeof q?.keyword === "string" && Array.isArray(q.conditions)
        && q.conditions.every((c: Condition) => typeof c?.name === "string" && c.name.trim()
          && (c.kind === "tag" || (c.kind === "author" && (c.id === undefined || (Number.isSafeInteger(c.id) && c.id > 0))))))
      .filter(describe).slice(0, 12);
  } catch {
    return [];
  }
}

export function rankAuthors(items: OnlineUserBrief[], word: string, mode: AuthorMatch) {
  const term = normalize(word);
  function score(user: OnlineUserBrief) {
    const name = normalize(user.name);
    return name === term ? 0 : name.startsWith(term) ? 1 : name.includes(term) ? 2 : 3;
  }
  return items.filter((user) => mode !== "exact" || score(user) === 0)
    .sort((a, b) => score(a) - score(b));
}

export function matchesSearch(item: OnlineIllust, query: SearchQuery, start: string, end: string) {
  const date = item.create_date?.slice(0, 10);
  if ((start && (!date || date < start)) || (end && (!date || date > end))) return false;
  const tags = item.tags.map(normalize);
  if (!query.conditions.every((c) => c.kind === "author" || tags.includes(normalize(c.name)))) return false;
  const word = normalize(query.keyword);
  return !word || [normalize(item.title), ...tags].some((s) => s.includes(word));
}

type Source = (cursor?: string) => Promise<OnlinePage>;
type Lane = { cursor?: string | null; buffer: OnlineIllust[] };

// 两路各保留未消费的尾部。按时间归并时任一路需要翻页就停下，避免下一页插到前面。
// 合成游标仅供当前列表使用，永远不发给后端。跨页去重由 feedReducer 负责。
export function mergedSearch(sources: [Source, Source], sort: string, warn: (failed: number[]) => void) {
  let serial = 0;
  let pending: { token: string; lanes: Lane[] } | undefined;
  return async (cursor?: string): Promise<OnlinePage> => {
    if (cursor && cursor !== pending?.token) throw Error("搜索已更新，请刷新");
    const request = ++serial;
    const lanes: Lane[] = cursor && pending ? pending.lanes.map((s) => ({ ...s, buffer: [...s.buffer] }))
      : sources.map(() => ({ buffer: [] }));
    const failed: number[] = [];
    let error: unknown;
    await Promise.all(lanes.map(async (lane, index) => {
      if (lane.buffer.length || lane.cursor === null) return;
      try {
        const page = await sources[index](lane.cursor);
        lane.buffer = [...page.items];
        lane.cursor = page.next === lane.cursor || !page.items.length ? null : page.next;
      } catch (reason) {
        failed.push(index);
        error = reason;
      }
    }));
    if (request !== serial) throw Error("搜索已更新");
    if (failed.length && lanes.every((l) => !l.buffer.length)) throw error;
    warn(failed);
    const items: OnlineIllust[] = [];
    let turn = 0;
    while (lanes.some((l) => l.buffer.length)) {
      const [a, b] = lanes.map((l) => l.buffer[0]);
      const direction = sort === "date_asc" ? 1 : -1;
      const time = (x: OnlineIllust) => Date.parse(x.create_date || "") || 0;
      const index = !a ? 1 : !b ? 0 : sort === "popular_desc" ? turn++ % 2
        : direction * (time(a) - time(b)) <= 0 ? 0 : 1;
      const lane = lanes[index];
      items.push(lane.buffer.shift()!);
      if (!lane.buffer.length && lane.cursor) break;
    }
    const next = lanes.some((l) => l.buffer.length || l.cursor !== null) ? "merged:" + request : null;
    pending = next ? { token: next, lanes } : undefined;
    return { items, next };
  };
}
