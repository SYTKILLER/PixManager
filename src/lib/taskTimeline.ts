import type { TaskProgress, TaskState } from "../types/ipc";

/**
 * 任务时间线的纯函数：事件与快照可能乱序到达，合并规则集中在这里，
 * 便于用 node 原生测试（scripts/test-task-timeline.mjs）覆盖竞态。
 *
 * 两条不变量：
 *   1. 同一 id 只接受 revision 更大的更新；
 *   2. 终态写入后回调上来的 running / cancelling 一律丢弃。
 */

/** 正在执行的任务状态（含用户已点取消、后端尚未退出的阶段）。 */
export function isTaskActiveState(state: TaskState): boolean {
  return state === "running" || state === "cancelling";
}

/** 终态：成功 / 失败 / 取消，三者互斥且不可再被事件改写。 */
export function isTaskTerminalState(state: TaskState): boolean {
  return state === "succeeded" || state === "failed" || state === "cancelled";
}

export function isTaskActive(task: Pick<TaskProgress, "state">): boolean {
  return isTaskActiveState(task.state);
}

export function isTaskTerminal(task: Pick<TaskProgress, "state">): boolean {
  return isTaskTerminalState(task.state);
}

export interface TaskCollections {
  tasks: Record<number, TaskProgress>;
  /** 每个任务 id 已接收过的最大 revision；任务收起后保留，用于拒绝迟到事件 */
  revisions: Record<number, number>;
}

/**
 * 合并一条任务事件。
 *
 * 返回 null 表示这条更新更旧（或终态后的迟到事件），调用方应保持原状。
 * `revisions` 是独立于界面卡片的墓碑：卡片收起后仍然记得最后的版本，
 * 因此终态之后姗姗来迟的 running 事件不会把任务复活。
 */
export function applyTaskUpdate(
  tasks: Record<number, TaskProgress>,
  revisions: Record<number, number>,
  incoming: TaskProgress,
): TaskCollections | null {
  const lastRevision = revisions[incoming.id] ?? 0;
  if (incoming.revision <= lastRevision) return null;

  const previous = tasks[incoming.id];
  // 终态先到：更高版本也不接受（后端终态后不会再推进 revision，
  // 走到这里说明是异常/重复数据，保持第一次的结果更安全）。
  if (previous && isTaskTerminal(previous)) return null;

  return {
    tasks: { ...tasks, [incoming.id]: incoming },
    revisions: { ...revisions, [incoming.id]: incoming.revision },
  };
}

export interface SnapshotPlan {
  /** 需要交给 applyTaskUpdate 的快照任务；revision 检查仍在合并时执行 */
  merge: TaskProgress[];
  /** 可以安全收起的本地在跑任务 id */
  remove: number[];
}

/**
 * 用 `task_snapshot` 的响应核对本地任务。
 *
 * 快照请求发出时记录 `baseline`（id → 当时 revision）。响应可能比请求更旧：
 *   - 请求发出后才启动的任务不在 baseline 里 → 无论快照是否包含都不能删除；
 *   - baseline 里但请求期间 revision 已经前进的任务 → 快照不能作为删除依据；
 *   - 只有 baseline 里、且当前 revision 仍与 baseline 相同的任务，才可按
 *     「快照里没有」判定为已结束并收起。
 * 同时把快照里发现的执行中任务并入状态（终态历史不在这里复活）。
 */
export function planSnapshotReconcile(input: {
  tasks: Record<number, TaskProgress>;
  revisions: Record<number, number>;
  baseline: Record<number, number>;
  snapshot: TaskProgress[];
}): SnapshotPlan {
  const { tasks, revisions, baseline, snapshot } = input;
  const remoteById = new Map(snapshot.map((task) => [task.id, task]));

  const merge: TaskProgress[] = [];
  for (const remote of snapshot) {
    const local = tasks[remote.id];
    if (!local) {
      // 本地没有这张卡片：只并入仍在执行的任务；终态是历史，启动/轮询时
      // 不应该把已经收起的结果重新弹出来。
      if (!isTaskTerminal(remote)) merge.push(remote);
      continue;
    }
    if (remote.revision > (revisions[remote.id] ?? 0)) merge.push(remote);
  }

  const remove: number[] = [];
  for (const local of Object.values(tasks)) {
    if (isTaskTerminal(local)) continue;
    if (remoteById.has(local.id)) continue;

    const baselineRevision = baseline[local.id];
    // 请求发出时还不知道这个任务：快照必然可能早于它启动，不能删
    if (baselineRevision === undefined) continue;
    // 请求期间已有新事件：这份快照不再能证明任务已结束
    if (revisions[local.id] !== baselineRevision) continue;
    remove.push(local.id);
  }

  return { merge, remove };
}