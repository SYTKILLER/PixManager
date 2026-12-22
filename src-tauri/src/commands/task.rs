use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Emitter, State};

/// 统一任务事件：开始、进度、取消、终态都从这一条通道推给前端。
///
/// 每个事件都是完整快照（含 `id` 与 `state`），前端按 `id` 独立落盘；
/// 终态事件之后再来的迟到进度会被后端直接丢弃。
pub const TASK_EVENT: &str = "task-progress";

/// 终态任务在内存里保留多少条：前端重载后能恢复「刚才那个任务」的结果，
/// 但不会无限增长。
const MAX_FINISHED: usize = 12;

/// 任务类型。决定显示文案，也决定互斥槽位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Scan,
    Sync,
    Subs,
    Repair,
    Avatar,
}

impl TaskKind {
    /// 互斥槽位：订阅检查与补缺页都要写库/下载，沿用同一把 `download` 槽；
    /// 同步、扫描、头像各自独立，因此同步与订阅仍可并行。
    fn slot(self) -> &'static str {
        match self {
            TaskKind::Scan => "scan",
            TaskKind::Sync => "sync",
            TaskKind::Subs | TaskKind::Repair => "download",
            TaskKind::Avatar => "avatar",
        }
    }
}

/// 任务状态机：running → cancelling → succeeded / failed / cancelled。
///
/// 终态一旦写入就不再变化；`succeeded` / `failed` / `cancelled` 之间互斥，
/// 先到者赢，避免并发收尾互相覆盖。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Running,
    Cancelling,
    Succeeded,
    Failed,
    Cancelled,
}

impl TaskState {
    pub fn is_terminal(self) -> bool {
        matches!(self, TaskState::Succeeded | TaskState::Failed | TaskState::Cancelled)
    }
}

/// 一次任务执行的完整快照，既是事件 payload，也是 `task_snapshot` 的返回项。
#[derive(Debug, Clone, serde::Serialize)]
pub struct TaskProgress {
    /// 每次执行唯一，递增分配；前端用它区分并行的同步 / 订阅任务。
    pub id: u64,
    /// 同一 id 的更新序号：每次实际状态/进度变化在状态锁内 +1。
    ///
    /// 事件在释放锁之后才 emit，cancelling / running / terminal 可能乱序到达；
    /// 前端只接受 revision 更大的更新，保证界面不会被旧事件回退。
    pub revision: u64,
    pub kind: TaskKind,
    pub state: TaskState,
    pub current: usize,
    pub total: usize,
    /// 本次已入库 / 已下载 / 已更新的数量（不同任务类型含义见前端标题）
    pub imported: usize,
    pub backlog: usize,
    pub message: String,
    pub error: Option<String>,
    pub started_at: u64,
    pub finished_at: Option<u64>,
}

/// 增量进度：只写给出的字段，其余保持上一次的值。
#[derive(Debug, Clone, Default)]
pub struct TaskUpdate {
    pub current: Option<usize>,
    pub total: Option<usize>,
    pub imported: Option<usize>,
    pub backlog: Option<usize>,
    pub message: Option<String>,
}

impl TaskUpdate {
    pub fn current(mut self, value: usize) -> Self {
        self.current = Some(value);
        self
    }

    pub fn total(mut self, value: usize) -> Self {
        self.total = Some(value);
        self
    }

    pub fn imported(mut self, value: usize) -> Self {
        self.imported = Some(value);
        self
    }

    pub fn backlog(mut self, value: usize) -> Self {
        self.backlog = Some(value);
        self
    }

    pub fn message(mut self, value: impl Into<String>) -> Self {
        self.message = Some(value.into());
        self
    }
}

struct Record {
    progress: TaskProgress,
    cancel: Arc<AtomicBool>,
}

struct Inner {
    next_id: u64,
    /// 互斥槽：槽位名 → 当前占用它的任务 id
    slots: HashMap<&'static str, u64>,
    records: HashMap<u64, Record>,
    /// 终态任务的完成顺序，超出 `MAX_FINISHED` 时从最旧的开始丢
    finished: Vec<u64>,
}

