import type { ReactNode } from "react";

import { CoverImage } from "./CoverImage";

export function AuthorCard({ name, userId, avatar, avatarLoad, avatarError, covers, count, onOpen }: {
  name: string;
  userId: number;
  avatar?: string | null;
  avatarLoad?: () => void;
  avatarError?: () => void;
  covers: readonly ReactNode[];
  count?: number;
  onOpen: () => void;
}) {
  const displayName = name.trim() || `用户 ${userId}`;
  return (
    <button type="button" className="author-card" onClick={onOpen} title={displayName}>
      <div className="author-covers" aria-hidden="true">
        {Array.from({ length: 3 }, (_, index) => (
          <div key={index} className="author-cover">{covers[index]}</div>
        ))}
      </div>
      <div className="author-card-details">
        <span className="author-avatar" aria-hidden="true">
          <span>{Array.from(displayName)[0]?.toUpperCase()}</span>
          <CoverImage src={avatar} onLoad={avatarLoad} onError={avatarError} />
        </span>
        <div className="min-w-0 flex-1">
          <p className="truncate-1 text-body text-text">{displayName}</p>
          <p className="truncate-1 text-label text-text-2 tabular-nums">Pixiv {userId}</p>
        </div>
        {count !== undefined && <span className="shrink-0 text-label text-text-2 tabular-nums">{count} 件</span>}
      </div>
    </button>
  );
}
