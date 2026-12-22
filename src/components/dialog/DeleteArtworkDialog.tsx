import { useState } from "react";

import { CMD, call, isAppError } from "../../lib/ipc";
import type { BatchResult, DeletedResult } from "../../types/ipc";
import { Checkbox } from "../ui";
import { Dialog } from "./Dialog";

interface DeleteArtworkDialogProps {
  artworkIds: number[];
  title?: string;
  onCancel: () => void;
  onDone: () => void;
}

// 每次打开时挂载一个新实例，删除原图的授权只对本次选中的作品有效。
export function DeleteArtworkDialog({ artworkIds, title, onCancel, onDone }: DeleteArtworkDialogProps) {
  const [deleteFiles, setDeleteFiles] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [partial, setPartial] = useState<BatchResult | null>(null);

  const submit = async () => {
    if (busy || !artworkIds.length) return;
    setBusy(true);
    setError(null);
    try {
      if (artworkIds.length === 1) {
        const result = await call<DeletedResult>(CMD.deleteArtwork, { artworkId: artworkIds[0], deleteFiles });
        if (result.files_failed.length) {
          setPartial({ ok: 1, failed: 0, errors: result.files_failed });
          return;
        }
      } else {
        const result = await call<BatchResult>(CMD.batchDeleteArtworks, { artworkIds, deleteFiles });
        if (result.failed || result.errors.length) {
          setPartial(result);
          return;
        }
      }
      onDone();
    } catch (reason: unknown) {
      setDeleteFiles(false);
      setError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  };

  if (partial) {
    // 后端每件未移除的作品记一条错误，其余错误逐个对应删除失败的文件。
    const fileErrors = partial.errors.length - partial.failed;
    const copyDetails = async () => {
      try {
        await navigator.clipboard.writeText(partial.errors.join("\n"));
        onDone();
      } catch {
        setError("复制失败，请手动选择下方的文字。");
      }
    };
    return (
      <Dialog open title="删除时遇到问题" cancelLabel="关闭" confirmLabel="复制详情"
        onCancel={onDone} onConfirm={copyDetails}>
        <p role="alert">
          已移除 {partial.ok} 件作品。{partial.failed > 0 && `${partial.failed} 件作品未移除。`}
          {fileErrors > 0 && `${fileErrors} 个源文件未删除。`}
        </p>
        {error && <p role="alert">{error}</p>}
        <ul className="mt-2 max-h-[35vh] select-text overflow-auto break-all text-label">
          {partial.errors.map((message, index) => <li key={index}>{message}</li>)}
        </ul>
      </Dialog>
    );
  }

  return (
    <Dialog open title={title ? "删除作品" : `删除 ${artworkIds.length} 件作品`} danger busy={busy}
      confirmLabel={deleteFiles ? "移除并删除原图" : "从库中移除"} onCancel={onCancel} onConfirm={submit}>
      <p className="max-h-[20vh] overflow-auto break-all">将从库中移除{title ? `「${title}」` : `选中的 ${artworkIds.length} 件作品`}。</p>
      <div className="mt-3">
        <Checkbox checked={deleteFiles} disabled={busy} onChange={setDeleteFiles} label="同时删除本地源文件" />
      </div>
      {deleteFiles && <p role="alert" className="mt-2 text-danger-text">原图将从硬盘永久删除，无法从回收站恢复。</p>}
      {error && <p role="alert" className="mt-2 max-h-[20vh] overflow-auto break-all text-danger-text">{error}</p>}
    </Dialog>
  );
}
