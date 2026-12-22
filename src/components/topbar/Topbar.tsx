import { useId, useRef, useState, type ReactNode } from "react";
import { ArrowDown, ArrowUp, ChevronDown, ListFilter, X } from "lucide-react";

import { ARTWORK_FILTER_DEFAULTS, SORT_LABELS, TRI_LABELS, useUi, type ArtworkFilters, type SortKey, type TriState } from "../../stores/ui";
import { Button, Dropdown, IconButton, TriButton } from "../ui";
import { LayoutToggle } from "./LayoutToggle";
import { ToolbarSearch, TopbarLayout } from "./TopbarLayout";

const SORT_KEYS = Object.keys(SORT_LABELS) as SortKey[];
const TRI_FILTERS = [
  { key: "r18", label: "R18" },
  { key: "ai", label: "AI 生成" },
  { key: "gif", label: "动图" },
] as const;

function ArtworkFilter() {
  const id = useId();
  const panel = useRef<HTMLDivElement>(null);
  const r18 = useUi((state) => state.r18);
  const ai = useUi((state) => state.ai);
  const gif = useUi((state) => state.gif);
  const deletedOnly = useUi((state) => state.deletedOnly);
  const setArtworkFilters = useUi((state) => state.setArtworkFilters);
  const [draft, setDraft] = useState<ArtworkFilters>(ARTWORK_FILTER_DEFAULTS);
  const count = Number(r18 !== "all") + Number(ai !== "all") + Number(gif !== "all") + Number(deletedOnly);

  return (
    <>
      <TriButton active={count > 0} className="toolbar-button" popoverTarget={id}
        onClick={() => setDraft({ r18, ai, gif, deletedOnly })}>
        <ListFilter size={16} aria-hidden="true" />
        筛选{count > 0 && ` · ${count}`}
      </TriButton>
      <div id={id} ref={panel} popover="auto" className="app-popover artwork-filter" role="dialog" aria-labelledby={`${id}-title`}>
        <form onSubmit={(event) => {
          event.preventDefault();
          setArtworkFilters(draft);
          panel.current?.hidePopover();
        }}>
          <div className="artwork-filter-heading">
            <h2 id={`${id}-title`}>筛选作品</h2>
            <IconButton label="关闭筛选" popoverTarget={id} popoverTargetAction="hide">
              <X size={16} aria-hidden="true" />
            </IconButton>
          </div>
          {TRI_FILTERS.map(({ key, label }) => (
            <label className="artwork-filter-row" key={key}>
              <span>{label}</span>
              <select className="box-input" value={draft[key]} onChange={(event) => {
                const value = event.currentTarget.value as TriState;
                setDraft((previous) => ({ ...previous, [key]: value }));
              }}>
                {Object.entries(TRI_LABELS).map(([value, text]) => <option key={value} value={value}>{text}</option>)}
              </select>
            </label>
          ))}
          <label className="artwork-filter-row">
            <span>已删除作品</span>
            <select className="box-input" value={draft.deletedOnly ? "only" : "all"} onChange={(event) => {
              const deletedOnly = event.currentTarget.value === "only";
              setDraft((previous) => ({ ...previous, deletedOnly }));
            }}>
              <option value="all">全部作品</option>
              <option value="only">仅已删除</option>
            </select>
          </label>
          <div className="artwork-filter-footer">
            <TriButton active={false} onClick={() => setDraft(ARTWORK_FILTER_DEFAULTS)}>重置</TriButton>
            <Button type="submit" variant="primary">应用筛选</Button>
          </div>
        </form>
      </div>
    </>
  );
}

export function Topbar({ title, count, back, batch, localFiles = false }: {
  title: string;
  count?: string;
  back?: ReactNode;
  batch?: ReactNode;
  localFiles?: boolean;
}) {
  const q = useUi((state) => state.q);
  const sort = useUi((state) => state.sort);
  const order = useUi((state) => state.order);
  const setQ = useUi((state) => state.setQ);
  const setSort = useUi((state) => state.setSort);
  const sortItems = SORT_KEYS.map((key) => ({
    key,
    label: SORT_LABELS[key],
    hint: sort === key && key !== "random" ? (order === "desc" ? "降序" : "升序") : undefined,
  }));

  if (batch) return <TopbarLayout title={title} count={count} back={back}>{batch}</TopbarLayout>;

  return (
    <TopbarLayout title={title} count={count} back={back} search={(
      <ToolbarSearch
        value={q}
        onChange={setQ}
        onClear={() => setQ("")}
        placeholder={localFiles ? "搜索文件" : "搜索标题、作者、标签或 ID"}
      />
    )}>
      <Dropdown
        ariaLabel={`排序：${SORT_LABELS[sort]}`}
        label={(
          <>
            {SORT_LABELS[sort]}
            {sort !== "random" && (order === "desc" ? <ArrowDown size={12} /> : <ArrowUp size={12} />)}
            <ChevronDown size={12} />
          </>
        )}
        items={sortItems}
        value={sort}
        onChange={setSort}
      />
      <ArtworkFilter />
      <LayoutToggle />
    </TopbarLayout>
  );
}
