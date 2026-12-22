export interface TagItem {
  key: string;
  label: string;
  title?: string;
}

/** 标签：超过 6 个时限高滚动（隐藏滚动条） */
export function TagList({ tags, onTag }: { tags: TagItem[]; onTag?: (label: string) => void }) {
  if (tags.length === 0) return null;
  const scrollable = tags.length > 6;
  return (
    <div className={scrollable ? "scroll-y-hidden max-h-[116px] overflow-y-auto" : ""}>
      <div className="flex flex-wrap gap-1.5">
        {tags.map((tag) => (
          <button
            key={tag.key}
            type="button"
            className="viewer-chip"
            onClick={() => onTag?.(tag.label)}
            title={tag.title}
          >
            {tag.label}
          </button>
        ))}
      </div>
    </div>
  );
}