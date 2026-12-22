import { Info } from "lucide-react";
import type { ReactNode } from "react";

import { Tooltip } from "../common/Tooltip";

export interface FieldProps {
  label: ReactNode;
  /** 选项说明：统一以 label 右侧 info 图标的 tooltip 展示，不再常驻占行 */
  description?: string;
  children: ReactNode;
}

/** 设置行：左侧标签（说明收进 tooltip），右侧控件；样式见 global.css 的 `.field`。 */
export function Field({ label, description, children }: FieldProps) {
  return (
    <div className="field">
      <div className="min-w-0">
        <div className="text-body text-text">
          {description ? (
            <Tooltip text={description} underline={false}>
              <span className="inline-flex items-center gap-1">
                {label}
                <Info size={12} className="shrink-0 text-text-3" aria-hidden />
              </span>
            </Tooltip>
          ) : (
            label
          )}
        </div>
      </div>
      <div className="flex min-w-0 items-center justify-end">{children}</div>
    </div>
  );
}