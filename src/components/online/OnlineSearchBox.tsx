import { Search, X } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { CMD, call } from "../../lib/ipc";
import { addCondition, emptySearch, field, rankAuthors, type Condition } from "../../lib/onlineSearch";
import { useUi } from "../../stores/ui";
import type { OnlineUserPage } from "../../types/ipc";
import { useOnlineAuth } from "./OnlineAuth";
import "./OnlineSearchBox.css";

type Suggestion = { item: Condition; detail?: string | null };
const cache = new Map<string, { until: number; rows: Suggestion[] }>();

export function OnlineSearchBox({ formId }: { formId: string }) {
  const query = useUi((s) => s.onlineQuery);
  const submit = useUi((s) => s.submitOnlineQuery);
  const session = useUi((s) => s.onlineSession);
  const match = useUi((s) => s.onlineAuthorMatch);
  const { hasToken } = useOnlineAuth();
  const [conditions, setConditions] = useState(query.conditions);
  const [text, setText] = useState(query.keyword);
  const [focused, setFocused] = useState(false);
  const [composing, setComposing] = useState(false);
  const [closed, setClosed] = useState(false);
  const [index, setIndex] = useState(-1);
  const [result, setResult] = useState<{ key: string; rows: Suggestion[]; failed?: boolean }>();
  const input = useRef<HTMLInputElement>(null);
  const list = useId();
  const current = field(text);
  const word = current?.name;
  const kind = current?.kind;
  const uid = current?.kind === "author" ? current.id : undefined;
  const key = JSON.stringify([session, match, kind, word]);
  const open = Boolean(focused && current && !composing && !closed && !uid);
  const invalid = current && (!word || uid === 0);
  const rows = result?.key === key ? result.rows : [];
  const selected = rows[index];

  useEffect(() => {
    setConditions(query.conditions);
    setText(query.keyword);
    setIndex(-1);
    setClosed(true);
  }, [query]);

  useEffect(() => {
    setIndex(-1);
    if (!open || !word || !hasToken || uid !== undefined) return;
    const hit = cache.get(key);
    if (hit && hit.until > Date.now()) {
      setResult({ key, rows: hit.rows });
      return;
    }
    let stale = false;
    const timer = window.setTimeout(async () => {
      try {
        const suggestions: Suggestion[] = kind === "author"
          ? rankAuthors((await call<OnlineUserPage>(CMD.onlineSearchUsers, { word })).items, word, match)
            .slice(0, 6).map((user) => ({
              item: { kind: "author", name: user.name, id: user.user_id }, detail: "UID " + user.user_id,
            }))
          : (await call<[string, string | null][]>(CMD.onlineTagSuggestions, { word }))
            .map(([name, detail]) => ({ item: { kind: "tag", name }, detail }));
        if (stale) return;
        cache.set(key, { until: Date.now() + 300000, rows: suggestions });
        if (cache.size > 100) cache.delete(cache.keys().next().value!);
        setResult({ key, rows: suggestions });
      } catch {
        if (!stale) setResult({ key, rows: [], failed: true });
      }
    }, kind === "author" ? 350 : 250);
    // 关闭、换词或换账号后，即使上一请求晚到也不能覆盖当前候选。
    return () => { stale = true; window.clearTimeout(timer); };
  }, [key, kind, word, open, hasToken, match, uid]);

  useEffect(() => {
    if (open && selected) document.getElementById(list + index)?.scrollIntoView({ block: "nearest" });
  }, [index, list, open, selected]);

  function confirm(item: Condition) {
    setConditions(addCondition(conditions, item));
    setText("");
    setIndex(-1);
    input.current?.focus();
  }

  function remove(i: number) {
    setConditions(conditions.filter((_, j) => j !== i));
    input.current?.focus();
  }

  const hint = !word ? (kind === "tag" ? "请输入标签" : "请输入作者名或 UID")
    : uid === 0 ? "请输入有效的 UID" : !hasToken ? "登录后可获取候选"
    : result?.key !== key ? "正在查找…" : result.failed ? "候选加载失败，可按回车直接搜索" : "没有候选，可按回车直接搜索";

  return (
    <form id={formId} className="toolbar-search-form online-query" onSubmit={(e) => {
      e.preventDefault();
      if (composing) return;
      if (open && selected) { confirm(selected.item); return; }
      if (invalid) {
        setClosed(false);
        input.current?.focus();
        return;
      }
      submit({ conditions: current ? addCondition(conditions, current) : conditions, keyword: current ? "" : text.trim() });
      setClosed(true);
    }}>
      <div className="box-input query-editor">
        <Search size={15} aria-hidden />
        {conditions.length > 0 && <div className="query-chips">
          {conditions.map((c, i) => (
            <button key={i} type="button" title={c.kind === "author" && c.id ? c.name + " · UID " + c.id : c.name} aria-label={"移除 " + c.name} onClick={() => remove(i)}>
              <span className="truncate-1">{c.kind === "tag" ? "#" : "@"}{c.name}</span><X size={12} />
            </button>
          ))}
        </div>}
        <input ref={input} role="combobox" autoComplete="off" aria-label="搜索作品、标签或作者"
          aria-expanded={open} aria-controls={open ? list : undefined} aria-autocomplete="list"
          aria-activedescendant={open && selected ? list + index : undefined}
          value={text} placeholder={conditions.length ? "追加条件" : "搜索作品、#标签、@作者"}
          onFocus={() => { setFocused(true); setClosed(false); }} onBlur={() => { setFocused(false); setIndex(-1); }}
          onChange={(e) => { setText(e.target.value); setClosed(false); setIndex(-1); }}
          onCompositionStart={() => setComposing(true)} onCompositionEnd={() => setComposing(false)}
          onKeyDown={(e) => {
            if (composing || e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
            if (e.key === "Escape" && open) {
              e.preventDefault(); e.stopPropagation(); setClosed(true); setIndex(-1);
            } else if (open && rows.length && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
              e.preventDefault();
              setIndex(e.key === "ArrowDown" ? (index + 1) % rows.length : index <= 0 ? rows.length - 1 : index - 1);
            } else if (e.key === "Enter" && open && selected) {
              e.preventDefault(); confirm(selected.item);
            } else if (e.key === "Tab" && !e.shiftKey && current && word && uid !== 0) {
              e.preventDefault(); confirm(open && selected ? selected.item : current);
            } else if (e.key === "Backspace" && !text && conditions.length && !e.repeat) {
              e.preventDefault(); remove(conditions.length - 1);
            }
          }} />
        {(conditions.length > 0 || text) && <button type="button" aria-label="清除搜索" onClick={() => {
          setConditions([]); setText(""); submit(emptySearch); input.current?.focus();
        }}><X size={15} /></button>}
      </div>
      {open && <div className="query-menu" onMouseDown={(e) => e.preventDefault()}>
        <div role="listbox" id={list}>
          {!rows.length && <p role="status">{hint}</p>}
          {rows.map(({ item, detail }, i) => (
            <div role="option" key={i} id={list + i} aria-selected={index === i}
              onMouseMove={() => setIndex(i)} onClick={() => confirm(item)}>
              <span>{kind === "tag" ? "#" : "@"}</span>
              <span className="truncate-1 flex-1">{item.name}</span>
              <small className="truncate-1">{detail}</small>
            </div>
          ))}
        </div>
        <footer>↑ ↓ 选择　Enter 确认或搜索　Tab 补全　Esc 关闭</footer>
      </div>}
    </form>
  );
}
