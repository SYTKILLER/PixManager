import { useEffect, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { CMD, call } from "../../../lib/ipc";
import { Button, Field, SectionCard, SegmentedControl, Switch } from "../../ui";
import { useUi, type Theme } from "../../../stores/ui";

const THEME_OPTIONS: { value: Theme; label: string }[] = [
  { value: "light", label: "浅色" },
  { value: "dark", label: "深色" },
  { value: "system", label: "跟随系统" },
];

export interface GeneralSectionProps {
  ugoiraWebm: boolean;
  ffmpegDir: string;
  onFfmpegDirChange: (value: string) => void;
  onUgoiraWebmChange: (value: boolean) => void;
  dir: string;
  onDirChange: (value: string) => void;
  onPickDirectory: () => void;
  checkOnStart: boolean;
  onCheckOnStartChange: (value: boolean) => void;
}

interface FfmpegInfo {
  path: string | null;
  version: string | null;
  probe: boolean;
  error: string | null;
}

function FfmpegSettings({ dir, onChange }: { dir: string; onChange: (dir: string) => void }) {
  const [info, setInfo] = useState<FfmpegInfo | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [notice, setNotice] = useState("");

  useEffect(() => {
    let active = true;
    setInfo(null);
    setNotice("");
    // 切换格式或目录时忽略旧请求，避免迟到的结果覆盖当前状态。
    const timer = window.setTimeout(() => {
      call<FfmpegInfo>(CMD.checkFfmpeg, { dir: dir || null })
        .then((result) => { if (active) setInfo(result); })
        .catch(() => {
          if (active) setInfo({ path: null, version: null, probe: false, error: "检测失败，请重试" });
        });
    }, 100);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [dir, attempt]);

  const pick = async () => {
    try {
      const selected = await call<string | null>(CMD.pickDirectory);
      if (selected === dir) setAttempt((n) => n + 1);
      else if (selected) onChange(selected);
    } catch {
      setNotice("无法打开目录选择器，请重试");
    }
  };

  return (
    <div className="field flex-wrap gap-2">
      <div className="min-w-0 flex-1 basis-52">
        <div className="text-body text-text" role="status">
          FFmpeg · {!info ? "检测中…" : info.error || [info.version, "支持 VP9 编码"].filter(Boolean).join(" · ")}
        </div>
        <div className="mt-1 break-all text-label text-text-2">
          {info?.path || dir || "自动查找程序目录和系统 PATH"}
        </div>
        {info && !info.error && !info.probe && (
          <div className="text-label text-text-2">ffprobe 不可用，无法读取视频尺寸。</div>
        )}
        {notice && <div role="alert" className="text-label text-text-2">{notice}</div>}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        {dir && <Button onClick={() => onChange("")}>恢复自动检测</Button>}
        {info && (info.error || !info.probe) && (
          <Button onClick={() => void openUrl("https://ffmpeg.org/download.html")
            .catch(() => setNotice("请在浏览器中打开 https://ffmpeg.org/download.html"))}>
            获取 FFmpeg
          </Button>
        )}
        <Button onClick={() => void pick()}>选择目录…</Button>
        <Button disabled={!info} onClick={() => setAttempt((n) => n + 1)}>重新检测</Button>
      </div>
    </div>
  );
}

/** 通用：图片目录、外观与启动行为。 */
export function GeneralSection({
  ugoiraWebm,
  ffmpegDir,
  onFfmpegDirChange,
  onUgoiraWebmChange,
  dir,
  onDirChange,
  onPickDirectory,
  checkOnStart,
  onCheckOnStartChange,
}: GeneralSectionProps) {
  const theme = useUi((state) => state.theme);
  const setTheme = useUi((state) => state.setTheme);

  return (
    <div className="flex flex-col gap-5">
      <SectionCard title="图片目录">
        <Field
          label="本地图片位置"
          description="扫描图片时直接从这个目录读取；「收藏订阅」下载的图片也落到这里。文件名需包含 7–10 位 Pixiv 作品 ID，多图作品请用 123123_p0、123123_p1 这样的页码后缀命名，否则会被当作本地文件单独入库。"
        >
          <div className="flex w-[320px] max-w-full items-center gap-2">
            <div className="min-w-0 flex-1">
              <input
                className="box-input"
                aria-label="本地图片位置"
                placeholder="例如 D:\\Pictures\\pixiv"
                value={dir}
                onChange={(event) => onDirChange(event.currentTarget.value)}
              />
            </div>
            <Button className="shrink-0" onClick={onPickDirectory}>
              浏览…
            </Button>
          </div>
        </Field>
        <Field label="动图保存格式" description="用于新下载和收藏订阅中的 Pixiv 动图。">
          <SegmentedControl
            value={ugoiraWebm ? "webm" : "gif"}
            options={[{ value: "gif", label: "GIF" }, { value: "webm", label: "WebM (VP9)" }]}
            onChange={(value) => onUgoiraWebmChange(value === "webm")}
            ariaLabel="动图保存格式"
          />
        </Field>
        {ugoiraWebm && (
          <FfmpegSettings key={ffmpegDir} dir={ffmpegDir} onChange={onFfmpegDirChange} />
        )}
      </SectionCard>

      <SectionCard title="外观与启动">
        <Field label="主题" description="侧栏的主题按钮可快速切换">
          <SegmentedControl
            value={theme}
            options={THEME_OPTIONS}
            onChange={(value) => setTheme(value as Theme)}
            ariaLabel="主题"
          />
        </Field>
        <Field label="启动时检查更新">
          <Switch
            checked={checkOnStart}
            onChange={onCheckOnStartChange}
            label="启动时检查更新"
          />
        </Field>
      </SectionCard>
    </div>
  );
}