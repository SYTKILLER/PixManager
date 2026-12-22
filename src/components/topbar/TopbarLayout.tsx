import type { ReactNode } from "react";
import { Search, X } from "lucide-react";

import { IconButton } from "../ui";

interface TopbarLayoutProps {
  title: string;
  count?: string;
  back?: ReactNode;
  search?: ReactNode;
  children?: ReactNode;
}

export function TopbarLayout({ title, count, back, search, children }: TopbarLayoutProps) {
  return (
    <header className="page-topbar">
      <div className="page-topbar-heading">
        {back}
        <h1 className="truncate-1" title={title}>{title}</h1>
        {count && <span className="tabular-nums">{count}</span>}
      </div>
      {(search || children) && (
        <div className="page-topbar-tools">
          {search}
          {children}
        </div>
      )}
    </header>
  );
}

export function ToolbarSearch({ value, onChange, placeholder, label = placeholder, onClear }: {
  value: string;
  onChange: (value: string) => void;
  placeholder: string;
  label?: string;
  onClear?: () => void;
}) {
  return (
    <div className="toolbar-search">
      <Search size={16} aria-hidden="true" />
      <input
        type="search"
        className="box-input"
        value={value}
        onChange={(event) => onChange(event.currentTarget.value)}
        aria-label={label}
        placeholder={placeholder}
      />
      {value && onClear && (
        <IconButton className="toolbar-search-clear" label="清除搜索" onClick={onClear}>
          <X size={14} aria-hidden="true" />
        </IconButton>
      )}
    </div>
  );
}
