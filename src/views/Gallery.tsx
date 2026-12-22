import { ArtworkList } from "../components/wall/ArtworkList";
import { useUi } from "../stores/ui";

/** 画廊视图：无额外固定筛选，所有条件都由顶栏与侧栏控制。 */
export function Gallery() {
  const active = useUi((state) => state.mode === "local" && state.view === "gallery");
  const refreshSignal = useUi((state) => state.viewActivate.gallery);
  return <ArtworkList active={active} refreshSignal={refreshSignal} refreshOnImport />;
}
