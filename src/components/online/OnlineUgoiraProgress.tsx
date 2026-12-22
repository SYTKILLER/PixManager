import { useEffect, useState, type CSSProperties } from "react";

import { useOnlineUgoiraProgress } from "../../lib/onlineImage";

export function OnlineUgoiraProgress({ illustId }: { illustId: number }) {
  const progress = useOnlineUgoiraProgress(illustId);
  const [visible, setVisible] = useState(false);

  useEffect(() => {
    // 给快速的缓存读取留出时间，避免圆环一闪而过。
    const timer = window.setTimeout(() => setVisible(true), 150);
    return () => window.clearTimeout(timer);
  }, []);

  if (!visible) return null;

  let label = "获取动图信息";
  let percent: number | undefined;
  switch (progress?.phase) {
    case "downloading":
      label = "下载动图";
      if (progress.total) percent = Math.floor(Math.min(1, progress.received / progress.total) * 75);
      break;
    case "encoding":
      label = "合成GIF";
      percent = 75 + Math.floor(Math.min(1, progress.processed / progress.total) * 24);
      break;
    case "displaying":
      label = "准备播放";
      percent = 99;
      break;
  }

  const style = percent === undefined ? undefined : { "--ugoira-fill": `${percent}%` } as CSSProperties;
  return (
    <div className="viewer-ugoira-progress" role="progressbar" aria-label={label} aria-valuenow={percent}>
      <div className="viewer-ugoira-ring" data-indeterminate={percent === undefined || undefined} style={style}>
        {percent === undefined ? null : `${percent}%`}
      </div>
      <span>{label}</span>
    </div>
  );
}
