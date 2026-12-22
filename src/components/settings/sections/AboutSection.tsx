import type { AppInfo } from "../../../types/ipc";
import { CMD, call, isAppError } from "../../../lib/ipc";
import { useUi } from "../../../stores/ui";
import { Button, Field, SectionCard } from "../../ui";

export interface AboutSectionProps {
  about: AppInfo | null;
  checking: boolean;
  updateMessage: string | null;
  onCheckNow: () => void;
  onOpenRepo: () => void;
}

/** 关于：版本、数据目录、许可证与更新入口。 */
export function AboutSection({
  about,
  checking,
  updateMessage,
  onCheckNow,
  onOpenRepo,
}: AboutSectionProps) {
  const repoUrl = about?.repo_url ?? "https://github.com/Tumber-ZM/PixOwO";
  const pushToast = useUi((state) => state.pushToast);

  /** 打开 data/logs：路径由后端给，交给系统文件管理器。 */
  const openLogs = async () => {
    try {
      const dir = await call<string | null>(CMD.logDirectory);
      if (!dir) {
        pushToast({ title: "还没有日志文件", tone: "info" });
        return;
      }
      await call(CMD.openInFolder, { path: dir });
    } catch (error) {
      pushToast({
        title: "打开日志目录失败",
        detail: isAppError(error) ? error.message : String(error),
        tone: "error",
      });
    }
  };

  return (
    <SectionCard title="关于">
      <Field label="版本">
        <span className="text-label text-text-2">{about ? `v${about.version}` : "…"}</span>
      </Field>
      <Field label="数据目录">
        <span className="break-all text-right text-label text-text-2">
          {about?.data_dir ?? "…"}
        </span>
      </Field>
      <Field
        label="运行日志"
        description="每次启动在 data/logs 下生成一个日志文件，保留最近 20 个"
      >
        <Button onClick={() => void openLogs()}>打开日志目录</Button>
      </Field>
      <Field label="许可证">
        <span className="text-label text-text-2">GPL-3.0</span>
      </Field>
      <Field label="检查更新" description="启动时检查更新已移到「通用」">
        <div className="flex flex-wrap items-center justify-end gap-3">
          <Button disabled={checking} onClick={onCheckNow}>
            {checking ? "检查中…" : "检查更新"}
          </Button>
          {updateMessage && <span className="text-micro text-text-2">{updateMessage}</span>}
        </div>
      </Field>
      <Field label="项目链接">
        <div className="flex items-center gap-3">
          <span className="max-w-[240px] truncate text-micro text-text-3" title={repoUrl}>
            {repoUrl}
          </span>
          <Button className="shrink-0" onClick={onOpenRepo}>
            打开仓库
          </Button>
        </div>
      </Field>
    </SectionCard>
  );
}