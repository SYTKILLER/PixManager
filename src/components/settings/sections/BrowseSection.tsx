import { X } from "lucide-react";

import { Button, Field, IconButton, SectionCard, SegmentedControl, Switch } from "../../ui";
import { useUi } from "../../../stores/ui";

const SAFE_MODE_OPTIONS = [
  { value: "all", label: "模糊全部" },
  { value: "r18", label: "只模糊 R18" },
];

const PREVIEW_QUALITY_OPTIONS = [
  { value: "medium", label: "中图" },
  { value: "large", label: "大图" },
  { value: "original", label: "原图" },
];

const DETAIL_QUALITY_OPTIONS = [
  { value: "large", label: "大图" },
  { value: "original", label: "原图" },
];

export interface BrowseSectionProps {
  previewQuality: string;
  onPreviewQualityChange: (value: string) => void;
  detailQuality: string;
  onDetailQualityChange: (value: string) => void;
  autoDownloadOnBookmark: boolean;
  onAutoDownloadOnBookmarkChange: (value: boolean) => void;

  tagDraft: string;
  onTagDraftChange: (value: string) => void;
  userDraft: string;
  onUserDraftChange: (value: string) => void;
  onAddTag: () => void;
  onAddUser: () => void;
  muteBusy: boolean;
  muteError: string | null;
  onRemoveTag: (tag: string) => void;
  onRemoveUser: (userId: number) => void;
}

interface RuleChipProps {
  label: string;
  title?: string;
  removeLabel: string;
  disabled: boolean;
  onRemove: () => void;
}

/** 一条屏蔽规则：只读 Chip + 删除图标按钮。 */
function RuleChip({ label, title, removeLabel, disabled, onRemove }: RuleChipProps) {
  // 不复用 `.viewer-chip`：它依赖查看器作用域里的 --viewer-* 变量
  return (
    <span className="inline-flex items-center gap-1 rounded-full border border-line py-0.5 pl-2 pr-0.5 text-micro text-text-2">
      <span className="max-w-[200px] truncate" title={title}>
        {label}
      </span>
      <IconButton
        label={removeLabel}
        disabled={disabled}
        onClick={onRemove}
        style={{ width: 18, height: 18 }}
      >
        <X size={12} />
      </IconButton>
    </span>
  );
}

