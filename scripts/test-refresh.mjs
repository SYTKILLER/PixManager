#!/usr/bin/env node
/**
 * 侧栏刷新 / 页面保留 / 在线列表竞态的回归测试（node:test，无额外依赖）。
 *
 * 直接导入 src/lib 下的纯函数模块（Node 22.18+/24 默认做类型擦除），
 * 不依赖 React / zustand / DOM，也不打开真实图库或账号。
 *
 * 覆盖：
 *   - 两种模式切页：已挂载页面不重建（不重拉）、各自滚动位置保留；
 *   - 重复点当前侧栏项：只刷新当前查询首屏 + 回顶部，并发刷新合并成一次请求；
 *   - 旧请求 / 旧账号的迟到响应被丢弃；
 *   - R18 发现连续下拉与空批次、失败后的显式重试；
 *   - 隐藏页面不发请求；子列表点父侧栏是回父页而不是刷新。
 */

import test from "node:test";
import assert from "node:assert/strict";

import { createFeed, feedReducer, visibleFeedItems } from "../src/lib/feedSession.ts";
import { matchesOnlineContentFilters } from "../src/lib/onlineFilters.ts";
import {
  emptySession,
  enterView,
  recordScroll,
  resetScroll,
  scrollFor,
} from "../src/lib/viewSession.ts";
import {
  planLocalSidebar,
  planOnlineSidebar,
  planRepeat,
} from "../src/lib/viewNav.ts";

function illust(id) {
  return {
    illust_id: id,
    title: `work-${id}`,
    url_square: "",
    url_medium: "",
    url_large: "",
    url_original: "",
    width: 600,
    height: 800,
    page_count: 1,
    user_id: 1,
    user_name: "artist",
    is_r18: false,
    ai_type: 1,
    is_bookmarked: false,
  };
}

function onlinePage(ids, next) {
  return { items: ids.map(illust), next };
}

function enter(state, active = true) {
  return feedReducer(state, { type: "enter", key: state.key, session: state.session, active });
}

/** 首屏成功加载：返回 [state, requestId] */
function loadFirst(state, ids = [1, 2], next = "page-2") {
  const started = feedReducer(state, {
    type: "enter",
    key: state.key,
    session: state.session,
    active: true,
  });
  assert.ok(started.pending, "首屏应该发起请求");
  const requestId = started.pending.id;
  return [
    feedReducer(started, {
      type: "result",
      requestId,
      session: started.session,
      page: onlinePage(ids, next),
      discovery: false,
    }),
    requestId,
  ];
}

test("在线内容筛选组合 R18 和 AI，筛空最新批次时保留游标并暂停自动追加", () => {
  const rows = [
    illust(1),
    { ...illust(2), is_r18: true, ai_type: 2 },
    { ...illust(3), ai_type: 2 },
    { ...illust(4), is_r18: true },
  ];
  const filters = { r18: "hide", ai: "only" };
  const matches = (item) => matchesOnlineContentFilters(item, filters);
  assert.deepEqual(rows.filter(matches).map((item) => item.illust_id), [3]);
  assert.deepEqual(rows.filter((item) => matchesOnlineContentFilters(item, { r18: "only", ai: "hide" })), [rows[3]]);

  let feed = enter(createFeed("recommended", 1));
  const receive = (items, next) => {
    feed = feedReducer(feed, { type: "result", requestId: feed.pending.id, session: 1, page: { items, next }, discovery: false });
    return visibleFeedItems(feed, matches, true);
  };
  assert.deepEqual(receive(rows.slice(0, 3), "page-2"), { items: [rows[2]], manual: false });
  feed = feedReducer(feed, { type: "loadMore", active: true });
  assert.deepEqual(receive([rows[0], rows[3]], "page-3"), { items: [rows[2]], manual: true });
  assert.equal(feed.next, "page-3");
  assert.equal(visibleFeedItems(feed, () => true, false).manual, false);
  feed = feedReducer(feed, { type: "loadMore", active: true });
  const matchingNext = { ...illust(5), ai_type: 2 };
  assert.deepEqual(receive([matchingNext], "page-4"), { items: [rows[2], matchingNext], manual: false });
});

