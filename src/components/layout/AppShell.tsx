import type { ComponentType } from "react";

import { useUi, type ViewKey } from "../../stores/ui";
import { Authors } from "../../views/Authors";
import { BookmarkSubs } from "../../views/BookmarkSubs";
import { Favorites } from "../../views/Favorites";
import { Gallery } from "../../views/Gallery";
import { Local } from "../../views/Local";
import { Organizer } from "../../views/Organizer";
import { Tags } from "../../views/Tags";
import { ViewStack } from "./ViewStack";
import { Sidebar } from "../sidebar/Sidebar";

const VIEWS: Record<ViewKey, ComponentType> = {
  gallery: Gallery,
  authors: Authors,
  tags: Tags,
  favorites: Favorites,
  bookmarkSubs: BookmarkSubs,
  local: Local,
  organizer: Organizer,
};

const VIEW_ORDER = Object.keys(VIEWS) as ViewKey[];

export function AppShell() {
  const view = useUi((state) => state.view);
  const mode = useUi((state) => state.mode);
  return (
    <div className="flex h-full overflow-hidden bg-paper text-text">
      <Sidebar />
      <ViewStack
        active={view}
        order={VIEW_ORDER}
        visible={mode === "local"}
        render={(key) => {
          const View = VIEWS[key];
          return <View />;
        }}
      />
    </div>
  );
}
