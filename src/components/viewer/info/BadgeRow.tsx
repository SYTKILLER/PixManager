import { BookOpen, Layers } from "lucide-react";

import { Badge } from "../../ui";

export interface BadgeRowProps {
  r18?: boolean;
  ai?: boolean;
  gif?: boolean;
  webm?: boolean;
  local?: boolean;
  deleted?: boolean;
  manga?: boolean;
  pages?: number;
  className?: string;
}

/** 徽章行：本地/在线共用，顺序固定 */
export function BadgeRow({ r18, ai, gif, webm, local, deleted, manga, pages, className = "gap-1.5" }: BadgeRowProps) {
  const showPage = pages != null && (manga || pages > 1);
  if (!r18 && !ai && !gif && !webm && !local && !deleted && !showPage) return null;
  return (
    <div className={`flex flex-wrap ${className}`}>
      {local && <Badge tone="local">本地</Badge>}
      {r18 && <Badge tone="r18">R18</Badge>}
      {ai && <Badge tone="ai">AI</Badge>}
      {webm && <Badge tone="gif">WebM</Badge>}
      {gif && <Badge tone="gif">GIF</Badge>}
      {deleted && <Badge tone="deleted">已删除</Badge>}
      {showPage && (
        <Badge tone="page">
          {manga ? <BookOpen size={11} aria-label="漫画" /> : <Layers size={8} />}
          {pages}
        </Badge>
      )}
    </div>
  );
}
