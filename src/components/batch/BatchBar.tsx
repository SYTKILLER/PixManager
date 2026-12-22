import { Check, Heart, Images, RefreshCw, Trash2, X } from "lucide-react";

import { Button, TriButton } from "../ui";
import { ActionMenu } from "../ui/ActionMenu";

interface BatchBarProps {
  count: number;
  onSelectAll: () => void;
  onClear: () => void;
  onFavorite: () => void;
  onDelete: () => void;
  onRegenerateThumbnails: () => void;
  onSyncMetadata: () => void;
}

export function BatchBar({ count, onSelectAll, onClear, onFavorite, onDelete, onRegenerateThumbnails, onSyncMetadata }: BatchBarProps) {
  return (
    <>
      <span className="shrink-0 text-label text-accent-text tabular-nums" role="status">已选择 {count} 件</span>
      <TriButton active={false} className="toolbar-button" onClick={onSelectAll}>
        <Check size={16} aria-hidden="true" /> 全选
      </TriButton>
      <Button variant="primary" icon={<Heart size={16} aria-hidden="true" />} onClick={onFavorite}>
        加入收藏
      </Button>
      <TriButton active={false} className="toolbar-button" onClick={onDelete}>
        <Trash2 size={16} aria-hidden="true" /> 删除
      </TriButton>
      <ActionMenu label="更多批量操作" items={[
        { label: "重生成缩略图", icon: <Images size={16} />, onSelect: onRegenerateThumbnails },
        { label: "重新同步元数据", icon: <RefreshCw size={16} />, onSelect: onSyncMetadata },
      ]} />
      <TriButton active={false} className="toolbar-button" onClick={onClear}>
        <X size={16} aria-hidden="true" /> 退出选择
      </TriButton>
    </>
  );
}
