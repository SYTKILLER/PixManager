import { ChevronRight } from "lucide-react";

interface AuthorRowProps {
  name: string;
  /** 传 undefined 不显示头像；传 null 显示首字母占位 */
  avatar?: string | null;
  onClick?: () => void;
}

/** 作者行：头像（可选）+ 名字 + 可点箭头 */
export function AuthorRow({ name, avatar, onClick }: AuthorRowProps) {
  const inner = (
    <>
      {avatar !== undefined && (
        <span className="flex h-7 w-7 shrink-0 items-center justify-center overflow-hidden rounded-full bg-surface-2 text-micro text-text-2">
          {avatar ? (
            <img src={avatar} alt="" className="h-full w-full object-cover" />
          ) : (
            name.slice(0, 1)
          )}
        </span>
      )}
      <span className="text-body" style={{ color: "var(--viewer-text-2)" }}>
        {name}
      </span>
      {onClick && <ChevronRight size={12} className="shrink-0" style={{ color: "var(--viewer-text-2)" }} />}
    </>
  );

  if (!onClick) {
    return <div className="mt-2 flex items-center gap-2">{inner}</div>;
  }
  return (
    <button
      type="button"
      className="mt-2 flex items-center gap-2 self-start text-left transition-opacity duration-200 hover:opacity-70"
      onClick={onClick}
      title={`查看作者「${name}」的作品`}
    >
      {inner}
    </button>
  );
}