test("搜索保留达到收藏下限的作品，连续筛空时等待手动翻页，切换门槛重置游标", () => {
  let feed = enter(createFeed("search:1000", 1));
  const show = (min) => visibleFeedItems(feed, () => true, false, min);
  const receive = (counts, next) => {
    const items = counts.map((total_bookmarks, i) => ({ ...illust(feed.items.length + i), total_bookmarks }));
    feed = feedReducer(feed, { type: "result", requestId: feed.pending.id, session: 1, page: { items, next }, discovery: false });
  };
  for (const next of ["page-2", "page-3"]) {
    receive([0, 999, undefined], next);
    assert.deepEqual(show(1000), { items: [], manual: true });
    feed = feedReducer(feed, { type: "loadMore", active: true });
    assert.equal(feed.pending.cursor, next);
  }
  receive([1000, 999, 5001], "page-4");
  assert.deepEqual(show(1000).items.map((item) => item.total_bookmarks), [1000, 5001]);
  assert.equal(show(1000).manual, false);
  assert.equal(show(0).items.length, 9);
  feed = feedReducer(feed, { type: "loadMore", active: true });
  receive([100], "page-5");
  assert.equal(show(1000).manual, true);
  assert.equal(show(1000).items.length, 2);
  feed = feedReducer(feed, { type: "enter", key: "search:100", session: 1, active: true });
  assert.equal(feed.pending.cursor, null);
  assert.deepEqual(feed.items, []);
  receive([99], null);
  assert.deepEqual(show(100), { items: [], manual: false });
});

test("首次进入只拉首屏，切走再回来不重拉", () => {
  let state = createFeed("recommended", 1);
  [state] = loadFirst(state, [1, 2], "page-2");
  assert.deepEqual(state.items.map((item) => item.illust_id), [1, 2]);
  assert.equal(state.hasMore, true);

  // 切走：只是 active=false，状态原封不动
  const away = feedReducer(state, {
    type: "enter",
    key: "recommended",
    session: 1,
    active: false,
  });
  assert.equal(away, state);

  // 切回来：同一个查询且已加载 → 不产生新请求
  const back = enter(state);
  assert.equal(back, state);
  assert.equal(back.pending, null);
});

test("换筛选 / 换账号后请求 id 继续递增，不会被上一次的 id 挡住加载", () => {
  let state = createFeed("ranking:day", 1);
  let firstId;
  [state, firstId] = loadFirst(state, [1], null);

  const changedFilter = feedReducer(state, {
    type: "enter",
    key: "ranking:week",
    session: 1,
    active: true,
  });
  assert.ok(changedFilter.pending.id > firstId);
  assert.deepEqual(changedFilter.items, []);

  state = feedReducer(changedFilter, {
    type: "result",
    requestId: changedFilter.pending.id,
    session: 1,
    page: onlinePage([2], null),
    discovery: false,
  });
  const lastId = state.seq;
  const changedSession = feedReducer(state, {
    type: "enter",
    key: "ranking:week",
    session: 2,
    active: true,
  });
  assert.ok(changedSession.pending.id > lastId);
});

test("重复点当前项：首屏在跑时合并成一次请求，加载完成后才刷新", () => {
  let state = createFeed("ranking:day", 1);
  state = feedReducer(state, {
    type: "enter",
    key: "ranking:day",
    session: 1,
    active: true,
  });
  const firstId = state.pending.id;

  // 手速很快的第二次点击不能打第二次接口
  const doubleClick = feedReducer(state, { type: "refresh", active: true });
  assert.equal(doubleClick, state);
  assert.equal(doubleClick.pending.id, firstId);

  state = feedReducer(state, {
    type: "result",
    requestId: firstId,
    session: 1,
    page: onlinePage([1, 2, 3], "page-2"),
    discovery: false,
  });

  // 首屏完成后再点：清空列表、从第一页重取（筛选/搜索词在 feedKey 里，不变）
  const refreshed = feedReducer(state, { type: "refresh", active: true });
  assert.deepEqual(refreshed.items, []);
  assert.equal(refreshed.pending.cursor, null);
  assert.notEqual(refreshed.pending.id, firstId);
});

