import { useState } from "react";
import { FileText, Upload } from "lucide-react";

import { CMD, call, isAppError } from "../../lib/ipc";
import { useUi } from "../../stores/ui";
import type { BatchItemInput, ConfirmBatchReport, ImportLinksPreview } from "../../types/ipc";
import { Button, Switch } from "../ui";
import { Dialog } from "../dialog/Dialog";
import { BatchConfirmDialog, type BatchConfirmCandidate } from "./BatchConfirmDialog";

interface ImportLinksModalProps {
  open: boolean;
  onClose: () => void;
  onEnqueued: () => void;
}

/**
 * 聊天记录 / 文本文档 Pixiv 链接批量导入弹窗。
 * 流程：输入文本或选文件 → Rust 流式提取去重 + 精细本地完整性校验 → 弹出 BatchConfirmDialog → 确认后写入持久化队列。
 */
export function ImportLinksModal({ open, onClose, onEnqueued }: ImportLinksModalProps) {
  const pushToast = useUi((state) => state.pushToast);
  const [text, setText] = useState("");
  const [filePath, setFilePath] = useState<string | null>(null);
  const [includeBareIds, setIncludeBareIds] = useState(false);
  const [parsing, setParsing] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [preview, setPreview] = useState<ImportLinksPreview | null>(null);
  const [candidates, setCandidates] = useState<BatchConfirmCandidate[] | null>(null);

  const pickFile = async () => {
    try {
      const picked = await call<string | null>(CMD.pickFile, {
        title: "选择包含 Pixiv 链接的文本文档或聊天记录",
        extensions: ["txt", "md", "log"],
      });
      if (picked) {
        setFilePath(picked);
      }
    } catch (reason) {
      pushToast({
        title: "选择文件失败",
        detail: isAppError(reason) ? reason.message : String(reason),
        tone: "error",
      });
    }
  };

  const runParse = async () => {
    if (!filePath && !text.trim()) {
      pushToast({ title: "请粘贴文本或选择一个文档", tone: "info" });
      return;
    }
    setParsing(true);
    try {
      const res = await call<ImportLinksPreview>(CMD.importParseLinks, {
        request: {
          text: filePath ? null : text,
          file_path: filePath,
          include_bare_ids: includeBareIds,
        },
      });
      if (res.unique_count === 0) {
        pushToast({
          title: "未识别到有效的 Pixiv 作品链接",
          detail: "支持 artworks/ID、member_illust.php?illust_id=ID、i.pximg.net 直链",
          tone: "info",
        });
        return;
      }
      setPreview(res);
      setCandidates(
        res.items.map((item) => ({
          pixiv_id: item.pixiv_id,
          title: null,
          remote_page_count: item.remote_page_count,
          integrity: item.status,
        })),
      );
    } catch (reason) {
      pushToast({
        title: "解析失败",
        detail: isAppError(reason) ? reason.message : String(reason),
        tone: "error",
      });
    } finally {
      setParsing(false);
    }
  };

  const handleConfirm = async (selected: BatchItemInput[]) => {
    setConfirming(true);
    try {
      const report = await call<ConfirmBatchReport>(CMD.queueConfirmBatch, {
        request: {
          source: "text_import",
          filter_summary: filePath
            ? `文档导入：${filePath}（去重 ${preview?.duplicates_removed ?? 0} 条）`
            : `文本导入（去重 ${preview?.duplicates_removed ?? 0} 条）`,
          items: selected,
        },
      });
      pushToast({
        title: `已加入下载队列 ${report.enqueued} 件`,
        detail: report.skipped_existing > 0 ? `跳过已在队列中的重复项 ${report.skipped_existing} 件` : undefined,
        tone: "info",
      });
      setCandidates(null);
      setPreview(null);
      setText("");
      setFilePath(null);
      onEnqueued();
      onClose();
    } catch (reason) {
      pushToast({
        title: "写入下载队列失败",
        detail: isAppError(reason) ? reason.message : String(reason),
        tone: "error",
      });
    } finally {
      setConfirming(false);
    }
  };

  if (candidates) {
    return (
      <BatchConfirmDialog
        open
        title="确认导入下载"
        sourceLabel={
          filePath
            ? `文档导入（共匹配 ${preview?.raw_matches ?? 0} 次，去重 ${preview?.duplicates_removed ?? 0} 条）`
            : `文本/聊天记录导入（共匹配 ${preview?.raw_matches ?? 0} 次，去重 ${preview?.duplicates_removed ?? 0} 条）`
        }
        filterNotice={
          preview?.library_root_missing
            ? "尚未设置本地图片目录，无法校验本地磁盘完整性。"
            : undefined
        }
        candidates={candidates}
        busy={confirming}
        onCancel={() => {
          setCandidates(null);
          setPreview(null);
        }}
        onConfirm={(selected) => void handleConfirm(selected)}
      />
    );
  }

  return (
    <Dialog
      open={open}
      title="批量导入 Pixiv 链接"
      confirmLabel={parsing ? "解析校验中…" : "解析并检查完整性"}
      busy={parsing}
      confirmDisabled={!filePath && !text.trim()}
      onCancel={onClose}
      onConfirm={() => void runParse()}
    >
      <div className="flex flex-col gap-3">
        <p className="text-micro text-text-2">
          支持直接粘贴 QQ / 微信 / Discord / Telegram 聊天记录，或导入 .txt / .md / .log 文档。系统会自动提取去重并检查本地是否已完整下载。
        </p>

        <div className="flex items-center gap-2">
          <Button icon={<Upload size={14} />} onClick={() => void pickFile()} disabled={parsing}>
            选择文档文件…
          </Button>
          {filePath && (
            <div className="flex min-w-0 flex-1 items-center gap-1.5 rounded bg-surface-2 px-2 py-1 text-micro text-text">
              <FileText size={13} className="shrink-0" />
              <span className="truncate" title={filePath}>{filePath}</span>
              <button
                type="button"
                className="ml-auto shrink-0 text-text-3 hover:text-text"
                onClick={() => setFilePath(null)}
              >
                清除
              </button>
            </div>
          )}
        </div>

        <textarea
          value={text}
          onChange={(e) => setText(e.target.value)}
          disabled={parsing || Boolean(filePath)}
          rows={7}
          placeholder="在此粘贴包含 Pixiv 链接的多行文本或聊天记录…"
          className="w-full rounded border border-line bg-surface-2 p-2.5 text-label text-text outline-none focus:border-accent disabled:opacity-50"
        />

        <div className="flex items-center justify-between gap-2">
          <span className="text-micro text-text-2">同时识别独立行的 7–10 位纯数字 ID（默认关闭，防误判）</span>
          <Switch
            label="同时识别独立行的纯数字 ID"
            checked={includeBareIds}
            onChange={setIncludeBareIds}
          />
        </div>
      </div>
    </Dialog>
  );
}
