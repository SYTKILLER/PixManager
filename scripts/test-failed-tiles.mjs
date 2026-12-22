import assert from "node:assert/strict";
import { test } from "node:test";
import { createFailedTiles, createTileRetry } from "../src/lib/tileRetry.ts";

test("持续请求或解码失败只重试三次，真实加载成功才恢复额度", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const tile = createTileRetry();
  const attempts = [];
  const fail = () => tile.schedule((n) => attempts.push(n));
  for (const [index, delay] of [5000, 15000, 45000].entries()) {
    const cancel = fail();
    t.mock.timers.tick(delay - 1);
    assert.equal(attempts.length, index);
    t.mock.timers.tick(1);
    assert.equal(attempts[index], index + 1);
    cancel(); // 请求开始，错误暂时消失，随后有路径但解码失败
  }
  fail();
  t.mock.timers.tick(120000);
  fail(); // 手动重试后仍失败
  t.mock.timers.tick(120000);
  assert.deepEqual(attempts, [1, 2, 3]);
  tile.loaded();
  fail();
  t.mock.timers.tick(5000);
  assert.deepEqual(attempts, [1, 2, 3, 1]);
});

test("隐藏或卸载取消定时器，恢复后沿用次数，新资源单独计数", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const tile = createTileRetry();
  const attempts = [];
  const retry = (n) => attempts.push(n);
  tile.schedule(retry);
  t.mock.timers.tick(5000);
  const hide = tile.schedule(retry);
  hide();
  t.mock.timers.tick(60000);
  tile.schedule(retry);
  t.mock.timers.tick(14999);
  assert.deepEqual(attempts, [1]);
  t.mock.timers.tick(1);
  const unmount = tile.schedule(retry);
  unmount();
  const next = createTileRetry();
  next.schedule(retry);
  t.mock.timers.tick(5000);
  next.schedule(retry);
  next.loaded();
  t.mock.timers.tick(60000);
  assert.deepEqual(attempts, [1, 2, 1]);
});

test("同一回调注册两次可独立注销，批量重试仅影响本页", () => {
  const a = createFailedTiles();
  const b = createFailedTiles();
  const counts = [];
  const unsubscribe = a.subscribe(() => counts.push(a.count()));
  let calls = 0;
  const retry = () => calls++;
  const first = a.register(retry);
  const second = a.register(retry);
  b.register(retry);
  a.retryAll();
  assert.equal(calls, 2);
  second();
  second();
  a.retryAll();
  assert.equal(calls, 3);
  first();
  assert.equal(a.count(), 0);
  assert.equal(b.count(), 1);
  unsubscribe();
  a.register(retry);
  assert.deepEqual(counts, [1, 2, 1, 0]);
});