/// 后台任务注册表：持有互斥槽位与所有任务快照。
///
/// 内部用 `Arc<Mutex<..>>`：任务命令借出 `TaskSlot`，`spawn_blocking` 里
/// 只需要一个可 `'static` 的 `TaskHandle` 报进度，两者指向同一份状态。
#[derive(Clone, Default)]
pub struct TaskRegistry {
    inner: Arc<Mutex<Inner>>,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            next_id: 1,
            slots: HashMap::new(),
            records: HashMap::new(),
            finished: Vec::new(),
        }
    }
}

impl TaskRegistry {
    /// 开始一次任务；同类（或共用槽位）任务已在跑时返回 None。
    ///
    /// 测试专用入口（不推事件）；命令走 `begin_with_app` 让开后即出现浮窗。
    #[cfg(test)]
    pub fn begin(&self, kind: TaskKind, message: impl Into<String>) -> Option<TaskSlot<'_>> {
        self.begin_inner(kind, message, None)
    }

    /// 同 `begin`，额外绑定事件发送器：开跑即推一条 running 快照。
    pub fn begin_with_app(
        &self,
        kind: TaskKind,
        message: impl Into<String>,
        app: &AppHandle,
    ) -> Option<TaskSlot<'_>> {
        self.begin_inner(kind, message, Some(app.clone()))
    }

    fn begin_inner(
        &self,
        kind: TaskKind,
        message: impl Into<String>,
        app: Option<AppHandle>,
    ) -> Option<TaskSlot<'_>> {
        let mut inner = self.inner.lock().ok()?;
        if inner.slots.contains_key(kind.slot()) {
            return None;
        }

        let id = inner.next_id;
        inner.next_id += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = TaskProgress {
            id,
            revision: 1,
            kind,
            state: TaskState::Running,
            current: 0,
            total: 0,
            imported: 0,
            backlog: 0,
            message: message.into(),
            error: None,
            started_at: now_ms(),
            finished_at: None,
        };
        let payload = progress.clone();

        inner.slots.insert(kind.slot(), id);
        inner.records.insert(
            id,
            Record {
                progress,
                cancel: cancel.clone(),
            },
        );
        drop(inner);

        emit(app.as_ref(), &payload);
        Some(TaskSlot {
            registry: self,
            id,
            kind,
            cancel,
            app,
        })
    }

    /// 取消指定任务：只置位它自己的标志，不影响并行的其它任务。
    ///
    /// 返回 false 表示任务不存在或已经结束（迟到点击不再改终态）。
    pub fn cancel(&self, id: u64, app: Option<&AppHandle>) -> bool {
        let payload = {
            let Ok(mut inner) = self.inner.lock() else {
                return false;
            };
            let Some(record) = inner.records.get_mut(&id) else {
                return false;
            };
            if record.progress.state.is_terminal() {
                return false;
            }
            record.cancel.store(true, Ordering::Relaxed);
            if record.progress.state == TaskState::Running {
                record.progress.state = TaskState::Cancelling;
                // 取消也是一次实际状态更新：版本必须在同一把锁内推进
                record.progress.revision += 1;
                Some(record.progress.clone())
            } else {
                None
            }
        };

        if let Some(payload) = payload {
            emit(app, &payload);
        }
        true
    }

    /// 当前所有任务快照：先 running/cancelling（按开始时间），再最近终态（新→旧）。
    ///
    /// 前端启动或重载时拿它恢复正在跑的任务，不依赖是否错过事件。
    pub fn snapshot(&self) -> Vec<TaskProgress> {
        let Ok(inner) = self.inner.lock() else {
            return Vec::new();
        };

        let mut running: Vec<TaskProgress> = inner
            .records
            .values()
            .filter(|record| !record.progress.state.is_terminal())
            .map(|record| record.progress.clone())
            .collect();
        running.sort_by_key(|progress| progress.id);

        let mut finished: Vec<TaskProgress> = inner
            .records
            .values()
            .filter(|record| record.progress.state.is_terminal())
            .map(|record| record.progress.clone())
            .collect();
        finished.sort_by(|left, right| right.finished_at.cmp(&left.finished_at));

        running.extend(finished);
        running
    }
}

