import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  CheckCircle2,
  Download,
  FolderCog,
  FolderPlus,
  Play,
  RotateCcw,
  ShieldAlert,
  Square,
  Trash2,
} from "lucide-react";

import { Dialog } from "../components/dialog/Dialog";
import { Badge, Button, Checkbox, SectionCard, Select, TriButton } from "../components/ui";
import { CMD, EVENT, call, isAppError } from "../lib/ipc";
import { useUi } from "../stores/ui";
import type {
  FileConflictRecord,
  OrganizeExecutionReport,
  OrganizePlanPreview,
  OrganizeProgress,
  PageBasePreference,
  SamePageConflictPolicy,
  SettingsInput,
  SettingsView,
  SourceDirConfig,
  UndoReport,
} from "../types/ipc";

type PreviewTab = "works" | "conflicts" | "duplicates" | "unrecognized";

const PAGE_BASE_OPTIONS = [
  { value: "unknown", label: "自动判断（有歧义不重编号）" },
  { value: "zero_based", label: "已知 0-based（从 p0 开始）" },
  { value: "one_based", label: "已知 1-based（从 p1 开始）" },
];

const SAME_PAGE_POLICY_OPTIONS = [
  { value: "keep_larger", label: "默认保留像素尺寸更大的图片（同像素按体积）" },
  { value: "keep_both", label: "全部保留并标为冲突（人工逐条确认）" },
];

const CONFLICT_LABEL: Record<string, string> = {
  page_ambiguity: "页码歧义",
  same_page_diff_content: "同页不同内容",
  archive_anomaly: "异常 ZIP",
  mixed_loose_and_zip: "散图与 ZIP 混存",
  naming_collision: "命名冲突",
  source_changed: "预演后源文件变动",
};

const WORK_MODE_LABEL: Record<string, string> = {
  single: "单图",
  multi_folder: "多图文件夹",
  multi_zip: "自动打包 ZIP",
  standalone_zip: "独立 ZIP",
};

const ORGANIZER_CONFIG_KEY = "pixmanager.organizer-config";

interface SavedOrganizerConfig {
  sources: SourceDirConfig[];
  outputDir: string;
  unrecognizedDir: string;
  copyOnly: boolean;
  moveUnrecognized: boolean;
  applyAutoZip: boolean;
  updateIndex: boolean;
  samePagePolicy: SamePageConflictPolicy;
}

