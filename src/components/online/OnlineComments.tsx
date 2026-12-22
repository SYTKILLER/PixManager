import { useCallback, useEffect, useRef, useState } from "react";

import { CMD, call, isAppError } from "../../lib/ipc";
import { useOnlineImage } from "../../lib/onlineImage";
import type { OnlineComment, OnlineCommentPage, OnlineSelf } from "../../types/ipc";
import { Dialog } from "../dialog/Dialog";
import { Button } from "../ui";

interface OnlineCommentsProps {
  illustId: number;
}

/** 24px 圆头像：图还没到或没有头像时用名字首字占位，整行不至于空一块 */
function CommentAvatar({ avatar, name }: { avatar: string | null; name: string }) {
  const image = useOnlineImage(avatar);
  return (
    <span className="flex h-6 w-6 shrink-0 items-center justify-center overflow-hidden rounded-full bg-surface-2">
      {image.src ? (
        <img src={image.src} alt="" className="h-full w-full object-cover" />
      ) : (
        <span className="text-micro" style={{ color: "var(--viewer-text-2)" }}>
          {name.trim().slice(0, 1) || "?"}
        </span>
      )}
    </span>
  );
}

/** 评论表情：24px，走现有在线图片缓存；加载失败回退为文字 */
function CommentStamp({ url }: { url: string }) {
  const image = useOnlineImage(url);
  if (image.error) {
    return (
      <span className="text-micro" style={{ color: "var(--viewer-text-2)" }}>
        [表情]
      </span>
    );
  }
  return image.src ? (
    <img src={image.src} alt="表情" className="inline-block h-6 w-6 align-middle" />
  ) : (
    <span className="inline-block h-6 w-6 align-middle rounded bg-surface-2" />
  );
}

function describe(reason: unknown): string {
  return isAppError(reason) ? reason.message : String(reason);
}

interface CommentItemProps {
  comment: OnlineComment;
  selfUserId: number | null;
  /** 0 是顶层评论，1 是回复项（回复项不再往下展开） */
  depth: 0 | 1;
  expanded: boolean;
  onReply: (comment: OnlineComment) => void;
  onToggleReplies?: (comment: OnlineComment) => void;
  onDelete: (comment: OnlineComment) => void;
  /** 删评论后重新拉回复列表用，变化即重载 */
  version: number;
}

/** 单条评论：主列表与回复列表共用，差别只在 `depth` */
function CommentItem({
  comment,
  selfUserId,
  depth,
  expanded,
  onReply,
  onToggleReplies,
  onDelete,
  version,
}: CommentItemProps) {
  const mine = selfUserId !== null && comment.user_id === selfUserId;
  return (
    <div>
      <div className="flex items-center gap-2">
        <CommentAvatar avatar={comment.user_avatar} name={comment.user_name} />
        <p className="min-w-0 flex-1 truncate text-body" style={{ color: "var(--viewer-text)" }}>
          {comment.user_name}
        </p>
        {comment.date && (
          <span className="shrink-0 text-micro text-text-3">{comment.date.slice(0, 10)}</span>
        )}
      </div>
      {comment.comment && (
        <p
          className="mt-1 whitespace-pre-wrap break-words text-body"
          style={{ color: "var(--viewer-text-2)" }}
        >
          {comment.comment}
        </p>
      )}
      {comment.stamp_url && (
        <div className="mt-1">
          <CommentStamp url={comment.stamp_url} />
        </div>
      )}
      <div className="mt-1 flex items-center gap-3 text-micro">
        <button type="button" className="text-text-3" onClick={() => onReply(comment)}>
          回复
        </button>
        {depth === 0 && comment.has_replies && onToggleReplies && (
          <button type="button" className="text-text-3" onClick={() => onToggleReplies(comment)}>
            {expanded ? "收起回复" : "查看回复"}
          </button>
        )}
        {mine && (
          <button type="button" className="text-danger" onClick={() => onDelete(comment)}>
            删除
          </button>
        )}
      </div>
      {depth === 0 && expanded && (
        <div className="mt-2 ml-8">
          <CommentReplies
            commentId={comment.id}
            version={version}
            selfUserId={selfUserId}
            onReply={onReply}
            onDelete={onDelete}
          />
        </div>
      )}
    </div>
  );
}

interface CommentRepliesProps {
  commentId: number;
  version: number;
  selfUserId: number | null;
  onReply: (comment: OnlineComment) => void;
  onDelete: (comment: OnlineComment) => void;
}

