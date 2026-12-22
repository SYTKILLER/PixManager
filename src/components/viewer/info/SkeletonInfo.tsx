/** 查看器信息区加载骨架：静态占位，不做动画 */
export function SkeletonInfo() {
  return (
    <div className="flex flex-col gap-3 p-6">
      <div className="h-5 w-4/5 rounded bg-surface-2" />
      <div className="h-5 w-3/5 rounded bg-surface-2" />
      <div className="h-4 w-1/3 rounded bg-surface-2" />
      <div className="mt-2 flex gap-1.5">
        <div className="h-4 w-10 rounded-full bg-surface-2" />
        <div className="h-4 w-10 rounded-full bg-surface-2" />
      </div>
    </div>
  );
}