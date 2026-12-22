import { convertFileSrc } from "@tauri-apps/api/core";
import { UserRound } from "lucide-react";
import { useEffect, useRef, useState } from "react";

import { CMD, call } from "../../lib/ipc";
import { useOnlineImage } from "../../lib/onlineImage";
import { useUi } from "../../stores/ui";

export function PixivAvatar({ path, userId, active = true }: {
  path?: string | null;
  userId?: number | null;
  active?: boolean;
}) {
  const ref = useRef<HTMLSpanElement>(null);
  const session = useUi((state) => state.onlineSession);
  const [failedPath, setFailedPath] = useState<string | null>(null);
  const [remote, setRemote] = useState<{ userId: number; url: string | null } | null>(null);
  const local = path && path !== failedPath ? path : null;
  const remoteUrl = remote && remote.userId === userId ? remote.url : null;
  const image = useOnlineImage(local ? null : remoteUrl);

  useEffect(() => {
    const avatar = ref.current;
    if (!avatar || !active || local || !userId) return;

    let cancelled = false;
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry?.isIntersecting) return;
      observer.disconnect();
      void call<string | null>(CMD.onlineUserAvatar, { userId })
        .then((url) => {
          if (!cancelled) setRemote({ userId, url });
        })
        .catch(() => undefined);
    });
    observer.observe(avatar);
    return () => {
      cancelled = true;
      observer.disconnect();
    };
  }, [active, local, userId, session]);

  const src = local ? convertFileSrc(local) : image.src;
  return (
    <span
      ref={ref}
      aria-hidden="true"
      className="flex h-9 w-9 shrink-0 items-center justify-center overflow-hidden rounded-full bg-surface-2 text-text-3"
    >
      {src ? (
        <img
          key={src}
          src={src}
          alt=""
          className="h-full w-full object-cover"
          loading="lazy"
          decoding="async"
          onError={local ? () => setFailedPath(local) : image.handleImageError}
        />
      ) : <UserRound size={16} />}
    </span>
  );
}
