import { useState, type ReactNode } from "react";
import { Archive, ChevronDown, ChevronUp, Copy, FolderOpen, Link, PackageOpen, Star, Trash2 } from "lucide-react";

import { CMD, call, isAppError } from "../../lib/ipc";
import { useUi } from "../../stores/ui";
import type { ArtworkDetail, FavoriteRef } from "../../types/ipc";
import { Button, IconButton } from "../ui";
import { ActionMenu } from "../ui/ActionMenu";
import { AuthorRow, BadgeRow, DescBlock, SectionTitle, SkeletonInfo, TagList } from "./info";

interface ViewerInfoProps {
  detail: ArtworkDetail | null;
  onFavorite: () => void;
  onDelete: () => void;
  onOpenTag: (name: string) => void;
  onOpenFavorite: (favorite: FavoriteRef) => void;
  /** 点击作者名跳到作者页 */
  onOpenAuthor: (authorId: number, name: string) => void;
  /** 打包/解包完成后通知查看器刷新详情 */
  onArchiveChanged?: () => void;
}

function formatDate(raw: string | null): string {
  if (!raw) return "—";
  return raw.replace("T", " ").slice(0, 10);
}

/** 完整时间戳：只作为列表项的 title，不占版面 */
function formatDateTime(raw: string | null): string | undefined {
  if (!raw) return undefined;
  return raw.replace("T", " ").slice(0, 19);
}

function MetaRow({
  label,
  value,
  title,
}: {
  label: string;
  value: string;
  title?: string;
}) {
  return (
    <div className="flex items-baseline justify-between gap-3 py-0.5">
      <span className="shrink-0 text-label" style={{ color: "var(--viewer-text-2)" }}>
        {label}
      </span>
      <span
        className="truncate-1 text-right text-label tabular-nums"
        style={{ color: "var(--viewer-text)" }}
        title={title}
      >
        {value}
      </span>
    </div>
  );
}

/** 本地收藏夹按钮：标签已交给 TagList，这里只保留收藏夹用的 chip */
function Chip({
  children,
  onClick,
  title,
}: {
  children: ReactNode;
  onClick: () => void;
  title?: string;
}) {
  return (
    <button type="button" className="viewer-chip" onClick={onClick} title={title}>
      {children}
    </button>
  );
}

