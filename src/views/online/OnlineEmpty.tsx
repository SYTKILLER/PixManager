import { Cloud, Link2, type LucideIcon } from "lucide-react";

import { EmptyState } from "../../components/common/EmptyState";
import { useOnlineAuth } from "../../components/online/OnlineAuth";
import { Button } from "../../components/ui";
import { useUi } from "../../stores/ui";

interface OnlineEmptyProps {
  label: string;
  icon: LucideIcon;
  /** 搜索分区：传 undefined 表示不是搜索页；传字符串时展示当前关键词 */
  query?: string;
}

/**
 * 在线分区的占位空态（批次 A）。
 *
 * 先把账号状态、无 token 引导和搜索入口跑通；
 * 列表数据接口在批次 B 接入，届时逐分区替换掉这个组件。
 */
export function OnlineEmpty({ label, icon: Icon, query }: OnlineEmptyProps) {
  const { error, hasToken, refresh } = useOnlineAuth();
  const setSettingsOpen = useUi((state) => state.setSettingsOpen);

  if (error) {
    return <EmptyState title="读取 Pixiv 账号失败" hint={error}>
      <Button onClick={refresh}>重试</Button>
    </EmptyState>;
  }

  if (hasToken === null) {
    return <EmptyState title="正在读取账号…" icon={Cloud} />;
  }

  if (!hasToken) {
    return (
      <EmptyState title="连接 Pixiv 账号" hint="连接后即可浏览推荐作品和关注动态。" icon={Link2}>
        <Button variant="primary" onClick={() => setSettingsOpen(true, "network")}>
          前往账号设置
        </Button>
      </EmptyState>
    );
  }

  if (query !== undefined) {
    return query ? (
      <EmptyState
        title={`「${query}」的搜索结果尚未接入`}
        hint="搜索接口在下一阶段接入；界面骨架与翻转动画已就位。"
        icon={Icon}
      />
    ) : (
      <EmptyState title="输入关键词开始搜索" hint="支持作品标题、标签与作者名。" icon={Icon} />
    );
  }

  return (
    <EmptyState
      title={`${label}尚未接入`}
      hint="界面骨架与翻转动画已就位，数据接口在下一阶段接入。"
      icon={Icon}
    />
  );
}