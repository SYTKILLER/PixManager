import type { ReactNode } from "react";

/** 分区标题：短横线 + 字距，两套查看器共用 */
export function SectionTitle({ children, extra }: { children: ReactNode; extra?: ReactNode }) {
  return (
    <div className="mb-2 flex items-baseline justify-between gap-2">
      <p className="section-title text-micro" style={{ color: "var(--viewer-text-2)" }}>
        {children}
      </p>
      {extra}
    </div>
  );
}