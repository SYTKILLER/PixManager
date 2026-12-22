import { useState } from "react";

import { CMD, call, isAppError } from "../../lib/ipc";
import { useUi } from "../../stores/ui";
import type { OnlineDetail, OnlineIllust, OnlineUser } from "../../types/ipc";
import { Button } from "../ui";

/** 把详情接口返回的作品转成查看器需要的列表结构（列表字段用首图占位） */
function toIllust(detail: OnlineDetail): OnlineIllust {
  const first = detail.image_urls[0] ?? "";
  return {
    illust_id: detail.illust_id,
    title: detail.title,
    url_square: first,
    url_medium: first,
    url_large: first,
    url_original: detail.original_urls[0] || first,
    width: detail.width ?? 0,
    height: detail.height ?? 0,
    page_count: detail.page_count,
    user_id: detail.author_id,
    user_name: detail.author_name,
    user_avatar: detail.author_avatar,
    create_date: detail.create_date,
    ai_type: detail.ai_type,
    artwork_type: detail.artwork_type,
    is_ugoira: detail.is_ugoira,
    is_r18: detail.is_r18,
    tags: detail.tags.map((tag) => tag.name),
    total_view: detail.total_view,
    total_bookmarks: detail.total_bookmarks,
    is_bookmarked: false,
  };
}

/** 纯数字 ID 校验：正整数，1–12 位 */
function parseId(raw: string): number | null {
  const text = raw.trim();
  if (!/^\d{1,12}$/.test(text)) return null;
  const value = Number(text);
  return Number.isSafeInteger(value) && value > 0 ? value : null;
}

/**
 * 在线搜索页的 ID 直达：作品 ID → 查看器，作者 ID → 作者页。
 * 后端 `online_illust_detail` / `online_user_detail` 已存在，这里只做入口与错误提示。
 */
export function IdLookup({ onOpened }: { onOpened?: () => void }) {
  const openViewer = useUi((state) => state.openOnlineViewer);
  const openAuthor = useUi((state) => state.openOnlineAuthor);
  const setSourceKey = useUi((state) => state.setOnlineSourceKey);

  const [illustId, setIllustId] = useState("");
  const [userId, setUserId] = useState("");
  const [busy, setBusy] = useState<"illust" | "user" | null>(null);
  const [error, setError] = useState<string | null>(null);

  const fail = (reason: unknown) =>
    setError(isAppError(reason) ? reason.message : String(reason));

  const openIllust = async () => {
    const id = parseId(illustId);
    if (id === null) {
      setError("请输入正确的作品 ID（纯数字）");
      return;
    }
    setBusy("illust");
    setError(null);
    try {
      const detail = await call<OnlineDetail>(CMD.onlineIllustDetail, { illustId: id });
      // 直达没有来源列表：清空来源键，查看器的上一个/下一个按钮自然禁用
      setSourceKey("");
      onOpened?.();
      openViewer(toIllust(detail));
    } catch (reason: unknown) {
      fail(reason);
    } finally {
      setBusy(null);
    }
  };

  const openUser = async () => {
    const id = parseId(userId);
    if (id === null) {
      setError("请输入正确的作者 ID（纯数字）");
      return;
    }
    setBusy("user");
    setError(null);
    try {
      const user = await call<OnlineUser>(CMD.onlineUserDetail, { userId: id });
      onOpened?.();
      openAuthor(user.user_id, user.name);
    } catch (reason: unknown) {
      fail(reason);
    } finally {
      setBusy(null);
    }
  };

  const onEnter = (event: React.KeyboardEvent<HTMLInputElement>, run: () => void) => {
    if (event.key === "Enter") {
      event.preventDefault();
      run();
    }
  };

  return (
    <div className="flex flex-col gap-3">
      <p className="text-micro text-text-2">
        ID 直达：知道 Pixiv 作品或作者 ID 时，直接打开，不用关键词搜索。
      </p>
      <div className="flex flex-wrap items-end gap-4">
        <label className="flex flex-col gap-1.5">
          <span className="text-micro text-text-2">作品 ID</span>
          <div className="flex items-center gap-2">
            <input
              className="box-input w-[180px]"
              inputMode="numeric"
              placeholder="例如 12345678"
              value={illustId}
              onChange={(event) => setIllustId(event.currentTarget.value)}
              onKeyDown={(event) => onEnter(event, () => void openIllust())}
              aria-label="作品 ID"
            />
            <Button
              className="shrink-0"
              disabled={busy !== null}
              onClick={() => void openIllust()}
            >
              {busy === "illust" ? "打开中…" : "打开作品"}
            </Button>
          </div>
        </label>

        <label className="flex flex-col gap-1.5">
          <span className="text-micro text-text-2">作者 ID</span>
          <div className="flex items-center gap-2">
            <input
              className="box-input w-[180px]"
              inputMode="numeric"
              placeholder="例如 1234567"
              value={userId}
              onChange={(event) => setUserId(event.currentTarget.value)}
              onKeyDown={(event) => onEnter(event, () => void openUser())}
              aria-label="作者 ID"
            />
            <Button
              className="shrink-0"
              disabled={busy !== null}
              onClick={() => void openUser()}
            >
              {busy === "user" ? "打开中…" : "打开作者"}
            </Button>
          </div>
        </label>
      </div>
      {error && <p className="text-micro text-danger">{error}</p>}
    </div>
  );
}