/** 查看器检视栏：320px，可滚动，底部操作固定（`06-界面规格.md` §8）。 */
export function ViewerInfo({
  detail,
  onFavorite,
  onDelete,
  onOpenTag,
  onOpenFavorite,
  onOpenAuthor,
  onArchiveChanged,
}: ViewerInfoProps) {
  const [moreOpen, setMoreOpen] = useState(false);
  const [archiveBusy, setArchiveBusy] = useState(false);

  if (!detail) return <SkeletonInfo />;

  const title = detail.title ?? `Pixiv ${detail.pixiv_id}`;
  const authorName = detail.author_name ?? "未知作者";
  const isFaved = detail.favorites.length > 0;
  const isZip = detail.storage_mode === "zip";
  const canPack = !isZip && detail.images.length >= 2;
  const sourcePath = isZip
    ? (detail.local_path ?? null)
    : (detail.images[0]?.path ?? detail.local_path ?? null);
  const pixivUrl =
    detail.pixiv_id > 0 ? `https://www.pixiv.net/artworks/${detail.pixiv_id}` : "";

  const toggleArchive = async () => {
    if (archiveBusy) return;
    setArchiveBusy(true);
    try {
      await call(isZip ? CMD.archiveUnpackArtwork : CMD.archivePackArtwork, {
        artworkId: detail.id,
      });
      useUi.getState().pushToast({
        title: isZip ? "已解压为文件夹" : "已打包为 ZIP",
        detail: isZip ? "原压缩包已移至恢复区，可直接逐页浏览" : "原散图已移至恢复区",
        tone: "info",
      });
      onArchiveChanged?.();
    } catch (reason) {
      useUi.getState().pushToast({
        title: isZip ? "解压失败" : "打包失败",
        detail: isAppError(reason) ? reason.message : String(reason),
        tone: "error",
      });
    } finally {
      setArchiveBusy(false);
    }
  };

  const copyText = (text: string, label: string) => {
    if (!text) return;
    navigator.clipboard
      ?.writeText(text)
      .then(() => useUi.getState().pushToast({ title: `${label}已复制`, tone: "info" }))
      .catch(() => useUi.getState().pushToast({ title: "复制失败", tone: "error" }));
  };

  return (
    <>
      <div className="viewer-inspector-body">
        {/* 标题 */}
        <h2
          className="viewer-inspector-title truncate-1"
          title={title}
          style={{ color: "var(--viewer-text)" }}
        >
          {title}
        </h2>

        {/* 作者行：无头像（P1 补），可点进作者页 */}
        <AuthorRow
          name={authorName}
          onClick={
            detail.author_id !== null
              ? () => onOpenAuthor(detail.author_id as number, authorName)
              : undefined
          }
        />

        {/* 徽章 */}
        <div className="mt-2">
          <BadgeRow
            local={detail.pixiv_id < 0}
            r18={detail.is_r18}
            ai={detail.ai_type === 2}
            gif={detail.is_gif}
            webm={detail.is_webm}
            deleted={detail.pixiv_status === "deleted"}
            pages={detail.page_count}
          />
        </div>

        {/* 标签 */}
        {detail.tags.length > 0 && (
          <section className="mt-3" aria-label="标签">
            <TagList
              tags={detail.tags.map((tag) => ({
                key: String(tag.id),
                label: tag.translated_name ?? tag.name,
                title: `查看 #${tag.translated_name ?? tag.name} 的作品`,
              }))}
              onTag={(label) => {
                // 列表里显示翻译名，跳转仍要用原始日文标签名查库
                const tag = detail.tags.find(
                  (item) => (item.translated_name ?? item.name) === label,
                );
                onOpenTag(tag?.name ?? label);
              }}
            />
          </section>
        )}

        {/* 所在本地收藏 */}
        {detail.favorites.length > 0 && (
          <section className="mt-4 border-t pt-4" style={{ borderColor: "var(--viewer-line)" }}>
            <SectionTitle>所在本地收藏</SectionTitle>
            <div className="flex flex-wrap gap-1.5">
              {detail.favorites.map((favorite) => (
                <Chip
                  key={favorite.id}
                  onClick={() => onOpenFavorite(favorite)}
                  title={`打开本地收藏「${favorite.name}」`}
                >
                  {favorite.name}
                </Chip>
              ))}
            </div>
          </section>
        )}

        {/* 描述 */}
        {detail.description && (
          <section className="mt-4 border-t pt-4" style={{ borderColor: "var(--viewer-line)" }}>
            <SectionTitle>描述</SectionTitle>
            <DescBlock html={detail.description} />
          </section>
        )}

        {/* 作品 */}
        <section className="mt-4 border-t pt-4" style={{ borderColor: "var(--viewer-line)" }}>
          <SectionTitle>作品</SectionTitle>
          <div className="flex flex-col gap-1">
            <MetaRow label="页数" value={`${detail.page_count} 页`} />
            <MetaRow
              label="尺寸"
              value={detail.width && detail.height ? `${detail.width}×${detail.height}` : "—"}
            />
            <MetaRow
              label="发布于"
              value={formatDate(detail.create_date)}
              title={formatDateTime(detail.create_date)}
            />
            {detail.pixiv_id > 0 && <MetaRow label="Pixiv ID" value={String(detail.pixiv_id)} />}
          </div>
        </section>

        {/* 本地：状态 + 更多信息折叠 */}
        <section className="mt-4 border-t pt-4" style={{ borderColor: "var(--viewer-line)" }}>
          <SectionTitle>本地</SectionTitle>
          <div className="flex flex-col gap-1">
            <MetaRow
              label="状态"
              value={detail.pixiv_status === "deleted" ? "已删除" : "正常"}
            />
            <MetaRow
              label="存储"
              value={isZip ? "ZIP 已归档（仅预览封面）" : detail.images.length > 1 ? "多图文件夹" : "单图文件"}
            />
          </div>
          {(isZip || canPack) && (
            <div className="mt-2">
              <Button
                icon={isZip ? <PackageOpen size={14} /> : <Archive size={14} />}
                variant={isZip ? "primary" : "outline"}
                disabled={archiveBusy}
                onClick={() => void toggleArchive()}
              >
                {archiveBusy ? "处理中…" : isZip ? "解压为文件夹" : "打包为 ZIP"}
              </Button>
            </div>
          )}
          <button
            type="button"
            className="mt-2 flex items-center gap-1 text-micro"
            style={{ color: "var(--viewer-text-2)" }}
            onClick={() => setMoreOpen((value) => !value)}
          >
            {moreOpen ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
            {moreOpen ? "收起更多信息" : "更多信息"}
          </button>
          {moreOpen && (
            <div className="mt-1 flex flex-col gap-1">
              <MetaRow
                label="首次扫描"
                value={formatDate(detail.first_seen)}
                title={formatDateTime(detail.first_seen)}
              />
              <MetaRow
                label="最后同步"
                value={formatDate(detail.last_synced)}
                title={formatDateTime(detail.last_synced)}
              />
            </div>
          )}
          {detail.sync_error && (
            <p
              className="mt-1 text-micro"
              style={{ color: "var(--color-danger)" }}
              title={detail.sync_error}
            >
              {detail.sync_error}
            </p>
          )}
        </section>
      </div>

      <div
        className="viewer-inspector-footer"
      >
        <Button
          icon={<Star size={14} fill={isFaved ? "currentColor" : "none"} />}
          variant={isFaved ? "outline" : "primary"}
          style={
            isFaved
              ? {
                  color: "var(--color-accent-text)",
                  borderColor: "var(--color-accent)",
                }
              : undefined
          }
          onClick={onFavorite}
          title={isFaved ? "已收藏，点击管理所属本地收藏" : "收藏（F）"}
        >
          {isFaved ? "已收藏" : "收藏"}
        </Button>
        <IconButton
          label={sourcePath ? "在文件夹中定位" : "该作品没有本地文件"}
          style={{ color: "var(--viewer-text-2)" }}
          disabled={!sourcePath}
          onClick={() => {
            if (!sourcePath) return;
            call(CMD.openInFolder, { path: sourcePath }).catch(() => undefined);
          }}
        >
          <FolderOpen size={14} />
        </IconButton>
        <ActionMenu label="更多作品操作" items={[
          { label: "复制作品 ID", icon: <Copy size={16} />, onSelect: () => copyText(String(detail.pixiv_id), "作品 ID") },
          ...(pixivUrl ? [{ label: "复制 Pixiv 链接", icon: <Link size={16} />, onSelect: () => copyText(pixivUrl, "链接") }] : []),
          { label: "删除作品", icon: <Trash2 size={16} />, danger: true, onSelect: onDelete },
        ]} />
      </div>
    </>
  );
}