test("手动刷新会作废在途的追加请求，旧响应不能混进新列表", () => {
  let state = createFeed("recommended", 1);
  [state] = loadFirst(state);
  state = feedReducer(state, { type: "loadMore", active: true });
  const moreId = state.pending.id;
  assert.equal(state.pending.cursor, "page-2");

  state = feedReducer(state, { type: "refresh", active: true });
  const refreshId = state.pending.id;
  assert.notEqual(refreshId, moreId);
  assert.deepEqual(state.items, []);

  // 追加请求的迟到响应：请求 id 对不上，整个状态保持不变
  const late = feedReducer(state, {
    type: "result",
    requestId: moreId,
    session: 1,
    page: onlinePage([7, 8], null),
    discovery: false,
  });
  assert.equal(late, state);
  assert.deepEqual(late.items, []);
});

test("换账号后旧响应被丢弃，新账号从自己的第一页开始", () => {
  let state = createFeed("bookmarks:public", 1);
  [state] = loadFirst(state, [1, 2], "page-2");
  const oldSession = state.session;

  // 同一查询、新账号：列表清空，旧数据不能留在界面上
  const switched = feedReducer(state, {
    type: "enter",
    key: "bookmarks:public",
    session: 2,
    active: true,
  });
  assert.equal(switched.session, 2);
  assert.deepEqual(switched.items, []);
  assert.equal(switched.pending.cursor, null);

  // 旧账号的迟到响应即使请求 id 撞上，也按账号代数丢弃
  const lateOldAccount = feedReducer(switched, {
    type: "result",
    requestId: switched.pending.id,
    session: oldSession,
    page: onlinePage([3, 4], null),
    discovery: false,
  });
  assert.equal(lateOldAccount, switched);
  assert.deepEqual(lateOldAccount.items, []);
});

test("R18 发现：连续下拉累积去重，空批次停下等「再加载一批」，游标耗尽后不再请求", () => {
  let state = createFeed("recommended:r18", 1);
  state = feedReducer(state, {
    type: "enter",
    key: "recommended:r18",
    session: 1,
    active: true,
  });
  const firstId = state.pending.id;
  state = feedReducer(state, {
    type: "result",
    requestId: firstId,
    session: 1,
    page: onlinePage([1, 2], "cursor-2"),
    discovery: true,
  });

  state = feedReducer(state, { type: "loadMore", active: true });
  assert.equal(state.pending.cursor, "cursor-2");
  const secondId = state.pending.id;
  state = feedReducer(state, {
    type: "result",
    requestId: secondId,
    session: 1,
    page: onlinePage([2, 3], "cursor-3"),
    discovery: true,
  });
  assert.deepEqual(state.items.map((item) => item.illust_id), [1, 2, 3]);

  // 发现页重复返回同一批（游标仍在前进）：hasMore 保留，但 repeatedBatch 让自动加载停下
  state = feedReducer(state, { type: "loadMore", active: true });
  const thirdId = state.pending.id;
  state = feedReducer(state, {
    type: "result",
    requestId: thirdId,
    session: 1,
    page: onlinePage([2, 3], "cursor-4"),
    discovery: true,
  });
  assert.equal(state.repeatedBatch, true);
  assert.deepEqual(state.items.map((item) => item.illust_id), [1, 2, 3]);

  // 按钮触发「再加载一批」用的是新的游标
  state = feedReducer(state, { type: "retry", active: true });
  assert.equal(state.pending.cursor, "cursor-4");
  const fourthId = state.pending.id;
  state = feedReducer(state, {
    type: "result",
    requestId: fourthId,
    session: 1,
    page: onlinePage([4], null),
    discovery: true,
  });
  assert.equal(state.repeatedBatch, false);
  assert.equal(state.hasMore, false);
  const exhausted = feedReducer(state, { type: "loadMore", active: true });
  assert.equal(exhausted, state);
});

test("首屏失败不自动重试；显式重试才重新请求，成功后清掉错误", () => {
  let state = createFeed("search:cat", 1);
  state = feedReducer(state, {
    type: "enter",
    key: "search:cat",
    session: 1,
    active: true,
  });
  const requestId = state.pending.id;
  state = feedReducer(state, {
    type: "failure",
    requestId,
    session: 1,
    error: { code: "INTERNAL", message: "网络断开" },
  });
  assert.equal(state.error?.message, "网络断开");
  assert.equal(state.pending, null);

  // 回到该页（没有定时器）不会自己重试
  assert.equal(enter(state), state);

  state = feedReducer(state, { type: "retry", active: true });
  assert.equal(state.pending.cursor, null);
  const retryId = state.pending.id;
  state = feedReducer(state, {
    type: "result",
    requestId: retryId,
    session: 1,
    page: onlinePage([5], null),
    discovery: false,
  });
  assert.equal(state.error, null);
  assert.deepEqual(state.items.map((item) => item.illust_id), [5]);
});

