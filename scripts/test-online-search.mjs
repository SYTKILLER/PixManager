import assert from "node:assert/strict";
import test from "node:test";
import { field, addCondition, readHistory, rankAuthors, matchesSearch, mergedSearch } from "../src/lib/onlineSearch.ts";
import { createFeed, feedReducer } from "../src/lib/feedSession.ts";

test("字段只在确认时结束，空格、引号和内部符号保持原样", () => {
  assert.deepEqual(field("＠Pix OwO"), { kind: "author", name: "Pix OwO" });
  assert.equal(field('@“Pix” #OwO').name, '“Pix” #OwO');
  assert.equal(field('＃Hatsune Miku').name, "Hatsune Miku");
  assert.equal(field("hello @OwO"), undefined);
  assert.equal(field("@123").id, 123);
  assert.equal(field("@0").id, 0);
  assert.equal(field("@999999999999999999").id, 0);
  assert.equal(field("#123").kind, "tag");
});

test("作者替换保留标签，重复标签去重，历史兼容字符串及 UID", () => {
  let conditions = [];
  for (const s of ["@Pix", "#Cat", "#cat", "@123"]) conditions = addCondition(conditions, field(s));
  assert.equal(conditions.length, 2);
  const q = { conditions, keyword: "OwO" };
  const history = readHistory(JSON.stringify(["星空", q, null, { conditions: [null], keyword: "" }]));
  assert.deepEqual(history, [{ conditions: [], keyword: "星空" }, q]);
  assert.equal(readHistory("bad").length, 0);
});

test("同名作者保留各自 UID，精确模式过滤后缀", () => {
  const users = ["pix art", "Pix", "ＰＩＸ", "artist"].map((name, user_id) => ({ name, user_id }));
  assert.deepEqual(rankAuthors(users, "pix", "exact").map((u) => u.user_id), [1, 2]);
  assert.deepEqual(rankAuthors(users, "pix", "smart").map((u) => u.user_id), [1, 2, 0, 3]);
});

test("作者内查标签和关键词，日期含起止当天", () => {
  const q = { conditions: [field("@1"), field("#Cat")], keyword: "STAR" };
  const item = { title: "stars", tags: ["cat"], create_date: "2026-01-02T05:00:00+09:00" };
  assert.ok(matchesSearch(item, q, "2026-01-02", "2026-01-02"));
  assert.ok(!matchesSearch({ ...item, tags: ["cats"] }, q, "", ""));
  assert.ok(!matchesSearch(item, q, "", "2026-01-01"));
});

const page = (ids, next = null) => ({
  items: ids.map((illust_id) => ({ illust_id, create_date: new Date(illust_id * 1000).toISOString() })), next,
});

test("综合分页正确保留两路游标、时间顺序和跨页去重", async () => {
  const calls = [];
  const load = mergedSearch([
    async (c) => { calls.push(c); return c ? page([3]) : page([9, 7], "a"); },
    async (c) => { calls.push(c); return c ? page([2]) : page([7, 5], "b"); },
  ], "date_desc", () => {});
  let feed = feedReducer(createFeed("test", 1), { type: "enter", key: "test", session: 1, active: true });
  for (let i = 0; i < 5; i++) {
    const result = await load(feed.pending.cursor ?? undefined);
    feed = feedReducer(feed, { type: "result", page: result, requestId: feed.pending.id, session: 1 });
    if (!feed.hasMore) break;
    feed = feedReducer(feed, { type: "loadMore", active: true });
  }
  assert.deepEqual(feed.seen, [9, 7, 5, 3, 2]);
  assert.deepEqual(calls, [undefined, undefined, "a", "b"]);
});

test("部分失败保留正常结果，下一页可重试失败来源", async () => {
  let fail = true;
  const warnings = [];
  const load = mergedSearch([async () => page([3]), async () => {
    if (fail) throw Error("offline");
    return page([1]);
  }], "date_desc", (failed) => warnings.push(failed));
  const first = await load();
  assert.equal(first.items[0].illust_id, 3);
  fail = false;
  assert.equal((await load(first.next)).items[0].illust_id, 1);
  assert.deepEqual(warnings, [[1], []]);
});
