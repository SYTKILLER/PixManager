import { useState } from "react";
import { call, CMD, isAppError } from "../../lib/ipc";
import { useUi, type ScanResult } from "../../stores/ui";
import { Dialog } from "../dialog/Dialog";

const ROWS: ReadonlyArray<{ key: keyof ScanResult; label: string }> = [
  { key: "scanned", label: "扫描文件" },
  { key: "imported", label: "新入库" },
  { key: "relinked", label: "已更新文件位置" },
  { key: "duplicates", label: "已存在，跳过" },
  { key: "unsupported", label: "未识别，跳过" },
  { key: "thumbnails", label: "生成缩略图" },
  { key: "errors", label: "失败" },
];

/**
 * 扫描结束后的汇总。
 *
 * `unsupported` 仍保留一行是为了兼容旧记录：现在文件名里认不出作品 ID 的图片
 * 也会以「本地文件」身份入库，所以这一项恒为 0，不会再显示。
 */
export function ScanResultDialog() {
  const result = useUi((state) => state.scanResult);
  const setScanResult = useUi((state) => state.setScanResult);

  if (!result) return null;
  return <ScanSummary result={result} close={() => setScanResult(null)} />;
}

function ScanSummary({ result, close }: { result: ScanResult; close: () => void }) {
  const [review, setReview] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [page, setPage] = useState(0);
  const bumpLibrary = useUi((state) => state.bumpLibrary);
  const { missing, unverified } = result;
  const canReview = !result.cancelled && missing.length > 0;
  const counts = new Map<number, number>();
  for (const item of missing) counts.set(item.artwork_id, (counts.get(item.artwork_id) ?? 0) + 1);
  const whole = new Set(missing.filter(item => counts.get(item.artwork_id) === item.total).map(item => item.artwork_id));
  const clean = async () => {
    if (busy || error) return;
    setBusy(true);
    try {
      await call<void>(CMD.cleanMissingImages, { entries: missing });
      bumpLibrary();
      close();
    } catch (reason) {
      setError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  };

  if (review && canReview) {
    const perPage = 20;
    const pages = Math.ceil(missing.length / perPage);
    return (
      <Dialog open title="清理缺失记录？" danger busy={busy}
        confirmLabel={busy ? "正在清理…" : "确认清理全部 " + missing.length + " 条"}
        confirmDisabled={Boolean(error)} cancelLabel="返回" onCancel={() => setReview(false)}
        onConfirm={() => void clean()}>
        <p>将移除 {whole.size} 件作品及其收藏夹和标签关联，另有 {counts.size - whole.size} 件作品仅移除缺失页。不会删除磁盘上的原文件。</p>
        <p className="mt-2 text-danger-text">请先确认磁盘已连接、文件没有移到其他目录。清理无法撤销。</p>
        <ul className="mt-3 max-h-[32vh] overflow-y-auto text-micro" key={page}>
          {missing.slice(page * perPage, (page + 1) * perPage).map(item => (
            <li key={item.id} className="break-all border-b border-line py-1.5">
              <span className="mr-2 text-text">{whole.has(item.artwork_id) ? "整件缺失" : "第 " + (item.page + 1) + " 页"}</span>
              {item.path}
            </li>
          ))}
        </ul>
        {pages > 1 && <div className="mt-2 flex justify-between text-micro">
          <button className="quiet-link" disabled={!page || busy} onClick={() => setPage(page - 1)}>上一页</button>
          <span>{page + 1} / {pages}</span>
          <button className="quiet-link" disabled={page + 1 >= pages || busy} onClick={() => setPage(page + 1)}>下一页</button>
        </div>}
        {error && <p className="mt-2 text-danger-text" role="alert">{error}</p>}
      </Dialog>
    );
  }

  return (
    <Dialog
      open
      title={result?.cancelled ? "扫描已取消" : "扫描完成"}
      confirmLabel={canReview ? "查看缺失记录" : "知道了"}
      cancelLabel={canReview ? "暂不处理" : "关闭"}
      onCancel={close}
      onConfirm={canReview ? () => setReview(true) : close}
    >
      {result && (
        <>
          {result.cancelled && (
            <p className="mb-3 text-micro text-text-2">
              任务在完成前被取消，已入库的数据会保留。
            </p>
          )}

          <div className="flex flex-col">
            {ROWS.map(({ key, label }) => (
              <div
                key={key}
                className="flex items-baseline justify-between gap-3 border-b border-line py-1.5 last:border-b-0"
              >
                <span className="text-micro text-text-2">{label}</span>
                <span className="text-body text-text">{String(result[key])}</span>
              </div>
            ))}
          </div>

          {canReview && <p className="mt-3 text-body text-text">
            缺失 {missing.length} 条图片记录，涉及 {whole.size} 件完整作品和 {counts.size - whole.size} 件部分缺页作品。尚未清理。
          </p>}
          {unverified > 0 && <p className="mt-2 text-micro text-text-2">
            {unverified} 条记录无法核实，请检查目录和访问权限。这些记录不会清理。
          </p>}
          {!canReview && !unverified && !result.relinked && result.imported === 0 && result.duplicates > 0 && !result.cancelled && (
            <p className="mt-3 text-micro text-text-2">
              没有新作品——这些图之前已经入库过了。
            </p>
          )}
          {result.unsupported > 0 && (
            <p className="mt-3 text-micro text-text-3">
              未识别的原因是文件名里找不到 7–10 位的 Pixiv 作品 ID。
              这类文件不会入库，可以手动改名后再扫。
            </p>
          )}
        </>
      )}
    </Dialog>
  );
}