/// 任务槽守卫：持有期间该类任务被视为在跑，Drop 时落终态并释放槽位。
///
/// 正常返回、`?` 早退、panic 展开都会走到 Drop，槽位不会泄漏；
/// 显式调用 `succeed` / `fail` / `cancelled` 时终态先写入，Drop 只负责释放槽位。
pub struct TaskSlot<'a> {
    registry: &'a TaskRegistry,
    id: u64,
    kind: TaskKind,
    cancel: Arc<AtomicBool>,
    app: Option<AppHandle>,
}

impl TaskSlot<'_> {
    /// 本次执行的唯一 id（测试与日志用）。
    #[cfg(test)]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// 取消标志。clone 出来交给 `spawn_blocking` 后仍与槽位共享同一个 AtomicBool。
    pub fn cancel(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// 可 `'static` 的进度句柄，给 `spawn_blocking` 里的闭包用；不负责释放槽位。
    pub fn handle(&self) -> TaskHandle {
        TaskHandle {
            inner: self.registry.inner.clone(),
            id: self.id,
            app: self.app.clone(),
        }
    }

    /// 写一次增量进度；任务已终态时丢弃，保证迟到的进度不覆盖结果。
    pub fn report(&self, update: TaskUpdate) {
        if let Some(payload) = update_record(&self.registry.inner, self.id, update) {
            emit(self.app.as_ref(), &payload);
        }
    }

    pub fn succeed(&self, message: impl Into<String>) {
        self.finish(TaskState::Succeeded, Some(message.into()), None);
    }

    pub fn fail(&self, message: impl Into<String>) {
        let message = message.into();
        self.finish(
            TaskState::Failed,
            Some(message.clone()),
            Some(message),
        );
    }

    pub fn cancelled(&self, message: impl Into<String>) {
        self.finish(TaskState::Cancelled, Some(message.into()), None);
    }

    /// 写终态。只有第一次生效，之后的状态（含 Drop 兜底）都不会覆盖它。
    fn finish(
        &self,
        state: TaskState,
        message: Option<String>,
        error: Option<String>,
    ) {
        if let Some(payload) = finish_record(&self.registry.inner, self.id, state, message, error) {
            emit(self.app.as_ref(), &payload);
        }
    }
}

impl Drop for TaskSlot<'_> {
    fn drop(&mut self) {
        // 走到这里还没终态，说明是 `?` 早退、JoinError 或 panic：
        // 取消过就记「已取消」，否则记「失败」，不能让快照永远停在 running。
        if self.cancel.load(Ordering::Relaxed) {
            self.finish(
                TaskState::Cancelled,
                Some("任务已取消".to_string()),
                None,
            );
        } else {
            self.finish(
                TaskState::Failed,
                Some("任务异常结束".to_string()),
                Some("任务异常结束".to_string()),
            );
        }

        if let Ok(mut inner) = self.registry.inner.lock() {
            if inner.slots.get(self.kind.slot()) == Some(&self.id) {
                inner.slots.remove(self.kind.slot());
            }
        }
    }
}

/// 只报进度的轻量句柄：可以在阻塞线程里用，Drop 不会释放槽位。
pub struct TaskHandle {
    inner: Arc<Mutex<Inner>>,
    id: u64,
    app: Option<AppHandle>,
}

impl TaskHandle {
    pub fn report(&self, update: TaskUpdate) {
        if let Some(payload) = update_record(&self.inner, self.id, update) {
            emit(self.app.as_ref(), &payload);
        }
    }
}