test("追加失败后重试沿用同一游标，不会跳页", () => {
  let state = createFeed("following:public", 1);
  [state] = loadFirst(state);
  state = feedReducer(state, { type: "loadMore", active: true });
  const requestId = state.pending.id;
  state = feedReducer(state, {
    type: "failure",
    requestId,
    session: 1,
    error: { code: "INTERNAL", message: "HTTP 500" },
  });
  assert.equal(state.pending, null);
  assert.equal(state.next, "page-2");

  state = feedReducer(state, { type: "retry", active: true });
  assert.equal(state.pending.cursor, "page-2");
});

test("隐藏页面不发请求：进入/刷新/下拉/重试都被忽略", () => {
  const state = createFeed("recommended", 1);
  assert.equal(
    feedReducer(state, { type: "enter", key: "recommended", session: 1, active: false }),
    state,
  );
  assert.equal(feedReducer(state, { type: "refresh", active: false }), state);
  assert.equal(feedReducer(state, { type: "loadMore", active: false }), state);
  assert.equal(feedReducer(state, { type: "retry", active: false }), state);
});

test("同一批里重复出现的作品 id 只保留一次", () => {
  let state = createFeed("recommended", 1);
  state = feedReducer(state, {
    type: "enter",
    key: "recommended",
    session: 1,
    active: true,
  });
  const requestId = state.pending.id;
  state = feedReducer(state, {
    type: "result",
    requestId,
    session: 1,
    page: onlinePage([5, 5, 6, 5], null),
    discovery: false,
  });
  assert.deepEqual(state.items.map((item) => item.illust_id), [5, 6]);
});

test("收藏状态只更新对应卡片", () => {
  let state = createFeed("recommended", 1);
  [state] = loadFirst(state, [1, 2], null);
  state = feedReducer(state, { type: "bookmark", illustId: 2, bookmarked: true });
  assert.equal(state.items[0].is_bookmarked, false);
  assert.equal(state.items[1].is_bookmarked, true);
});

test("两种模式切页：已访问页面不重建，滚动位置按页保留，手动刷新才回顶部", () => {
  let session = emptySession();
  session = enterView(session, "gallery");
  session = recordScroll(session, "gallery", 820);
  session = enterView(session, "authors");
  session = recordScroll(session, "authors", 120);
  session = enterView(session, "online:recommended");

  // 回到画廊：mounted 不变（不会重新挂载 / 重拉），滚动位置还在
  const revisited = enterView(session, "gallery");
  assert.equal(revisited, session);
  assert.deepEqual(revisited.mounted, ["gallery", "authors", "online:recommended"]);
  assert.equal(scrollFor(revisited, "gallery"), 820);
  assert.equal(scrollFor(revisited, "authors"), 120);
  assert.equal(scrollFor(revisited, "online:recommended"), 0);

  // 手动刷新当前页：只把该页滚动清到 0，其它页不受影响
  const refreshed = resetScroll(revisited, "gallery");
  assert.equal(scrollFor(refreshed, "gallery"), 0);
  assert.equal(scrollFor(refreshed, "authors"), 120);
  assert.deepEqual(refreshed.mounted, revisited.mounted);
});

test("侧栏点击策略：换页不刷新，重复点当前根项才刷新，子列表回父页", () => {
  assert.equal(planLocalSidebar("gallery", "gallery"), "repeat");
  assert.equal(planLocalSidebar("gallery", "authors"), "navigate");
  assert.equal(planRepeat(false), "refresh");
  assert.equal(planRepeat(true), "back-to-parent");

  // 在线：正在看别人的主页时点「我的主页」是回自己，不是刷新别人
  assert.equal(planOnlineSidebar("mine", "mine", true), "back-to-self");
  assert.equal(planOnlineSidebar("mine", "mine", false), "repeat");
  assert.equal(planOnlineSidebar("recommended", "mine", false), "navigate");
  assert.equal(planOnlineSidebar("ranking", "ranking", false), "repeat");
});
