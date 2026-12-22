import { ArtworkList } from "../components/wall/ArtworkList";
import { useUi } from "../stores/ui";

/**
 * 本地作品：文件名里拿不到 Pixiv 作品 ID、入库时派生了负数 ID 的图片。
 * 画廊与作者/标签/收藏夹视图都会把这些过滤掉，只有这里能看到。
 */
export function Local() {
  const active = useUi((state) => state.mode === "local" && state.view === "local");
  const refreshSignal = useUi((state) => state.viewActivate.local);
  return (
    <ArtworkList extraQuery={{ scope: "local" }} active={active} refreshSignal={refreshSignal} />
  );
}
