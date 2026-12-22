#!/usr/bin/env node
/**
 * 任务时间线合并规则的回归测试（node:test，无需额外依赖）。
 *
 * 直接导入 src/lib/taskTimeline.ts：Node 22.18+/24 默认做类型擦除，
 * 这里只用到纯函数，不依赖 React / zustand / DOM。
 *
 * 覆盖：
 *   - 取消后旧 running/进度事件不能把界面回退；
 *   - 终态先到、旧事件后到，以及卡片收起后的迟到事件不能复活任务；
 *   - 旧快照与刚启动的任务交错：请求后才启动的任务不能被误删，
 *     请求期间版本已前进的任务不能被快照判死，快照里的新执行任务要并入。
 */

import test from "node:test";
import assert from "node:assert/strict";

import { applyTaskUpdate, planSnapshotReconcile } from "../src/lib/taskTimeline.ts";

/** 构造一个字段齐全的 TaskProgress，测试里只覆盖关心的字段。 */
function task(patch) {
  return {
    id: 1,
    revision: 1,
    kind: "sync",
    state: "running",
    current: 0,
    total: 0,
    imported: 0,
    backlog: 0,
    message: "准备中",
    error: null,
    started_at: 1_000,
    finished_at: null,
    ...patch,
  };
}

/** 模拟 store：合并被接受的更新，被拒绝时保持原状态。 */
function apply(state, incoming) {
  return applyTaskUpdate(state.tasks, state.revisions, incoming) ?? state;
}

function emptyState() {
  return { tasks: {}, revisions: {} };
}

test("取消之后的旧进度事件不能把状态回退到 running", () => {
  let state = emptyState();
  state = apply(state, task({ id: 7, revision: 1, message: "开始同步" }));
  state = apply(state, task({ id: 7, revision: 2, current: 3, message: "同步中" }));
  state = apply(state, task({ id: 7, revision: 3, state: "cancelling", message: "正在取消" }));

  // 乱序到达的 rev2：比当前版本旧，必须丢弃
  const stale = apply(state, task({ id: 7, revision: 2, current: 3, message: "同步中" }));
  assert.equal(stale.tasks[7].state, "cancelling");
  assert.equal(stale.tasks[7].message, "正在取消");
  assert.equal(stale.revisions[7], 3);

  // 取消期间仍然允许更新的进度（版本更大），但不能把 cancelling 改回 running
  const newer = apply(state, task({ id: 7, revision: 4, state: "cancelling", current: 5 }));
  assert.equal(newer.tasks[7].current, 5);
  assert.equal(newer.tasks[7].state, "cancelling");
});

test("终态先到：迟到的 cancelling / running 都不能覆盖结果", () => {
  let state = emptyState();
  state = apply(state, task({ id: 8, revision: 4, state: "succeeded", message: "同步完成" }));
  state = apply(state, task({ id: 8, revision: 5, state: "succeeded", message: "重复终态" }));

  const late = apply(state, task({ id: 8, revision: 3, state: "cancelling" }));
  assert.equal(late.tasks[8].state, "succeeded");
  assert.equal(late.tasks[8].message, "同步完成");
  assert.equal(late.revisions[8], 4);
});

test("卡片收起后迟到事件不能复活任务（保留 revision 墓碑）", () => {
  let state = emptyState();
  state = apply(state, task({ id: 9, revision: 1, message: "准备" }));
  state = apply(state, task({ id: 9, revision: 2, state: "cancelled", message: "已取消" }));

  // 模拟 TaskProgress 自动收起：删卡片但保留 revisions
  const dismissed = { tasks: { ...state.tasks }, revisions: state.revisions };
  delete dismissed.tasks[9];

  const lateRunning = apply(dismissed, task({ id: 9, revision: 1, state: "running" }));
  assert.deepEqual(lateRunning.tasks, {});
  assert.equal(lateRunning.revisions[9], 2);

  // 同一终态的重放也不能重新弹卡片
  const replayed = apply(dismissed, task({ id: 9, revision: 2, state: "cancelled" }));
  assert.deepEqual(replayed.tasks, {});
});

test("旧快照与新任务交错：只核对请求前已知且版本未变的任务", () => {
  // 请求发出时的本地状态：
  //   id1 版本 3（请求期间从 2 前进过）
  //   id2 请求发出后才启动，baseline 里没有
  //   id3 已知且版本没变，快照里没有 → 可以收起
  //   id4 已知、版本没变，快照里已终态 → 合并结果
  const local = {
    1: task({ id: 1, revision: 3, message: "同步中" }),
    2: task({ id: 2, revision: 1, message: "刚启动" }),
    3: task({ id: 3, revision: 1, message: "待结束" }),
    4: task({ id: 4, revision: 2, state: "cancelling", message: "正在取消" }),
  };
  const revisions = { 1: 3, 2: 1, 3: 1, 4: 2 };
  const baseline = { 1: 2, 3: 1, 4: 2 };
  const snapshot = [
    task({ id: 4, revision: 3, state: "cancelled", message: "已取消" }),
    task({ id: 5, revision: 1, message: "快照里发现的新任务" }),
    task({ id: 6, revision: 2, state: "succeeded", message: "历史终态" }),
  ];

  const plan = planSnapshotReconcile({ tasks: local, revisions, baseline, snapshot });
  assert.deepEqual(plan.remove, [3], "只允许收起 id3；id1 版本前进、id2 请求后才启动");
  assert.deepEqual(
    plan.merge.map((row) => row.id).sort((a, b) => a - b),
    [4, 5],
    "合并 id4 的终态与 id5 的新执行任务；不复活历史终态 id6",
  );

  // 合并进 store 后，id4 的终态生效，旧取消前事件被 revision 拒绝
  let state = { tasks: local, revisions };
  for (const row of plan.merge) state = apply(state, row);
  assert.equal(state.tasks[4].state, "cancelled");
  const stale = apply(state, task({ id: 4, revision: 2, state: "cancelling" }));
  assert.equal(stale.tasks[4].state, "cancelled");
});

test("快照响应比事件旧时不能回退已前进的任务", () => {
  const local = { 11: task({ id: 11, revision: 4, state: "cancelling", current: 9 }) };
  const revisions = { 11: 4 };
  const snapshot = [task({ id: 11, revision: 3, state: "running", current: 2 })];

  const plan = planSnapshotReconcile({
    tasks: local,
    revisions,
    baseline: { 11: 4 },
    snapshot,
  });
  assert.deepEqual(plan.merge, []);
  assert.deepEqual(plan.remove, []);

  const stale = apply({ tasks: local, revisions }, snapshot[0]);
  assert.equal(stale.tasks[11].revision, 4);
  assert.equal(stale.tasks[11].state, "cancelling");
});

test("请求发出后才启动的任务即使不在快照里也不能删除", () => {
  const local = { 12: task({ id: 12, revision: 1 }) };
  const plan = planSnapshotReconcile({
    tasks: local,
    revisions: { 12: 1 },
    baseline: {},
    snapshot: [],
  });

  assert.deepEqual(plan.remove, []);
  assert.deepEqual(plan.merge, []);
});