function loadSavedConfig(): Partial<SavedOrganizerConfig> {
  try {
    const raw = window.localStorage.getItem(ORGANIZER_CONFIG_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Partial<SavedOrganizerConfig>;
    return parsed && typeof parsed === "object" ? parsed : {};
  } catch {
    return {};
  }
}

const PHASE_LABEL: Record<string, string> = {
  works: "整理作品",
  duplicates: "隔离重复",
  unrecognized: "归集未识别",
  done: "收尾完成",
};

function formatEta(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return "计算中…";
  const s = Math.ceil(seconds);
  if (s < 60) return `约 ${s} 秒`;
  const m = Math.floor(s / 60);
  const rem = s % 60;
  if (m < 60) return `约 ${m} 分 ${rem} 秒`;
  const h = Math.floor(m / 60);
  return `约 ${h} 小时 ${m % 60} 分`;
}

function formatBytes(bytes: number): string {
  if (!bytes) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

/**
 * 本地非结构化图库整理工作台（Stage 7）。
 *
 * 严格遵循三步安全流：
 * 1. 配置源目录、输出目录、未识别目录与模式（默认「复制整合」源目录零修改）；
 * 2. 强制 Dry-Run 预演并展示冲突/歧义/重复/异常 ZIP，可导出完整 CSV；
 * 3. 经确认后按冻结清单执行，支持取消、崩溃恢复与一键撤销移动操作。
 */
export function Organizer() {
  const pushToast = useUi((s) => s.pushToast);
  const bumpLibrary = useUi((s) => s.bumpLibrary);

  const [initial] = useState<Partial<SavedOrganizerConfig>>(() => loadSavedConfig());
  const [sources, setSources] = useState<SourceDirConfig[]>(() =>
    Array.isArray(initial.sources) ? initial.sources : [],
  );
  const [outputDir, setOutputDir] = useState(() => initial.outputDir ?? "");
  const [unrecognizedDir, setUnrecognizedDir] = useState(
    () => initial.unrecognizedDir ?? "E:\\Pictures\\Pixiv\\UnSorted",
  );
  const [copyOnly, setCopyOnly] = useState(() => initial.copyOnly ?? true);
  const [moveUnrecognized, setMoveUnrecognized] = useState(() => initial.moveUnrecognized ?? false);
  const [applyAutoZip, setApplyAutoZip] = useState(() => initial.applyAutoZip ?? true);
  const [updateIndex, setUpdateIndex] = useState(() => initial.updateIndex ?? true);
  const [samePagePolicy, setSamePagePolicy] = useState<SamePageConflictPolicy>(
    () => initial.samePagePolicy ?? "keep_larger",
  );

  // 自动记住上次配置的源目录、页码预设、输出目录与开关，下次打开无需重选
  useEffect(() => {
    try {
      const payload: SavedOrganizerConfig = {
        sources,
        outputDir,
        unrecognizedDir,
        copyOnly,
        moveUnrecognized,
        applyAutoZip,
        updateIndex,
        samePagePolicy,
      };
      window.localStorage.setItem(ORGANIZER_CONFIG_KEY, JSON.stringify(payload));
    } catch {
      // 存储受限时静默忽略
    }
  }, [
    sources,
    outputDir,
    unrecognizedDir,
    copyOnly,
    moveUnrecognized,
    applyAutoZip,
    updateIndex,
    samePagePolicy,
  ]);

  const [busy, setBusy] = useState(false);
  const [executing, setExecuting] = useState(false);
  const [progress, setProgress] = useState<OrganizeProgress | null>(null);
  const [execStartedAt, setExecStartedAt] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [preview, setPreview] = useState<OrganizePlanPreview | null>(null);
  const [previewTab, setPreviewTab] = useState<PreviewTab>("works");
  const [confirmMoveOpen, setConfirmMoveOpen] = useState(false);
  const [report, setReport] = useState<OrganizeExecutionReport | null>(null);
  const [undoBusy, setUndoBusy] = useState(false);
  const [switchingLib, setSwitchingLib] = useState(false);

  const [conflicts, setConflicts] = useState<FileConflictRecord[]>([]);
  const [conflictsLoading, setConflictsLoading] = useState(false);

  const loadConflicts = useCallback(async () => {
    setConflictsLoading(true);
    try {
      const rows = await call<FileConflictRecord[]>(CMD.organizerListConflicts, {
        unresolvedOnly: true,
        limit: 200,
      });
      setConflicts(rows);
    } catch {
      // 数据库尚未初始化时忽略
    } finally {
      setConflictsLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadConflicts();
  }, [loadConflicts]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void listen<OrganizeProgress>(EVENT.organizerProgress, (event) => {
      setProgress(event.payload);
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, []);

  const addSourceDir = async () => {
    try {
      const picked = await call<string | null>(CMD.pickDirectory);
      if (!picked) return;
      if (sources.some((s) => s.path.toLowerCase() === picked.toLowerCase())) {
        pushToast({ tone: "info", title: "该源目录已在列表中" });
        return;
      }
      setSources((prev) => [...prev, { path: picked, page_base: "unknown" }]);
      setPreview(null);
      setError(null);
    } catch (reason) {
      setError(isAppError(reason) ? reason.message : String(reason));
    }
  };

  const pickOutputDir = async () => {
    try {
      const picked = await call<string | null>(CMD.pickDirectory);
      if (picked) {
        setOutputDir(picked);
        setPreview(null);
        setError(null);
      }
    } catch (reason) {
      setError(isAppError(reason) ? reason.message : String(reason));
    }
  };

  const pickUnrecognizedDir = async () => {
    try {
      const picked = await call<string | null>(CMD.pickDirectory);
      if (picked) {
        setUnrecognizedDir(picked);
        setPreview(null);
      }
    } catch (reason) {
      setError(isAppError(reason) ? reason.message : String(reason));
    }
  };

  const runDryRun = async () => {
    if (sources.length === 0) {
      setError("请至少添加一个待整理的源目录。");
      return;
    }
    if (!outputDir.trim()) {
      setError("请先选择整合输出目录。");
      return;
    }
    setBusy(true);
    setError(null);
    setReport(null);
    try {
      const res = await call<OrganizePlanPreview>(CMD.organizerDryRun, {
        request: {
          sources,
          output_dir: outputDir.trim(),
          unrecognized_dir: unrecognizedDir.trim() || null,
          copy_only: copyOnly,
          move_unrecognized: moveUnrecognized,
          apply_auto_zip: applyAutoZip,
          update_index: updateIndex,
          same_page_policy: samePagePolicy,
        },
      });
      setPreview(res);
      setPreviewTab(res.summary.same_page_conflicts + res.summary.ambiguous_works > 0 ? "conflicts" : "works");
      pushToast({
        tone: "info",
        title: "Dry-Run 预演完成",
        detail: `扫描 ${res.summary.total_files_scanned} 个文件，可整合 ${res.summary.total_works} 件作品`,
      });
    } catch (reason) {
      setError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  };

  const exportCsv = async () => {
    if (!preview || !outputDir.trim()) return;
    const path = `${outputDir.replace(/[\\/]+$/, "")}\\organize_plan_${preview.plan_id}.csv`;
    try {
      const saved = await call<string>(CMD.organizerExportPlan, {
        planId: preview.plan_id,
        outputPath: path,
      });
      pushToast({ tone: "info", title: "预演报告已导出", detail: saved });
    } catch (reason) {
      setError(isAppError(reason) ? reason.message : String(reason));
    }
  };

  const executePlan = async () => {
    if (!preview) return;
    setConfirmMoveOpen(false);
    setExecuting(true);
    setProgress(null);
    setExecStartedAt(Date.now());
    setError(null);
    try {
      const res = await call<OrganizeExecutionReport>(CMD.organizerExecute, {
        planId: preview.plan_id,
      });
      setReport(res);
      if (updateIndex && res.works_succeeded > 0) bumpLibrary();
      await loadConflicts();
      pushToast({
        tone: res.works_failed > 0 || res.errors.length > 0 ? "error" : "info",
        title: res.cancelled ? "整理已取消" : "整理执行完成",
        detail: `成功 ${res.works_succeeded} 件 · 失败 ${res.works_failed} 件 · 文件 ${res.files_transferred} 个`,
      });
    } catch (reason) {
      setError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setExecuting(false);
    }
  };

  const cancelExecution = async () => {
    try {
      await call<boolean>(CMD.organizerCancel);
      pushToast({ tone: "info", title: "已发送取消请求", detail: "将在当前作品完成后安全停止" });
    } catch (reason) {
      setError(isAppError(reason) ? reason.message : String(reason));
    }
  };

  const undoLastJob = async () => {
    if (!report || report.copy_only) return;
    setUndoBusy(true);
    setError(null);
    try {
      const res = await call<UndoReport>(CMD.organizerUndoJob, { jobId: report.job_id });
      bumpLibrary();
      pushToast({
        tone: res.errors.length > 0 ? "error" : "info",
        title: "撤销完成",
        detail: `已还原 ${res.restored} 个文件 · 跳过 ${res.skipped} 个`,
      });
    } catch (reason) {
      setError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setUndoBusy(false);
    }
  };

  const switchMainLibrary = async () => {
    if (!outputDir.trim()) return;
    setSwitchingLib(true);
    setError(null);
    try {
      const view = await call<SettingsView>(CMD.getSettings);
      const input: SettingsInput = {
        image_source_dir: outputDir.trim(),
        mode: view.mode,
        proxy: view.proxy ?? "",
        image_mirror: view.image_mirror ?? "",
        sync_delay_ms: view.sync_delay_ms,
        image_concurrency: view.image_concurrency,
        online_preview_quality: view.online_preview_quality,
        online_detail_quality: view.online_detail_quality,
        online_concurrency: view.online_concurrency,
        online_cache_mb: view.online_cache_mb,
        online_api_delay_ms: view.online_api_delay_ms,
        check_update_on_start: view.check_update_on_start,
        ugoira_webm: view.ugoira_webm,
        ffmpeg_dir: view.ffmpeg_dir ?? "",
        online_auto_download_on_bookmark: view.online_auto_download_on_bookmark,
      };
      await call(CMD.saveSettings, { input });
      bumpLibrary();
      pushToast({ tone: "info", title: "已切换主图库目录", detail: outputDir.trim() });
    } catch (reason) {
      setError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setSwitchingLib(false);
    }
  };

  const resolveConflict = async (id: number) => {
    try {
      await call(CMD.organizerResolveConflict, {
        conflictId: id,
        resolution: "manual_acknowledged",
      });
      setConflicts((prev) => prev.filter((c) => c.id !== id));
    } catch (reason) {
      setError(isAppError(reason) ? reason.message : String(reason));
    }
  };

  const summary = preview?.summary;

  return (
    <main className="flex-1 overflow-y-auto px-6 py-5">
      <div className="mx-auto flex max-w-5xl flex-col gap-5">
        <header className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <h1 className="flex items-center gap-2 text-lg font-semibold text-text">
              <FolderCog size={20} className="text-accent" />
              本地图库整理工作台
            </h1>
            <p className="mt-1 text-label text-text-2">
              将散落的多来源图片安全整合至统一目录。所有操作均须先执行 Dry-Run 预演；歧义页码、同页冲突与异常 ZIP 一律保留现场。
            </p>
          </div>
          {copyOnly ? (
            <Badge tone="local">当前：复制模式（源目录零修改）</Badge>
          ) : (
            <Badge tone="deleted">当前：移动模式（原文件进恢复区）</Badge>
          )}
        </header>

        {error && (
          <div className="flex items-start gap-2 rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-micro text-danger">
            <AlertTriangle size={15} className="mt-0.5 shrink-0" />
            <span className="break-all">{error}</span>
          </div>
        )}

        {/* Step 1: 源目录与输出配置 */}
        <SectionCard
          title="1. 选择源目录与整合规则"
          description="禁止输出目录与源目录重叠；扫描时自动跳过恢复区、重复隔离区及临时目录，且不跟随符号链接。"
        >
          <div className="flex flex-col gap-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-label font-medium text-text">待整理源目录（可添加多个）</span>
              <Button icon={<FolderPlus size={14} />} onClick={() => void addSourceDir()} disabled={busy || executing}>
                添加源目录
              </Button>
            </div>

            {sources.length === 0 ? (
              <div className="rounded-lg border border-dashed border-line px-4 py-4 text-center text-label text-text-3">
                尚未添加源目录。点击右上角添加，例如 Pixeval、Main、Documented 等历史目录。
              </div>
            ) : (
              <div className="flex flex-col gap-2">
                {sources.map((src, idx) => (
                  <div
                    key={src.path}
                    className="flex flex-wrap items-center gap-2 rounded-lg border border-line bg-surface-2/40 px-3 py-2"
                  >
                    <span className="min-w-0 flex-1 truncate font-mono text-micro text-text" title={src.path}>
                      {src.path}
                    </span>
                    <div className="w-56 shrink-0">
                      <Select
                        ariaLabel="源目录页码基数偏好"
                        value={src.page_base}
                        options={PAGE_BASE_OPTIONS}
                        onChange={(value) => {
                          setSources((prev) =>
                            prev.map((item, i) =>
                              i === idx ? { ...item, page_base: value as PageBasePreference } : item,
                            ),
                          );
                          setPreview(null);
                        }}
                      />
                    </div>
                    <Button
                      variant="danger"
                      icon={<Trash2 size={13} />}
                      disabled={busy || executing}
                      onClick={() => {
                        setSources((prev) => prev.filter((_, i) => i !== idx));
                        setPreview(null);
                      }}
                    >
                      移除
                    </Button>
                  </div>
                ))}
              </div>
            )}

            <div className="grid gap-3 pt-2 md:grid-cols-2">
              <div className="flex flex-col gap-1.5">
                <label className="text-label font-medium text-text">整合输出目录（必填，须独立于源目录）</label>
                <div className="flex gap-2">
                  <input
                    className="field-input flex-1 font-mono text-micro"
                    value={outputDir}
                    placeholder="例如 E:\Pictures\Pixiv\Library"
                    onChange={(e) => {
                      setOutputDir(e.target.value);
                      setPreview(null);
                    }}
                  />
                  <Button onClick={() => void pickOutputDir()} disabled={busy || executing}>
                    选择…
                  </Button>
                </div>
              </div>
              <div className="flex flex-col gap-1.5">
                <label className="text-label font-medium text-text">未识别文件归集目录（无 Pixiv ID）</label>
                <div className="flex gap-2">
                  <input
                    className="field-input flex-1 font-mono text-micro"
                    value={unrecognizedDir}
                    placeholder="E:\Pictures\Pixiv\UnSorted"
                    onChange={(e) => {
                      setUnrecognizedDir(e.target.value);
                      setPreview(null);
                    }}
                  />
                  <Button onClick={() => void pickUnrecognizedDir()} disabled={busy || executing}>
                    选择…
                  </Button>
                </div>
              </div>
            </div>

            <div className="flex flex-wrap gap-3 pt-2">
              <TriButton
                active={copyOnly}
                onClick={() => {
                  setCopyOnly(true);
                  setPreview(null);
                }}
              >
                复制整合（推荐 · 源目录零修改）
              </TriButton>
              <TriButton
                active={!copyOnly}
                onClick={() => {
                  setCopyOnly(false);
                  setPreview(null);
                }}
              >
                移动整合（原文件进入恢复区）
              </TriButton>
            </div>

            <div className="flex flex-col gap-1.5 pt-1">
              <label className="text-label font-medium text-text">同作品同页存在多个不同版本时</label>
              <div className="max-w-md">
                <Select
                  ariaLabel="同页冲突处理策略"
                  value={samePagePolicy}
                  options={SAME_PAGE_POLICY_OPTIONS}
                  onChange={(value) => {
                    setSamePagePolicy(value as SamePageConflictPolicy);
                    setPreview(null);
                  }}
                />
              </div>
              <span className="text-micro text-text-3">
                较小版本不会直接删除：复制模式下保留在原位不触碰，移动模式下隔离至 _Duplicates_Trash（可撤销）。
              </span>
            </div>

            <div className="flex flex-col gap-2 pt-1 text-label text-text-2">
              <Checkbox
                checked={applyAutoZip}
                onChange={(v) => {
                  setApplyAutoZip(v);
                  setPreview(null);
                }}
                label="对多图作品应用当前「页数 ≥ N 自动打包为 ZIP」存储规则"
              />
              <Checkbox
                checked={moveUnrecognized}
                disabled={copyOnly}
                onChange={(v) => {
                  setMoveUnrecognized(v);
                  setPreview(null);
                }}
                label="移动模式下将无 ID 的未识别文件归集至未识别目录（保留「来源名/相对路径」；复制模式强制关闭）"
              />
              <Checkbox
                checked={updateIndex}
                onChange={(v) => {
                  setUpdateIndex(v);
                  setPreview(null);
                }}
                label="整理完成后同步写入本地 SQLite 索引（保留已有标题、收藏与标签）"
              />
            </div>

            <div className="flex flex-wrap items-center gap-2 pt-2">
              <Button variant="primary" onClick={() => void runDryRun()} disabled={busy || executing}>
                {busy ? "正在扫描并生成预演…" : "执行预演 (Dry-Run)"}
              </Button>
              <span className="text-micro text-text-3">预演阶段不会创建、修改或移动任何文件。</span>
            </div>

            {busy && (
              <div className="rounded-lg border border-accent/40 bg-accent/10 px-3 py-2 text-micro text-text">
                正在遍历所选目录、校验 ZIP 与比对重名文件，大目录首次预演可能需要数秒至数十秒，请稍候…
              </div>
            )}
          </div>
        </SectionCard>

        {/* Step 2: Dry-Run 预演结果 */}
        {preview && summary && (
          <SectionCard
            title={`2. 预演结果（${preview.plan_id}）`}
            description="执行阶段只按本次冻结的预演清单操作，并在执行前逐个核对文件大小与修改时间未发生变化。"
          >
            <div className="flex flex-col gap-4">
              <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-4 lg:grid-cols-6">
                {[
                  ["扫描文件", summary.total_files_scanned],
                  ["可整合作品", summary.total_works],
                  ["单图", summary.single_works],
                  ["多图文件夹", summary.multi_folder_works],
                  ["自动打包 ZIP", summary.multi_zip_works],
                  ["独立 ZIP", summary.standalone_zip_works],
                  ["精确重复", summary.exact_duplicates],
                  ["同页冲突", summary.same_page_conflicts],
                  ["页码歧义", summary.ambiguous_works],
                  ["异常 ZIP", summary.anomaly_zips],
                  ["未识别文件", summary.unrecognized_files],
                  ["预计写入", formatBytes(summary.estimated_output_bytes)],
                ].map(([label, val]) => (
                  <div key={String(label)} className="rounded-lg border border-line bg-surface-2/40 px-3 py-2">
                    <div className="text-micro text-text-3">{label}</div>
                    <div className="mt-0.5 text-body font-semibold tabular-nums text-text">{val}</div>
                  </div>
                ))}
              </div>

              {preview.warnings.length > 0 && (
                <div className="rounded-lg border border-warning/40 bg-warning/10 px-3 py-2 text-micro text-text">
                  {preview.warnings.map((w, i) => (
                    <div key={i}>• {w}</div>
                  ))}
                </div>
              )}

              <div className="flex flex-wrap items-center gap-2">
                <TriButton active={previewTab === "works"} onClick={() => setPreviewTab("works")}>
                  待整理作品 ({summary.total_works})
                </TriButton>
                <TriButton active={previewTab === "conflicts"} onClick={() => setPreviewTab("conflicts")}>
                  冲突与歧义 ({summary.same_page_conflicts + summary.ambiguous_works + summary.anomaly_zips + summary.mixed_archive_conflicts})
                </TriButton>
                <TriButton active={previewTab === "duplicates"} onClick={() => setPreviewTab("duplicates")}>
                  精确重复 ({summary.exact_duplicates})
                </TriButton>
                <TriButton active={previewTab === "unrecognized"} onClick={() => setPreviewTab("unrecognized")}>
                  未识别 ({summary.unrecognized_files})
                </TriButton>
                <div className="ml-auto">
                  <Button icon={<Download size={14} />} onClick={() => void exportCsv()}>
                    导出完整 CSV
                  </Button>
                </div>
              </div>

              <div className="max-h-72 overflow-y-auto rounded-lg border border-line text-micro">
                {previewTab === "works" && (
                  <table className="w-full text-left">
                    <thead className="sticky top-0 bg-surface-2 text-text-2">
                      <tr>
                        <th className="px-3 py-2">Pixiv ID</th>
                        <th className="px-3 py-2">形态</th>
                        <th className="px-3 py-2">页数</th>
                        <th className="px-3 py-2">页码判定</th>
                        <th className="px-3 py-2">目标路径</th>
                      </tr>
                    </thead>
                    <tbody>
                      {preview.sample_works.map((w) => (
                        <tr key={w.pixiv_id} className="border-t border-line/60">
                          <td className="px-3 py-1.5 font-mono">{w.pixiv_id}</td>
                          <td className="px-3 py-1.5">{WORK_MODE_LABEL[w.mode] ?? w.mode}</td>
                          <td className="px-3 py-1.5 tabular-nums">{w.page_count}</td>
                          <td className="px-3 py-1.5 text-text-2">{w.page_base_note}</td>
                          <td className="max-w-xs truncate px-3 py-1.5 font-mono text-text-2" title={w.target_path}>
                            {w.target_path}
                          </td>
                        </tr>
                      ))}
                      {preview.works_truncated && (
                        <tr className="border-t border-line">
                          <td colSpan={5} className="px-3 py-2 text-center text-text-3">
                            仅预览前 {preview.sample_works.length} 项，请导出 CSV 查看完整清单
                          </td>
                        </tr>
                      )}
                    </tbody>
                  </table>
                )}

                {previewTab === "conflicts" && (
                  <div className="divide-y divide-line/60">
                    {preview.sample_conflicts.length === 0 ? (
                      <div className="px-4 py-6 text-center text-text-3">未检测到页码歧义、同页冲突或异常 ZIP</div>
                    ) : (
                      preview.sample_conflicts.map((c, idx) => (
                        <div key={idx} className="px-3 py-2">
                          <div className="flex flex-wrap items-center gap-2">
                            <Badge tone="deleted">{CONFLICT_LABEL[c.conflict_type] ?? c.conflict_type}</Badge>
                            {c.pixiv_id && <span className="font-mono text-text">ID {c.pixiv_id}</span>}
                            {c.page !== null && <span className="text-text-2">p{c.page}</span>}
                          </div>
                          <div className="mt-1 text-text-2">{c.detail}</div>
                          <div className="mt-1 break-all font-mono text-text-3">{c.paths.join("  |  ")}</div>
                        </div>
                      ))
                    )}
                  </div>
                )}

                {previewTab === "duplicates" && (
                  <div className="divide-y divide-line/60">
                    {preview.sample_duplicates.length === 0 ? (
                      <div className="px-4 py-6 text-center text-text-3">未检测到精确 SHA256 重复文件</div>
                    ) : (
                      preview.sample_duplicates.map((d, idx) => (
                        <div key={idx} className="px-3 py-2">
                          <div className="flex items-center gap-2">
                            <span className="font-mono">ID {d.pixiv_id} p{d.page}</span>
                            <Badge tone="local">{d.action === "skip" ? "复制模式跳过" : "移入重复隔离区"}</Badge>
                            <span className="font-mono text-text-3">{d.sha256.slice(0, 12)}</span>
                          </div>
                          <div className="mt-1 truncate font-mono text-text-2" title={d.kept_path}>保留：{d.kept_path}</div>
                          <div className="truncate font-mono text-text-3" title={d.duplicate_path}>重复：{d.duplicate_path}</div>
                        </div>
                      ))
                    )}
                  </div>
                )}

                {previewTab === "unrecognized" && (
                  <div className="divide-y divide-line/60">
                    {preview.sample_unrecognized.length === 0 ? (
                      <div className="px-4 py-6 text-center text-text-3">未发现无 Pixiv ID 的文件</div>
                    ) : (
                      preview.sample_unrecognized.map((u, idx) => (
                        <div key={idx} className="px-3 py-2">
                          <div className="font-mono text-text">{u.source_name} / {u.relative_path}</div>
                          <div className="text-text-3">{u.dst ? `将移至：${u.dst}` : "保留原位，不移动"}</div>
                        </div>
                      ))
                    )}
                  </div>
                )}
              </div>

              {executing && (() => {
                const doneFiles = progress?.files_transferred ?? 0;
                const totalFiles = progress?.total_files ?? summary.planned_transfers;
                const doneWorks = progress?.done_works ?? 0;
                const totalWorks = progress?.total_works ?? summary.total_works;
                const pct = totalFiles > 0
                  ? Math.min(100, Math.round((doneFiles / totalFiles) * 100))
                  : totalWorks > 0
                    ? Math.min(100, Math.round((doneWorks / totalWorks) * 100))
                    : 0;
                const elapsedSec = execStartedAt ? (Date.now() - execStartedAt) / 1000 : 0;
                const rate = elapsedSec >= 1 && doneFiles > 0 ? doneFiles / elapsedSec : 0;
                const remaining = rate > 0 && totalFiles > doneFiles ? (totalFiles - doneFiles) / rate : 0;
                return (
                  <div className="rounded-lg border border-accent/40 bg-accent/10 px-4 py-3">
                    <div className="flex flex-wrap items-center justify-between gap-2 text-label">
                      <span className="font-medium text-text">
                        {PHASE_LABEL[progress?.phase ?? "works"] ?? "正在执行"} · {pct}%
                      </span>
                      <span className="tabular-nums text-text-2">
                        作品 {doneWorks} / {totalWorks} · 文件 {doneFiles} / {totalFiles}
                      </span>
                    </div>
                    <div className="my-2 h-2 w-full overflow-hidden rounded-full bg-surface-2">
                      <div
                        className="h-full rounded-full bg-accent transition-all duration-150"
                        style={{ width: `${pct}%` }}
                      />
                    </div>
                    <div className="flex flex-wrap items-center justify-between gap-2 text-micro text-text-3">
                      <span>
                        {progress?.current_pixiv_id
                          ? `当前作品 ID：${progress.current_pixiv_id}`
                          : "正在处理…"}
                      </span>
                      <span className="tabular-nums">
                        {rate > 0 ? `${rate.toFixed(1)} 文件/秒 · 剩余 ${formatEta(remaining)}` : "正在测算速率…"}
                      </span>
                    </div>
                  </div>
                );
              })()}

              <div className="flex flex-wrap items-center gap-2 pt-1">
                {!executing ? (
                  <Button
                    variant="primary"
                    icon={<Play size={14} />}
                    disabled={summary.total_works === 0 && !(summary.move_unrecognized && summary.unrecognized_files > 0)}
                    onClick={() => {
                      if (copyOnly) void executePlan();
                      else setConfirmMoveOpen(true);
                    }}
                  >
                    {copyOnly ? "确认开始复制整合" : "确认开始移动整合…"}
                  </Button>
                ) : (
                  <Button variant="danger" icon={<Square size={14} />} onClick={() => void cancelExecution()}>
                    请求停止执行
                  </Button>
                )}
                <Button disabled={executing} onClick={() => setPreview(null)}>
                  清空预演
                </Button>
              </div>
            </div>
          </SectionCard>
        )}

        {/* Step 3: 执行报告与撤销 */}
        {report && (
          <SectionCard title={`3. 执行结果（${report.job_id}）`}>
            <div className="flex flex-col gap-3">
              <div className="flex flex-wrap items-center gap-2 text-body text-text">
                <CheckCircle2 size={18} className="text-accent" />
                <span>
                  {report.cancelled ? "任务已取消：" : "整理已完成："}
                  成功 <b>{report.works_succeeded}</b> 件 · 失败 <b>{report.works_failed}</b> 件 · 传输文件 <b>{report.files_transferred}</b> 个 · 打包 ZIP <b>{report.zips_packed}</b> 个
                </span>
              </div>
              <div className="text-label text-text-2">
                精确重复处理：隔离 {report.duplicates_trashed} 个 / 跳过 {report.duplicates_skipped} 个 · 未识别移动 {report.unrecognized_moved} 个 · 登记冲突 {report.conflicts_recorded} 条 · 源文件变动跳过 {report.source_changed_skipped} 次
              </div>
              {report.errors.length > 0 && (
                <div className="max-h-32 overflow-y-auto rounded-lg border border-danger/30 bg-danger/10 px-3 py-2 text-micro text-danger">
                  {report.errors.map((e, i) => (
                    <div key={i}>• {e}</div>
                  ))}
                </div>
              )}
              <div className="flex flex-wrap items-center gap-2 pt-1">
                {!report.copy_only && (
                  <Button icon={<RotateCcw size={14} />} disabled={undoBusy} onClick={() => void undoLastJob()}>
                    {undoBusy ? "正在撤销还原…" : "撤销本次移动（从恢复区还原）"}
                  </Button>
                )}
                <Button disabled={switchingLib || !outputDir.trim()} onClick={() => void switchMainLibrary()}>
                  {switchingLib ? "切换中…" : "将输出目录设为当前主图库"}
                </Button>
              </div>
            </div>
          </SectionCard>
        )}

        {/* 持久化冲突审查清单 */}
        <SectionCard
          title={`待人工确认冲突清单（${conflicts.length}）`}
          description="所有页码歧义、同页不同内容、异常 ZIP 与命名冲突均保存在本地数据库中，绝不会被自动丢弃。"
        >
          <div className="flex flex-col gap-2">
            <div className="flex justify-end">
              <Button disabled={conflictsLoading} onClick={() => void loadConflicts()}>
                刷新清单
              </Button>
            </div>
            {conflicts.length === 0 ? (
              <div className="rounded-lg border border-line px-4 py-4 text-center text-label text-text-3">
                暂无待处理冲突记录。
              </div>
            ) : (
              <div className="max-h-72 divide-y divide-line overflow-y-auto rounded-lg border border-line text-micro">
                {conflicts.map((c) => (
                  <div key={c.id} className="flex flex-wrap items-start justify-between gap-2 px-3 py-2">
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <ShieldAlert size={13} className="text-warning" />
                        <Badge tone="deleted">{CONFLICT_LABEL[c.conflict_type] ?? c.conflict_type}</Badge>
                        {c.pixiv_id && <span className="font-mono">ID {c.pixiv_id}</span>}
                        {c.page !== null && <span className="text-text-2">p{c.page}</span>}
                      </div>
                      {c.detail && <div className="mt-1 text-text-2">{c.detail}</div>}
                      <div className="mt-0.5 break-all font-mono text-text-3">{c.paths.join("  |  ")}</div>
                    </div>
                    <Button onClick={() => void resolveConflict(c.id)}>标记已处理</Button>
                  </div>
                ))}
              </div>
            )}
          </div>
        </SectionCard>
      </div>

      <Dialog
        open={confirmMoveOpen}
        title="确认执行移动整合"
        confirmLabel="确认移动"
        onCancel={() => setConfirmMoveOpen(false)}
        onConfirm={() => void executePlan()}
      >
        <p className="text-body text-text-2">
          你即将对源目录执行「移动整合」。所有迁出的原文件会先校验并备份至输出目录下的{" "}
          <code className="font-mono text-text">.pixmanager_recovery</code> 恢复区（不会直接硬删除），完成后可在页面上撤销本次移动。
          建议首次运行先使用「复制整合」核对结果。
        </p>
      </Dialog>
    </main>
  );
}
