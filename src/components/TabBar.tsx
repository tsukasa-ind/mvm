import { type KeyboardEvent, useEffect, useRef, useState } from "react";
import type { Tab, TabId } from "../domain/types";
import { menuAnchor } from "../lib/menuAnchor";
import { decideRename, type RenameEvent } from "../lib/tabTitle";
import { ContextMenu, ContextMenuItem, useContextMenu } from "./ContextMenu";

type Props = {
  tabs: Tab[];
  activeTabId: TabId;
  onSelect: (id: TabId) => void;
  onClose: (id: TabId) => void;
  onRename: (id: TabId, title: string) => void;
};

type EditorProps = {
  title: string;
  className: string;
  onCommit: (title: string) => void;
  /** 編集の終了。`byKeyboard` ならフォーカスをタブへ戻す */
  onEnd: (byKeyboard: boolean) => void;
};

const TitleEditor = ({ title, className, onCommit, onEnd }: EditorProps) => {
  const [draft, setDraft] = useState(title);
  const inputRef = useRef<HTMLInputElement>(null);
  const settled = useRef(false);

  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
  }, []);

  /** 編集を終えたら true */
  const handle = (event: RenameEvent): boolean => {
    const decision = decideRename(settled.current, event);
    if (decision === "continue") return false;
    settled.current = true;
    if (decision === "commit") onCommit(draft);
    onEnd(event.type === "keydown");
    return true;
  };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    const { key, keyCode, nativeEvent } = event;
    if (!handle({ type: "keydown", key, keyCode, isComposing: nativeEvent.isComposing })) return;
    // フォーカスを戻したタブのボタンが、同じ Enter で押されないようにする
    event.preventDefault();
    event.stopPropagation();
  };

  return (
    <div className="relative">
      {/* 入力欄の幅を文字の幅に合わせる。確定時に幅が変わると、隣のタブが動いて、確定の原因になったクリックが外れる */}
      <span aria-hidden="true" className={`invisible block whitespace-pre ${className}`}>
        {draft || " "}
      </span>
      <input
        ref={inputRef}
        type="text"
        aria-label="タブ名"
        value={draft}
        onChange={(event) => setDraft(event.target.value)}
        onKeyDown={onKeyDown}
        onBlur={() => handle({ type: "blur" })}
        className={`absolute inset-0 w-full bg-white outline-2 -outline-offset-2 outline-blue-500 dark:bg-neutral-950 ${className}`}
      />
    </div>
  );
};

/** タブが1つだけのときは表示しない (追加はヘッダーのボタン) */
export const TabBar = ({ tabs, activeTabId, onSelect, onClose, onRename }: Props) => {
  const [editingId, setEditingId] = useState<TabId | null>(null);
  const refocusId = useRef<TabId | null>(null);
  const buttons = useRef(new Map<TabId, HTMLButtonElement>());

  const { menu, menuRef, open: openMenu, close: closeMenu } = useContextMenu<TabId>((id) => buttons.current.get(id)?.focus());

  // 対象のタブが閉じられたか、タブバーが非表示になったら、入力を捨てて編集を終え、メニューを閉じる
  const isShown = (id: TabId) => tabs.length > 1 && tabs.some((tab) => tab.id === id);
  if (editingId !== null && !isShown(editingId)) setEditingId(null);
  if (menu !== null && !isShown(menu.target)) closeMenu();

  // キーボードで開いたメニューの項目を、そのまま Enter で選べるようにする
  useEffect(() => {
    if (menu !== null) menuRef.current?.querySelector("button")?.focus();
  }, [menu, menuRef]);

  useEffect(() => {
    if (editingId !== null || refocusId.current === null) return;
    buttons.current.get(refocusId.current)?.focus();
    refocusId.current = null;
  }, [editingId]);

  if (tabs.length <= 1) return null;
  return (
    <>
      <div
        role="tablist"
        aria-label="タブ"
        className="flex overflow-x-auto border-b border-neutral-200 bg-neutral-50 text-sm dark:border-neutral-800 dark:bg-neutral-900"
      >
        {tabs.map((tab) => {
          const active = tab.id === activeTabId;
          const titleClass = `max-w-48 truncate py-1.5 pr-1 pl-3 ${active ? "font-medium" : "text-neutral-600 dark:text-neutral-400"}`;
          return (
            <div
              key={tab.id}
              // 編集中は、貼り付けなどを選べる WebView 標準のメニューを残す
              onContextMenu={
                tab.id === editingId
                  ? undefined
                  : (event) => {
                      event.preventDefault();
                      openMenu(menuAnchor({ x: event.clientX, y: event.clientY }, event.currentTarget.getBoundingClientRect()), tab.id);
                    }
              }
              className={`group flex shrink-0 items-center border-r border-neutral-200 dark:border-neutral-800 ${active ? "bg-white dark:bg-neutral-950" : "hover:bg-neutral-100 dark:hover:bg-neutral-800/60"}`}
            >
              {tab.id === editingId ? (
                <TitleEditor
                  title={tab.title}
                  className={titleClass}
                  onCommit={(title) => onRename(tab.id, title)}
                  onEnd={(byKeyboard) => {
                    refocusId.current = byKeyboard ? tab.id : null;
                    setEditingId(null);
                  }}
                />
              ) : (
                <button
                  ref={(element) => {
                    if (element === null) buttons.current.delete(tab.id);
                    else buttons.current.set(tab.id, element);
                  }}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  onClick={(event) => {
                    // macOS の WebKit はクリックでボタンにフォーカスを移さないため、続けて F2 を使えるように移す
                    event.currentTarget.focus();
                    onSelect(tab.id);
                  }}
                  onDoubleClick={() => setEditingId(tab.id)}
                  onKeyDown={(event) => {
                    if (event.key !== "F2") return;
                    event.preventDefault();
                    setEditingId(tab.id);
                  }}
                  title={`${tab.title}\nダブルクリック、F2、右クリックのメニューで名前を変更`}
                  className={titleClass}
                >
                  {tab.title}
                </button>
              )}
              <button
                type="button"
                aria-label={`${tab.title} を閉じる`}
                // 編集中のタブを閉じるときは、入力欄の blur で名前を確定させない
                onMouseDown={tab.id === editingId ? (event) => event.preventDefault() : undefined}
                onClick={() => onClose(tab.id)}
                className="mr-1 rounded px-1 text-neutral-500 hover:bg-neutral-300 dark:hover:bg-neutral-700"
              >
                ×
              </button>
            </div>
          );
        })}
      </div>
      {menu !== null && (
        <ContextMenu ref={menuRef}>
          <ContextMenuItem onClick={() => setEditingId(menu.target)}>名前を変更</ContextMenuItem>
        </ContextMenu>
      )}
    </>
  );
};
