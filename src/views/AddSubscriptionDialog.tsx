import { useRef, useState } from "react";
import { Loader2 } from "lucide-react";

import { PixivAvatar } from "../components/common/PixivAvatar";
import { Dialog } from "../components/dialog/Dialog";
import { Button } from "../components/ui";
import { CMD, call, isAppError } from "../lib/ipc";
import type { BookmarkSub, SubPreview } from "../types/ipc";

function parseUserId(input: string): number | null {
  const text = input.trim();
  const digits = /^\d+$/.test(text) ? text :
    /^(?:https?:\/\/)?(?:www\.)?pixiv\.net\/(?:[a-z]{2}(?:-[a-z]{2})?\/)?users\/(\d+)(?:[/?#]\S*)?$/i.exec(text)?.[1];
  const id = Number(digits);
  return Number.isSafeInteger(id) && id > 0 ? id : null;
}

interface Props {
  rows: BookmarkSub[];
  onClose: () => void;
  onAdded: () => void;
  onLocate: (id: number) => void;
}

export function AddSubscriptionDialog({ rows, onClose, onAdded, onLocate }: Props) {
  const [input, setInput] = useState("");
  const [preview, setPreview] = useState<SubPreview | null>(null);
  const [querying, setQuerying] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const request = useRef(0);
  const id = parseUserId(input);
  const existing = rows.find((row) => row.pixiv_user_id === id);
  const name = (existing ? existing.name : preview?.name)?.trim();
  const unverified = preview && !existing && !name;
  const invalid = input.trim() !== "" && id === null;

  function change(value: string) {
    request.current++;
    setInput(value);
    setPreview(null);
    setQuerying(false);
    setError("");
  }

  async function lookup() {
    if (!id || existing || querying || saving) return;
    const ticket = ++request.current;
    setQuerying(true);
    setPreview(null);
    setError("");
    try {
      const data = await call<SubPreview>(CMD.previewBookmarkSub, { pixivUserId: id });
      if (ticket !== request.current) return;
      if (data.pixiv_user_id === id) setPreview(data);
      else setError("返回的用户 ID 不匹配，请重新查询。");
    } catch (reason) {
      if (ticket !== request.current) return;
      setError(isAppError(reason) && reason.code === "NOT_FOUND"
        ? "未找到该 Pixiv 用户，请核对用户 ID。"
        : "查询失败，请稍后重试。");
    } finally {
      if (ticket === request.current) setQuerying(false);
    }
  }

  async function confirm() {
    if (!id || saving) return;
    if (existing) return onLocate(id);
    if (!preview || preview.pixiv_user_id !== id || querying) return;
    setSaving(true);
    setError("");
    try {
      await call<BookmarkSub>(CMD.addBookmarkSub, { pixivUserId: id, checkNow: false });
      onAdded();
    } catch (reason) {
      setSaving(false);
      setError(isAppError(reason) ? reason.message : "订阅失败，请重试。");
    }
  }

  return (
    <Dialog open title="订阅收藏" busy={saving}
      confirmLabel={saving ? "正在添加…" : existing ? "查看已有订阅" : unverified ? "仍按 ID 添加" : "订阅"}
      confirmDisabled={!existing && !preview}
      onCancel={onClose} onConfirm={confirm}>
      <div className="flex items-center gap-2">
        <input className="box-input min-w-0 flex-1" aria-label="Pixiv 用户 ID 或主页链接"
          placeholder="Pixiv 用户 ID 或主页链接" value={input} disabled={saving}
          aria-invalid={invalid} aria-describedby="sub-preview"
          onChange={(event) => change(event.currentTarget.value)}
          onKeyDown={(event) => {
            if (event.key !== "Enter" || event.nativeEvent.isComposing || event.keyCode === 229) return;
            event.preventDefault();
            if (event.repeat || querying || saving) return;
            if (existing || (preview && !unverified)) void confirm();
            else void lookup();
          }}
        />
        <Button className="shrink-0" disabled={!id || !!existing || querying || saving}
          icon={querying ? <Loader2 size={14} className="animate-spin" /> : undefined}
          onClick={lookup}>{querying ? "查询中…" : "查询"}</Button>
      </div>
      <div id="sub-preview" aria-live="polite" className="mt-3 text-label">
        {existing || preview ? (
          <div className="flex items-center gap-3 rounded-card border border-line bg-surface-2 p-3">
            <PixivAvatar path={existing?.avatar_path} userId={unverified ? null : id} />
            <div className="min-w-0">
              <p className="truncate-1 text-body font-medium text-text" title={name}>
                {name || (existing ? "已订阅用户" : "用户身份未核实")}
              </p>
              <p className="tabular-nums">UID {id}
                {existing ? " · 已订阅" : name && preview?.total_bookmarks != null
                  ? " · 收藏 " + preview.total_bookmarks + " 件" : null}
              </p>
            </div>
          </div>
        ) : invalid ? (
          <p className="text-danger">请输入正整数 ID 或 Pixiv 用户主页、收藏页链接。</p>
        ) : !error && (
          <p>{querying ? "正在查询用户信息…" : "输入用户 ID 或粘贴链接，按 Enter 查询。"}</p>
        )}
        {unverified && <p className="mt-2">请检查网络或登录状态。确认 ID 无误后，仍可按 ID 添加。</p>}
        {error && <p className="mt-2 text-danger">{error}</p>}
      </div>
    </Dialog>
  );
}