fn update_record(
    inner: &Arc<Mutex<Inner>>,
    id: u64,
    update: TaskUpdate,
) -> Option<TaskProgress> {
    let mut inner = inner.lock().ok()?;
    let record = inner.records.get_mut(&id)?;
    if record.progress.state.is_terminal() {
        return None;
    }

    let mut changed = false;
    if let Some(current) = update.current {
        if record.progress.current != current {
            record.progress.current = current;
            changed = true;
        }
    }
    if let Some(total) = update.total {
        if record.progress.total != total {
            record.progress.total = total;
            changed = true;
        }
    }
    if let Some(imported) = update.imported {
        if record.progress.imported != imported {
            record.progress.imported = imported;
            changed = true;
        }
    }
    if let Some(backlog) = update.backlog {
        if record.progress.backlog != backlog {
            record.progress.backlog = backlog;
            changed = true;
        }
    }
    if let Some(message) = update.message {
        if record.progress.message != message {
            record.progress.message = message;
            changed = true;
        }
    }

    // 值没变就不算一次更新：不推进 revision，也不发事件
    if !changed {
        return None;
    }
    record.progress.revision += 1;
    Some(record.progress.clone())
}

fn finish_record(
    inner: &Arc<Mutex<Inner>>,
    id: u64,
    state: TaskState,
    message: Option<String>,
    error: Option<String>,
) -> Option<TaskProgress> {
    if !state.is_terminal() {
        return None;
    }
    let mut inner = inner.lock().ok()?;
    let payload = {
        let record = inner.records.get_mut(&id)?;
        if record.progress.state.is_terminal() {
            return None;
        }
        record.progress.state = state;
        if let Some(message) = message {
            record.progress.message = message;
        }
        if error.is_some() {
            record.progress.error = error;
        }
        record.progress.finished_at = Some(now_ms());
        record.progress.revision += 1;
        record.progress.clone()
    };

    inner.finished.push(id);
    while inner.finished.len() > MAX_FINISHED {
        let oldest = inner.finished.remove(0);
        inner.records.remove(&oldest);
    }
    Some(payload)
}