/** 某条评论下的回复：首屏 + 加载更多，独立于主列表分页 */
function CommentReplies({
  commentId,
  version,
  selfUserId,
  onReply,
  onDelete,
}: CommentRepliesProps) {
  const [items, setItems] = useState<OnlineComment[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const page = await call<OnlineCommentPage>(CMD.onlineIllustCommentReplies, {
        commentId,
        offset: 0,
      });
      setItems(page.items);
      setNext(page.next);
    } catch (reason: unknown) {
      setError(describe(reason));
      setItems([]);
      setNext(null);
    } finally {
      setLoading(false);
    }
  }, [commentId]);

  useEffect(() => {
    void load();
  }, [load, version]);

  const loadMore = async () => {
    if (loadingMore) return;
    setLoadingMore(true);
    setError(null);
    try {
      const page = await call<OnlineCommentPage>(CMD.onlineIllustCommentReplies, {
        commentId,
        offset: items.length,
      });
      setItems((prev) => [...prev, ...page.items]);
      setNext(page.next);
    } catch (reason: unknown) {
      setError(describe(reason));
    } finally {
      setLoadingMore(false);
    }
  };

  if (loading && items.length === 0) {
    return <p className="text-micro text-text-3">加载回复…</p>;
  }

  return (
    <div className="flex flex-col gap-2">
      {items.length === 0 && !error && <p className="text-micro text-text-3">还没有回复</p>}

      {items.length > 0 && (
        <ul className="flex flex-col gap-2">
          {items.map((item) => (
            <li key={item.id}>
              <CommentItem
                comment={item}
                selfUserId={selfUserId}
                depth={1}
                expanded={false}
                onReply={onReply}
                onDelete={onDelete}
                version={version}
              />
            </li>
          ))}
        </ul>
      )}

      {next && (
        <Button disabled={loadingMore} onClick={() => void loadMore()}>
          {loadingMore ? "加载中…" : "加载更多回复"}
        </Button>
      )}

      {error && (
        <div className="flex items-center gap-2">
          <p className="min-w-0 flex-1 text-micro text-danger">{error}</p>
          <Button onClick={() => void load()}>重试</Button>
        </div>
      )}
    </div>
  );
}

/**
 * 评论面板：列表 + 加载更多 + 发布 + 回复 + 删除自己的评论。
 *
 * 回复只做一层：顶层评论可展开回复列表，回复项不再展开。
 * 发布成功后重拉第一页，新评论就在顶部。
 */
