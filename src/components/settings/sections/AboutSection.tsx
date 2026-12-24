import type { AppInfo } from "../../../types/ipc";
import { CMD, call, isAppError } from "../../../lib/ipc";
import { useUi } from "../../../stores/ui";
import { Button, Field, SectionCard } from "../../ui";

export interface AboutSectionProps {
  about: AppInfo | null;
}

/** 关于：版本、数据目录、运行日志与许可证。 */
export function AboutSection({ about }: AboutSectionProps) {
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
    <SectionCard title="关于 PixManager">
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
    </SectionCard>
  );
}