fn emit(app: Option<&AppHandle>, progress: &TaskProgress) {
    if let Some(app) = app {
        let _ = app.emit(TASK_EVENT, progress);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 取消指定任务：只影响这一条，同一时间跑着的同步/订阅互不牵连。
#[tauri::command]
pub fn cancel_task(app: AppHandle, state: State<'_, TaskRegistry>, task_id: u64) -> bool {
    state.cancel(task_id, Some(&app))
}

/// 当前任务快照：前端启动/重载后据此恢复正在跑的任务与最近结果。
#[tauri::command]
pub fn task_snapshot(state: State<'_, TaskRegistry>) -> Vec<TaskProgress> {
    state.snapshot()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn ids_are_unique_and_kinds_have_their_own_slots() {
        let registry = TaskRegistry::default();

        let scan = registry.begin(TaskKind::Scan, "扫描").unwrap();
        assert!(registry.begin(TaskKind::Scan, "再次扫描").is_none(), "同类任务互斥");
        let sync = registry.begin(TaskKind::Sync, "同步").unwrap();

        assert_ne!(scan.id(), sync.id(), "每次执行必须有唯一 id");
        assert!(registry.begin(TaskKind::Avatar, "头像").is_some());
    }

    #[test]
    fn subscriptions_and_repair_share_the_download_slot() {
        let registry = TaskRegistry::default();
        let subs = registry.begin(TaskKind::Subs, "订阅").unwrap();

        assert!(
            registry.begin(TaskKind::Repair, "补缺页").is_none(),
            "订阅与补缺页共用下载槽，不能同时跑"
        );
        // 同步走自己的槽，可以与订阅并行
        let sync = registry.begin(TaskKind::Sync, "同步").unwrap();

        drop(subs);
        assert!(
            registry.begin(TaskKind::Repair, "补缺页").is_some(),
            "订阅结束后补缺页应能开始"
        );
        drop(sync);
    }

    #[test]
    fn late_progress_cannot_override_terminal_state() {
        let registry = TaskRegistry::default();
        let slot = registry.begin(TaskKind::Sync, "同步").unwrap();
        let handle = slot.handle();

        slot.report(TaskUpdate::default().current(3).total(10).message("同步中"));
        let report_revision = registry
            .snapshot()
            .into_iter()
            .find(|task| task.id == slot.id())
            .unwrap()
            .revision;
        slot.succeed("同步完成");

        // 终态之后迟到的进度必须被丢弃，revision 也不能倒退
        handle.report(TaskUpdate::default().current(9).total(10).message("迟到的进度"));
        let snapshot = registry.snapshot();
        let task = snapshot.iter().find(|task| task.id == slot.id()).unwrap();
        assert_eq!(task.state, TaskState::Succeeded);
        assert_eq!(task.current, 3, "终态进度不能被迟到事件改写");
        assert_eq!(task.message, "同步完成");
        assert!(task.revision > report_revision, "终态必须推进 revision");
    }

    #[test]
    fn concurrent_reports_advance_revision_once_per_change() {
        let registry = TaskRegistry::default();
        let slot = registry.begin(TaskKind::Sync, "同步").unwrap();
        let handle = slot.handle();
        assert_eq!(
            registry.snapshot()[0].revision,
            1,
            "任务创建本身是第 1 版"
        );

        thread::scope(|scope| {
            for value in 0..32usize {
                let handle = &handle;
                scope.spawn(move || {
                    handle.report(TaskUpdate::default().current(value).total(32));
                });
            }
        });

        // 每个线程 current 都不同，32 次都会实际改变状态 → 版本 1 + 32
        let snapshot = registry.snapshot();
        let task = snapshot.iter().find(|task| task.id == slot.id()).unwrap();
        assert_eq!(task.revision, 33);
        assert_eq!(task.total, 32);
    }

    #[test]
    fn cancel_advances_revision_and_old_progress_keeps_its_own_revision() {
        let registry = TaskRegistry::default();
        let slot = registry.begin(TaskKind::Subs, "订阅").unwrap();
        let task_id = slot.id();

        slot.report(TaskUpdate::default().current(1).message("下载中"));
        let before_cancel = registry.snapshot()[0].revision;
        assert!(registry.cancel(task_id, None));

        let cancelled = registry.snapshot();
        let task = cancelled.iter().find(|task| task.id == task_id).unwrap();
        assert_eq!(task.state, TaskState::Cancelling);
        assert_eq!(task.revision, before_cancel + 1, "取消必须推进 revision");
        // 取消之后的新进度仍然合法，但版本必须比 cancelling 更大
        slot.report(TaskUpdate::default().current(2).message("取消中"));
        let after = registry.snapshot();
        let task = after.iter().find(|task| task.id == task_id).unwrap();
        assert_eq!(task.current, 2);
        assert!(task.revision > cancelled[0].revision);
    }

    #[test]
    fn no_change_report_does_not_advance_revision() {
        let registry = TaskRegistry::default();
        let slot = registry.begin(TaskKind::Repair, "校验").unwrap();
        slot.report(TaskUpdate::default().current(3).total(9).message("校验中"));
        let revision = registry.snapshot()[0].revision;

        // 完全相同的值：不是一次实际更新，不推进版本也不发事件
        slot.report(TaskUpdate::default().current(3).total(9).message("校验中"));
        let snapshot = registry.snapshot();
        assert_eq!(snapshot[0].revision, revision);
    }

    #[test]
    fn concurrent_finishes_settle_on_one_terminal_state() {
        let registry = TaskRegistry::default();
        let slot = registry.begin(TaskKind::Subs, "订阅").unwrap();

        thread::scope(|scope| {
            scope.spawn(|| slot.succeed("完成"));
            scope.spawn(|| slot.fail("失败"));
            scope.spawn(|| slot.cancelled("取消"));
        });

        let snapshot = registry.snapshot();
        let task = snapshot.iter().find(|task| task.id == slot.id()).unwrap();
        assert!(task.state.is_terminal());
        assert!(task.finished_at.is_some());
        // 第一条终态是唯一结果，后续并发收尾不能改写
        let state_after = task.state;
        slot.succeed("又来一次");
        let snapshot = registry.snapshot();
        let task = snapshot.iter().find(|task| task.id == slot.id()).unwrap();
        assert_eq!(task.state, state_after);
        assert_eq!(task.message, match state_after {
            TaskState::Succeeded => "完成",
            TaskState::Failed => "失败",
            TaskState::Cancelled => "取消",
            _ => unreachable!(),
        });
    }

    #[test]
    fn cancel_targets_one_task_and_slot_can_restart() {
        let registry = TaskRegistry::default();
        let sync = registry.begin(TaskKind::Sync, "同步").unwrap();
        let subs = registry.begin(TaskKind::Subs, "订阅").unwrap();
        let sync_id = sync.id();

        assert!(registry.cancel(sync_id, None));
        assert!(sync.is_cancelled(), "被取消的任务标志要置位");
        assert!(!subs.is_cancelled(), "取消单个任务不能波及并行任务");
        assert_eq!(
            registry.snapshot()[0].state,
            TaskState::Cancelling,
            "取消先进入 cancelling，等任务自己收尾"
        );

        // 模拟任务响应取消后退出：守卫 Drop 释放槽位并落取消终态
        drop(sync);
        let restarted = registry.begin(TaskKind::Sync, "重新同步").unwrap();
        assert_ne!(restarted.id(), sync_id, "重启后必须是新的任务 id");
        restarted.report(TaskUpdate::default().current(2));

        // 旧任务（已终态）不再接收进度，也不会覆盖新任务
        let snapshot = registry.snapshot();
        let old = snapshot.iter().find(|task| task.id == sync_id).unwrap();
        assert_eq!(old.state, TaskState::Cancelled);
        assert_eq!(old.current, 0);
        let old_revision = old.revision;
        let current = snapshot
            .iter()
            .find(|task| task.id == restarted.id())
            .unwrap();
        assert_eq!(current.state, TaskState::Running);
        assert_eq!(current.current, 2);
        assert_eq!(current.revision, 2, "新任务从 revision 1 开始，首次更新后为 2");
        assert!(old_revision > 1, "取消 + 终态都推进过旧任务版本");
    }

    #[test]
    fn drop_without_explicit_finish_falls_back_to_failed() {
        let registry = TaskRegistry::default();
        let id = {
            let slot = registry.begin(TaskKind::Scan, "扫描").unwrap();
            let id = slot.id();
            // 模拟 `?` 早退 / JoinError：没写终态就离开作用域
            drop(slot);
            id
        };

        let snapshot = registry.snapshot();
        let task = snapshot.iter().find(|task| task.id == id).unwrap();
        assert_eq!(task.state, TaskState::Failed);
        assert_eq!(task.error.as_deref(), Some("任务异常结束"));
        assert!(
            registry.begin(TaskKind::Scan, "重试").is_some(),
            "异常结束后槽位必须释放"
        );
    }

    #[test]
    fn snapshot_restores_running_and_recent_terminal_tasks() {
        let registry = TaskRegistry::default();
        let running = registry.begin(TaskKind::Avatar, "头像").unwrap();
        let finished = registry.begin(TaskKind::Scan, "扫描").unwrap();
        let finished_id = finished.id();
        finished.succeed("扫描完成");
        let finished_id = finished_id;
        drop(finished);

        let snapshot = registry.snapshot();
        assert_eq!(snapshot.first().map(|task| task.id), Some(running.id()));
        assert!(
            snapshot
                .iter()
                .any(|task| task.id == finished_id && task.state == TaskState::Succeeded),
            "最近结束的任务也要在快照里，供前端恢复结果"
        );
    }
}