/** 浏览与内容：画质、安全模式与屏蔽规则。 */
export function BrowseSection({
  previewQuality,
  onPreviewQualityChange,
  detailQuality,
  onDetailQualityChange,
  autoDownloadOnBookmark,
  onAutoDownloadOnBookmarkChange,
  tagDraft,
  onTagDraftChange,
  userDraft,
  onUserDraftChange,
  onAddTag,
  onAddUser,
  muteBusy,
  muteError,
  onRemoveTag,
  onRemoveUser,
}: BrowseSectionProps) {
  const wheelPages = useUi((state) => state.wheelPages);
  const setWheelPages = useUi((state) => state.setWheelPages);
  const safeMode = useUi((state) => state.safeMode);
  const toggleSafeMode = useUi((state) => state.toggleSafeMode);
  const safeModePolicy = useUi((state) => state.safeModePolicy);
  const setSafeModePolicy = useUi((state) => state.setSafeModePolicy);
  const showPreviewHint = useUi((state) => state.showSpacePreviewHint);
  const setShowPreviewHint = useUi((state) => state.setShowSpacePreviewHint);
  const muteTags = useUi((state) => state.muteTags);
  const muteUsers = useUi((state) => state.muteUsers);

  return (
    <div className="flex flex-col gap-5">
      <SectionCard title="查看器">
        <Field label="鼠标滚轮操作">
          <SegmentedControl
            ariaLabel="鼠标滚轮操作"
            value={wheelPages ? "pages" : "zoom"}
            options={[{ value: "zoom", label: "缩放图片" }, { value: "pages", label: "翻页" }]}
            onChange={(value) => setWheelPages(value === "pages")}
          />
        </Field>
        <p className="pb-3 text-micro text-text-2">按住 Ctrl 滚动可{wheelPages ? "缩放图片" : "翻页"}。滚轮翻页只在当前作品内生效。</p>
      </SectionCard>
      <SectionCard
        title="在线画质"
        description="原图档只建议在大屏和高带宽下用。"
      >
        <Field
          label="列表画质"
          description="中图约 540px，大图约 1200px。原图单张可达数 MB，若无法取得原图地址则显示大图。"
        >
          <SegmentedControl
            value={previewQuality}
            options={PREVIEW_QUALITY_OPTIONS}
            onChange={onPreviewQualityChange}
            ariaLabel="列表画质"
          />
        </Field>
        <Field
          label="详情画质"
          description="查看器用的清晰度：大图 1200px 已够看清；原图单张可能十几 MB，按页加载。"
        >
          <SegmentedControl
            value={detailQuality}
            options={DETAIL_QUALITY_OPTIONS}
            onChange={onDetailQualityChange}
            ariaLabel="详情画质"
          />
        </Field>
      </SectionCard>

      <SectionCard title="内容显示">
        <Field label="安全模式" description="可在侧栏或作品查看器里快速切换。">
          <Switch checked={safeMode} onChange={toggleSafeMode} label="安全模式" />
        </Field>
        <Field label="安全模式策略" description="开启安全模式时生效，适用于本地和在线模式。">
          <SegmentedControl
            value={safeModePolicy}
            options={SAFE_MODE_OPTIONS}
            onChange={(value) => setSafeModePolicy(value === "r18" ? "r18" : "all")}
            ariaLabel="安全模式策略"
          />
        </Field>
        <Field label="显示 C 键预览提示" description="在模糊图片上提示如何临时预览和恢复模糊。">
          <Switch
            checked={showPreviewHint}
            onChange={setShowPreviewHint}
            label="显示 C 键预览提示"
          />
        </Field>
        <Field
          label="收藏后自动下载"
          description="在在线模式收藏作品后，自动把原图下载进本地资料库"
        >
          <Switch
            checked={autoDownloadOnBookmark}
            onChange={onAutoDownloadOnBookmarkChange}
            label="收藏后自动下载"
          />
        </Field>
      </SectionCard>

      <SectionCard
        title="屏蔽规则"
        description="屏蔽只作用于在线模式：带这些标签或出自这些作者的作品不会出现在在线列表里，本地画廊不受影响（那是你自己的硬盘）。标签同时比对原名和译名，作者按 Pixiv 用户 ID 匹配。"
      >
        <div className="flex flex-col gap-3 py-3">
          <p className="text-label text-text">屏蔽标签</p>
          <div className="flex gap-2">
            <div className="min-w-0 flex-1">
              <input
                className="box-input"
                placeholder="例如 男性向け、AI生成"
                value={tagDraft}
                onChange={(event) => onTagDraftChange(event.currentTarget.value)}
                onKeyDown={(event) => {
                  if (event.key !== "Enter") return;
                  event.preventDefault();
                  onAddTag();
                }}
              />
            </div>
            <Button
              className="shrink-0"
              disabled={muteBusy || !tagDraft.trim()}
              onClick={onAddTag}
            >
              添加
            </Button>
          </div>
          {muteTags.length === 0 ? (
            <p className="text-micro text-text-3">还没有屏蔽任何标签。</p>
          ) : (
            <div className="flex flex-wrap gap-1.5">
              {muteTags.map((tag) => (
                <RuleChip
                  key={tag}
                  label={tag}
                  removeLabel={`取消屏蔽 ${tag}`}
                  disabled={muteBusy}
                  onRemove={() => onRemoveTag(tag)}
                />
              ))}
            </div>
          )}
        </div>

        <div className="flex flex-col gap-3 border-t border-line py-3">
          <p className="text-label text-text">屏蔽作者</p>
          <div className="flex gap-2">
            <div className="min-w-0 flex-1">
              <input
                className="box-input"
                placeholder="Pixiv 用户 ID，例如 1234567"
                value={userDraft}
                onChange={(event) => onUserDraftChange(event.currentTarget.value)}
                onKeyDown={(event) => {
                  if (event.key !== "Enter") return;
                  event.preventDefault();
                  onAddUser();
                }}
              />
            </div>
            <Button
              className="shrink-0"
              disabled={muteBusy || !userDraft.trim()}
              onClick={onAddUser}
            >
              添加
            </Button>
          </div>
          {muteUsers.length === 0 ? (
            <p className="text-micro text-text-3">
              还没有屏蔽任何作者。也可以在线作品上右键「屏蔽该作者」。
            </p>
          ) : (
            <div className="flex flex-wrap gap-1.5">
              {muteUsers.map((user) => (
                <RuleChip
                  key={user.user_id}
                  label={user.name || `用户 ${user.user_id}`}
                  title={String(user.user_id)}
                  removeLabel={`取消屏蔽 ${user.user_id}`}
                  disabled={muteBusy}
                  onRemove={() => onRemoveUser(user.user_id)}
                />
              ))}
            </div>
          )}
        </div>

        {muteError && <p className="mt-1 break-all text-micro text-danger">{muteError}</p>}
      </SectionCard>
    </div>
  );
}