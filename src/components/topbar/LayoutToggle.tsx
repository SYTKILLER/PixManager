import { Columns3, LayoutGrid } from "lucide-react";

import { useUi } from "../../stores/ui";
import { IconButton } from "../ui";

export function LayoutToggle({ online = false }: { online?: boolean }) {
  const layout = useUi((state) => online ? (state.onlineLayout ?? state.layout) : state.layout);
  const toggleLayout = useUi((state) => online ? state.toggleOnlineLayout : state.toggleLayout);

  return (
    <div className="seg toolbar-layout-toggle" role="group" aria-label="作品布局">
      <IconButton label="网格布局" active={layout === "grid"} onClick={() => layout !== "grid" && toggleLayout()}>
        <LayoutGrid size={16} aria-hidden="true" />
      </IconButton>
      <IconButton label="瀑布流布局" active={layout === "masonry"} onClick={() => layout !== "masonry" && toggleLayout()}>
        <Columns3 size={16} aria-hidden="true" />
      </IconButton>
    </div>
  );
}