export function OnlineComments({ illustId }: OnlineCommentsProps) {
  const [items, setItems] = useState<OnlineComment[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [retryTarget, setRetryTarget] = useState<"first" | "more">("first");
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const [selfUserId, setSelfUserId] = useState<number | null>(null);
  const [replyTo, setReplyTo] = useState<OnlineComment | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<OnlineComment | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [expanded, setExpanded] = useState<Set<number>>(() => new Set());
  const [repliesVersion, setRepliesVersion] = useState(0);

  const textareaRef = useRef<HTMLTextAreaElement>(null);

  const report = useCallback((reason: unknown) => {
    setError(describe(reason));
  }, []);

  const loadFirstPage = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const page = await call<OnlineCommentPage>(CMD.onlineIllustComments, { illustId, offset: 0 });
      setItems(page.items);
      setNext(page.next);
    } catch (reason: unknown) {
      report(reason);
      setItems([]);
      setNext(null);
      setRetryTarget("first");
    } finally {
      setLoading(false);
    }
  }, [illustId, report]);

  // 当前账号：决定哪条评论显示「删除」
  useEffect(() => {
    let cancelled = false;
    call<OnlineSelf>(CMD.onlineSelf)
      .then((self) => {
        if (!cancelled) setSelfUserId(self.user_id);
      })
      .catch(() => {
        if (!cancelled) setSelfUserId(null);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  // 换作品就是换一套评论：草稿、回复对象、展开状态、列表全部重置，重新拉第一页
  useEffect(() => {
    setDraft("");
    setReplyTo(null);
    setDeleteTarget(null);
    setExpanded(new Set());
    setError(null);
    setItems([]);
    setNext(null);
    setLoading(true);
    void loadFirstPage();
  }, [illustId, loadFirstPage]);

  const loadMore = async () => {
    if (loading || loadingMore) return;
    setLoadingMore(true);
    setError(null);
    try {
      const page = await call<OnlineCommentPage>(CMD.onlineIllustComments, {
        illustId,
        offset: items.length,
      });
      setItems((prev) => [...prev, ...page.items]);
      setNext(page.next);
    } catch (reason: unknown) {
      report(reason);
      setRetryTarget("more");
    } finally {
      setLoadingMore(false);
    }
  };

  const startReply = (comment: OnlineComment) => {
    setReplyTo(comment);
    textareaRef.current?.focus();
  };

  const toggleReplies = (comment: OnlineComment) => {
    setExpanded((prev) => {
      const nextSet = new Set(prev);
      if (nextSet.has(comment.id)) nextSet.delete(comment.id);
      else nextSet.add(comment.id);
      return nextSet;
    });
  };

  const send = async () => {
    const text = draft.trim();
    if (!text || sending) return;
    const parentId = replyTo?.id ?? null;
    setSending(true);
    setError(null);
    try {
      await call(CMD.onlineAddComment, {
        illustId,
        comment: text,
        parentCommentId: parentId,
      });
      setDraft("");
      setReplyTo(null);
      if (parentId !== null) setRepliesVersion((prev) => prev + 1);
      await loadFirstPage();
    } catch (reason: unknown) {
      // 失败保留草稿：别让人重打一遍
      report(reason);
    } finally {
      setSending(false);
    }
  };

  const confirmDelete = async () => {
    const target = deleteTarget;
    if (!target) return;
    setDeleting(true);
    setError(null);
    try {
      await call(CMD.onlineDeleteComment, { commentId: target.id });
      setDeleteTarget(null);
      // 先从本地列表移除，避免缓存/分页导致「删了还在」
      setItems((prev) => prev.filter((comment) => comment.id !== target.id));
      // 已展开的回复列表重载（后端缓存已清）
      setRepliesVersion((prev) => prev + 1);
    } catch (reason: unknown) {
      report(reason);
    } finally {
      setDeleting(false);
    }
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="min-h-0 flex-1 overflow-y-auto px-6 py-3">
        {loading && items.length === 0 && (
          <p className="text-micro" style={{ color: "var(--viewer-text-2)" }}>
            加载中…
          </p>
        )}

        {!loading && items.length === 0 && !error && (
          <p className="text-micro text-text-3">还没有评论</p>
        )}

        {items.length > 0 && (
          <ul className="flex flex-col gap-3">
            {items.map((comment) => (
              <li
                key={comment.id}
                className="border-b pb-3 last:border-b-0"
                style={{ borderColor: "var(--viewer-line)" }}
              >
                <CommentItem
                  comment={comment}
                  selfUserId={selfUserId}
                  depth={0}
                  expanded={expanded.has(comment.id)}
                  onReply={startReply}
                  onToggleReplies={toggleReplies}
                  onDelete={setDeleteTarget}
                  version={repliesVersion}
                />
              </li>
            ))}
          </ul>
        )}

        {next && !loading && (
          <Button className="mt-3 w-full" disabled={loadingMore} onClick={() => void loadMore()}>
            {loadingMore ? "加载中…" : "加载更多"}
          </Button>
        )}

        {error && (
          <div className="mt-3 flex items-center gap-2">
            <p className="min-w-0 flex-1 text-micro text-danger">{error}</p>
            <Button onClick={() => void (retryTarget === "more" ? loadMore() : loadFirstPage())}>
              重试
            </Button>
          </div>
        )}
      </div>

      <div className="shrink-0 border-t p-4" style={{ borderColor: "var(--viewer-line)" }}>
        {replyTo && (
          <div
            className="mb-2 flex items-center gap-2 text-micro"
            style={{ color: "var(--viewer-text-2)" }}
          >
            <span>回复 @{replyTo.user_name}</span>
            <button type="button" onClick={() => setReplyTo(null)} className="text-text-3">
              取消
            </button>
          </div>
        )}
        <textarea
          ref={textareaRef}
          className="box-input resize-none"
          aria-label="评论内容"
          rows={2}
          maxLength={500}
          placeholder={replyTo ? `回复 @${replyTo.user_name}…` : "写下你的评论…"}
          value={draft}
          disabled={sending}
          onChange={(event) => setDraft(event.target.value)}
        />
        <div className="mt-2 flex items-center justify-between gap-2">
          <span className="text-micro text-text-3">{draft.length}/500</span>
          <Button variant="primary" disabled={sending || !draft.trim()} onClick={() => void send()}>
            {sending ? "发送中…" : "发送"}
          </Button>
        </div>
      </div>

      <Dialog
        open={deleteTarget !== null}
        title="删除评论"
        confirmLabel="删除"
        danger
        busy={deleting}
        onCancel={() => setDeleteTarget(null)}
        onConfirm={() => void confirmDelete()}
      >
        <p>删除后无法恢复，确定删除这条评论吗？</p>
      </Dialog>
    </div>
  );
}