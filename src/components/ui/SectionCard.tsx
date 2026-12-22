import { Info } from "lucide-react";
import type { ReactNode } from "react";

import { Tooltip } from "../common/Tooltip";

export interface SectionCardProps {
  title: string;
  /** 分区说明：收进标题右侧 info 图标的 tooltip */
  description?: string;
  children: ReactNode;
}

/** 带标题的设置分组。 */
export function SectionCard({ title, description, children }: SectionCardProps) {
  return (
    <section className="settings-section">
      <h3>
        {description ? (
          <Tooltip text={description} underline={false}>
            <span className="inline-flex items-center gap-1">
              {title}
              <Info size={12} className="shrink-0 text-text-3" aria-hidden />
            </span>
          </Tooltip>
        ) : (
          title
        )}
      </h3>
      {children}
    </section>
  );
}