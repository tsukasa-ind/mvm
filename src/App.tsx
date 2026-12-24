import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useReducer, useRef, useState } from "react";
import { DocumentToolbar } from "./components/DocumentToolbar";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { FindBar } from "./components/FindBar";
import { Sidebar } from "./components/Sidebar";
import { TabBar } from "./components/TabBar";
import { VIEWER_SCROLL_ID } from "./components/TocPanel";
import { Viewer } from "./components/Viewer";
import type { FileId, OpenedFile, TabId } from "./domain/types";
import { createClosingTabs, redirectFromClosedTab } from "./lib/closingTabs";
import {
  type OpenFilesEvent,
  closeFiles,
  closeTab,
  createTab,
  getStartup,
  onFileChanged,
  onOpenFiles,
  openPaths,
  openPathsInNewTab,
  readBytes,
  readMarkdown,
  relaunch,
  renameTab,
  saveSession,
} from "./lib/ipc";
import { createRestoreGate } from "./lib/restoreGate";
import { type SessionSnapshot, needsSave, toSessionPayload } from "./lib/session";
import { useScrollMemory } from "./lib/scrollMemory";
import { useSettings } from "./lib/settings";
import { checkTabTitle } from "./lib/tabTitle";
import { useTheme } from "./lib/theme";
import { initialState, reducer } from "./state/reducer";

const THEME_LABEL = { system: "自動", light: "ライト", dark: "ダーク" } as const;
const SESSION_SAVE_DELAY_MS = 300;

const errorMessage = (error: unknown): string => (error instanceof Error ? error.message : String(error));

export const App = () => {
  const [state, dispatch] = useReducer(reducer, initialState);
  const { mode, cycle } = useTheme();
  const { settings, update: updateSettings } = useSettings();
  const [raw, setRaw] = useState(false);
  const [restored, setRestored] = useState(false);
  // 監視パターンは Rust だけが持ち、増えても state は変わらない。起動を反映するたびに増やして保存を求める
  const [saveRequest, setSaveRequest] = useState(0);
  const [dragging, setDragging] = useState(false);
  // 文書内検索。focusSeq は Ctrl+F のたびに増やし、開いたままでも入力欄へフォーカスを戻す
  const [find, setFind] = useState({ open: false, focusSeq: 0, query: "" });
  // ファイル操作や起動処理の失敗を、表示領域の上に知らせる
  const [appError, setAppError] = useState<string | null>(null);
  // 非同期のコールバックから、最新のアクティブなタブとタブ一覧を参照する
  const stateRef = useRef(state);
  stateRef.current = state;
  const scrollRef = useRef<HTMLElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  // ファイルごとにスクロール位置を覚える (フック呼び出しは早期 return より前に置く)
  useScrollMemory(scrollRef, contentRef, state.tabs.find((candidate) => candidate.id === state.activeTabId)?.activeFileId ?? null);
  // 同一ファイルの読み込みが重なったとき、最後に発行した結果だけを採用する
  const latestRequest = useRef(new Map<FileId, number>());
  const requestSeq = useRef(0);

  // xlsx はバイト列で読み、それ以外 (Markdown) は文字列で読む
  const binaryIds = useRef(new Set<FileId>());
  const track = useCallback((files: OpenedFile[]) => {
    for (const file of files) {
      if (/\.xlsx$/i.test(file.name)) binaryIds.current.add(file.id);
      else binaryIds.current.delete(file.id);
    }
  }, []);

  const load = useCallback(async (id: FileId) => {
    const seq = ++requestSeq.current;
    latestRequest.current.set(id, seq);
    const binary = binaryIds.current.has(id);
    const result = binary ? await readBytes(id) : await readMarkdown(id);
    if (latestRequest.current.get(id) !== seq) return;
    switch (result.kind) {
      case "ok":
        if ("bytes" in result) dispatch({ type: "fileLoadedBinary", id, bytes: result.bytes });
        else dispatch({ type: "fileLoaded", id, content: result.content });
        break;
      case "missing":
        dispatch({ type: "fileMissing", id });
        break;
      case "failed":
        dispatch({ type: "fileFailed", id, message: result.message });
        break;
    }
  }, []);

  // ファイルが空でも、タブの作成と選択は反映する (--tab だけを指定した起動など)
  const openFiles = useCallback(
    (files: OpenedFile[], tabId: TabId, { select = true, title }: { select?: boolean; title?: string } = {}) => {
      track(files);
      dispatch({ type: "filesOpened", files, tabId, title, select });
      for (const file of files) void load(file.id);
    },
    [load, track],
  );

  const [closingTabs] = useState(createClosingTabs);
  const receiveOpenFiles = useCallback(
    async (received: OpenFilesEvent) => {
      const event = await redirectFromClosedTab(received, closingTabs, relaunch);
      if (event === null) return;
      openFiles(event.files, event.tabId, { select: event.select, title: event.tabTitle });
      if (event.launch !== null) setSaveRequest((current) => current + 1);
    },
    [closingTabs, openFiles],
  );

  /** タブが閉じられていれば null */
  const openIntoTab = useCallback(
    async (baseDir: string, paths: string[], recursive: boolean, tabId: TabId, select = true) => {
      const files = await openPaths(baseDir, paths, recursive, tabId);
      // Rust で登録した後に閉じられた場合も、応答でタブを作り直さない
      if (files === null || (await closingTabs.isClosed(tabId))) return null;
      if (files.length > 0) openFiles(files, tabId, { select });
      return files;
    },
    [closingTabs, openFiles],
  );

  // effect ではなくコンポーネントごとに持つ。StrictMode の再マウントの前に届いた通知も、再マウント後の復元を待って反映する
  const [restoreGate] = useState(createRestoreGate);
  useEffect(() => {
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    const errors: string[] = [];

    // 1つのリスナーの登録に失敗しても、残りの登録とセッションの復元は続ける。
    // 登録できたものは、アンマウント済みなら即座に、そうでなければ cleanup で必ず解除する
    const register = async (label: string, subscribe: () => Promise<() => void>) => {
      try {
        const unlisten = await subscribe();
        if (disposed) unlisten();
        else unlisteners.push(unlisten);
      } catch (error) {
        errors.push(`${label}: ${errorMessage(error)}`);
      }
    };

    const setup = async () => {
      await register("ファイルを開くイベントの登録", () =>
        onOpenFiles(async (event) => {
          try {
            await restoreGate.run(() => receiveOpenFiles(event));
          } catch (error) {
            setAppError(`ファイルを開けません: ${errorMessage(error)}`);
          }
        }),
      );
      await register("ファイル変更の監視の登録", () => onFileChanged((id) => void load(id)));
      await register("ドラッグ&ドロップの登録", () =>
        getCurrentWebview().onDragDropEvent(async (event) => {
          switch (event.payload.type) {
            case "enter":
            case "over":
              setDragging(true);
              break;
            case "leave":
              setDragging(false);
              break;
            case "drop": {
              setDragging(false);
              // ディレクトリのドロップは配下の Markdown を再帰的に開く
              const tabId = stateRef.current.activeTabId;
              try {
                await openIntoTab("/", event.payload.paths, true, tabId);
              } catch (error) {
                setAppError(`ドロップしたファイルを開けません: ${errorMessage(error)}`);
              }
              break;
            }
          }
        }),
      );
      if (disposed) return;

      // リスナー登録後に取得する。起動引数のファイルを取りこぼさない。
      // StrictMode の再マウントで2回呼ばれても、Rust は現在の状態を返す
      try {
        const startup = await getStartup();
        if (disposed) return;
        track(startup.files);
        dispatch({ type: "sessionRestored", tabs: startup.tabs, activeTabId: startup.activeTabId, files: startup.files });
        for (const file of startup.files) void load(file.id);
        setRestored(true);
      } catch (error) {
        // restored は false のままにする。空の状態で保存済みセッションを上書きしないため
        errors.push(`セッションの復元: ${errorMessage(error)}`);
      }
      // 復元に失敗しても、待たせた通知は反映する。破棄済みなら、再マウント後の復元が開く
      if (!disposed) restoreGate.open();
    };
    void setup().finally(() => {
      if (!disposed && errors.length > 0) setAppError(`起動処理の一部に失敗しました。\n${errors.join("\n")}`);
    });

    return () => {
      disposed = true;
      for (const unlisten of unlisteners) unlisten();
    };
  }, [load, openIntoTab, receiveOpenFiles, restoreGate, track]);

  const lastSaved = useRef<SessionSnapshot | null>(null);
  useEffect(() => {
    const payload = toSessionPayload(state);
    const snapshot = { serialized: JSON.stringify(payload), request: saveRequest };
    if (!needsSave(restored, snapshot, lastSaved.current)) return;
    const timer = setTimeout(() => {
      lastSaved.current = snapshot;
      void saveSession(payload);
    }, SESSION_SAVE_DELAY_MS);
    return () => clearTimeout(timer);
  }, [state, restored, saveRequest]);

  const openRelative = useCallback(
    async (baseDir: string, path: string) => {
      // await 中にタブが切り替わっても、Rust に渡したタブと同じタブへ追加する
      const tabId = stateRef.current.activeTabId;
      await openIntoTab(baseDir, [path], false, tabId);
    },
    [openIntoTab],
  );

  const pickAndOpen = useCallback(
    async (directory: boolean) => {
      const selected = await open({
        multiple: !directory,
        directory,
        filters: directory ? undefined : [{ name: "Markdown / Excel", extensions: ["md", "markdown", "mdown", "mkd", "xlsx"] }],
      });
      if (selected === null) return;
      const paths = Array.isArray(selected) ? selected : [selected];
      const tabId = stateRef.current.activeTabId;
      await openIntoTab("/", paths, true, tabId);
    },
    [openIntoTab],
  );

  const toggleSidebar = useCallback(() => updateSettings((current) => ({ ...current, sidebarOpen: !current.sidebarOpen })), [updateSettings]);
  const showSidebar = useCallback(() => updateSettings((current) => (current.sidebarOpen ? current : { ...current, sidebarOpen: true })), [updateSettings]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey)) return;
      if (!event.shiftKey && event.key.toLowerCase() === "b") {
        event.preventDefault();
        toggleSidebar();
        return;
      }
      if (!event.shiftKey && !event.altKey && event.key.toLowerCase() === "f") {
        // WebView 組み込みの検索を出さないよう、モーダルの表示中も既定動作は止める
        event.preventDefault();
        // 拡大表示 (モーダル) の裏で検索バーを開かない
        if (document.querySelector("[role=dialog]") !== null) return;
        setFind((current) => ({ ...current, open: true, focusSeq: current.focusSeq + 1 }));
        return;
      }
      const { tabs, activeTabId } = stateRef.current;
      // Ctrl+Tab / Ctrl+PageDown で次のタブ、Ctrl+Shift+Tab / Ctrl+PageUp で前のタブ
      const step =
        event.key === "PageDown" || (event.key === "Tab" && !event.shiftKey) ? 1 : event.key === "PageUp" || (event.key === "Tab" && event.shiftKey) ? -1 : 0;
      if (step !== 0 && tabs.length > 1) {
        event.preventDefault();
        const index = tabs.findIndex((candidate) => candidate.id === activeTabId);
        const next = tabs[(index + step + tabs.length) % tabs.length];
        if (next !== undefined) dispatch({ type: "tabSelected", id: next.id });
        return;
      }
      // Ctrl+1..9 で N 番目のタブ
      const nth = /^[1-9]$/.test(event.key) ? tabs[Number(event.key) - 1] : undefined;
      if (nth !== undefined) {
        event.preventDefault();
        dispatch({ type: "tabSelected", id: nth.id });
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [toggleSidebar]);

  const close = useCallback(async (ids: FileId[]) => {
    const tabId = stateRef.current.activeTabId;
    dispatch({ type: "filesClosed", ids, tabId });
    await closeFiles(tabId, ids);
  }, []);

  const addTab = useCallback(async () => {
    try {
      const { id, title } = await createTab();
      dispatch({ type: "tabCreated", id, title });
    } catch (error) {
      setAppError(`タブを追加できませんでした: ${errorMessage(error)}`);
    }
  }, []);

  const rename = useCallback(async (id: TabId, input: string) => {
    const check = checkTabTitle(stateRef.current.tabs, id, input);
    const rejectDuplicate = (title: string) => setAppError(`タブ名「${title}」は別のタブで使われているため、変更しませんでした。`);
    if (check.kind === "duplicate") rejectDuplicate(check.title);
    if (check.kind !== "ok") return;
    try {
      // `--tab` は Rust が持つ title で解決するため、Rust で確定した title を表示に反映する
      const result = await renameTab(id, check.title);
      if (result.kind === "ok") dispatch({ type: "tabRenamed", id, title: result.title });
      else if (result.kind === "duplicate") rejectDuplicate(check.title);
    } catch (error) {
      setAppError(`タブ名を変更できませんでした: ${errorMessage(error)}`);
    }
  }, []);

  const openInNewTab = useCallback(
    async (paths: string[]) => {
      try {
        const opened = await openPathsInNewTab(paths);
        if (opened !== null) await receiveOpenFiles(opened);
        const unavailable = paths.length - (opened?.files.length ?? 0);
        if (unavailable > 0) setAppError(`新規タブで開く: ${unavailable} 件のファイルを開けませんでした。`);
      } catch (error) {
        setAppError(`新規タブで開く: ${errorMessage(error)}`);
      }
    },
    [receiveOpenFiles],
  );

  const addToTab = useCallback(
    async (paths: string[], tabId: TabId) => {
      try {
        const files = await openIntoTab("/", paths, false, tabId, false);
        if (files === null) return;
        const unavailable = paths.length - files.length;
        if (unavailable > 0) setAppError(`別のタブへ追加: ${unavailable} 件のファイルを開けませんでした。`);
      } catch (error) {
        setAppError(`別のタブへ追加: ${errorMessage(error)}`);
      }
    },
    [openIntoTab],
  );

  const removeTab = useCallback(
    async (id: TabId) => {
      // 処理中のものも閉じ終えた状態で判定する。続けて閉じても最後の1つを残し、同じタブを二重に閉じない
      const remaining = closingTabs.ids().reduce((current, closing) => reducer(current, { type: "tabClosed", id: closing }), stateRef.current);
      const next = reducer(remaining, { type: "tabClosed", id });
      if (next === remaining) return;
      try {
        // Rust で閉じてから表示に反映する。失敗したらタブは残り、もう一度閉じられる
        const closed = await closingTabs.close(id, () => closeTab(id, next.activeTabId));
        if (closed) dispatch({ type: "tabClosed", id });
        else setAppError("最後の1つのタブは閉じられません。");
      } catch (error) {
        setAppError(`タブを閉じられませんでした: ${errorMessage(error)}`);
      }
    },
    [closingTabs],
  );

  const tab = state.tabs.find((candidate) => candidate.id === state.activeTabId) ?? state.tabs[0];
  if (tab === undefined) return null;
  const activeEntry = tab.activeFileId === null ? null : (state.files[tab.activeFileId] ?? null);

  return (
    <div className="relative flex h-screen bg-white text-neutral-900 dark:bg-neutral-950 dark:text-neutral-100">
      <Sidebar
        tab={tab}
        otherTabs={state.tabs.filter((candidate) => candidate.id !== tab.id)}
        onAddToTab={(paths, tabId) => void addToTab(paths, tabId)}
        onOpenInNewTab={(paths) => void openInNewTab(paths)}
        files={state.files}
        onSelect={(id) => dispatch({ type: "fileSelected", id })}
        onClose={(ids) => void close(ids)}
        onOpenFiles={() => void pickAndOpen(false)}
        onOpenFolder={() => void pickAndOpen(true)}
        open={settings.sidebarOpen}
        onRequestOpen={showSidebar}
      />
      <div className="flex min-w-0 flex-1 flex-col">
        <TabBar
          tabs={state.tabs}
          activeTabId={state.activeTabId}
          onSelect={(id) => dispatch({ type: "tabSelected", id })}
          onClose={(id) => void removeTab(id)}
          onRename={(id, title) => void rename(id, title)}
        />
        <header className="flex items-center justify-between border-b border-neutral-200 px-4 py-2 text-sm dark:border-neutral-800">
          <div className="mr-4 flex min-w-0 items-center gap-2">
            <button
              type="button"
              onClick={toggleSidebar}
              aria-pressed={settings.sidebarOpen}
              aria-label="サイドバーを表示"
              title="サイドバーの表示/非表示 (Ctrl+B)"
              className="shrink-0 rounded px-2 py-1 hover:bg-neutral-200 dark:hover:bg-neutral-800"
            >
              ☰
            </button>
            <span className="truncate text-neutral-500" title={activeEntry?.file.path}>
              {activeEntry?.file.path ?? ""}
            </span>
          </div>
          <div className="flex shrink-0 items-center gap-2">
            <DocumentToolbar
              settings={settings}
              onChangeSettings={updateSettings}
              raw={raw}
              onToggleRaw={() => setRaw((current) => !current)}
              markdown={activeEntry?.status === "loaded" ? activeEntry.content : null}
            />
            <button type="button" onClick={() => void addTab()} title="タブを追加" className="rounded px-2 py-1 hover:bg-neutral-200 dark:hover:bg-neutral-800">
              ＋タブ
            </button>
            <button type="button" onClick={cycle} className="rounded px-2 py-1 hover:bg-neutral-200 dark:hover:bg-neutral-800">
              テーマ: {THEME_LABEL[mode]}
            </button>
          </div>
        </header>
        {appError !== null && (
          <div
            role="alert"
            className="flex items-start gap-2 border-b border-red-200 bg-red-50 px-4 py-2 text-sm text-red-700 dark:border-red-900 dark:bg-red-950 dark:text-red-300"
          >
            <p className="min-w-0 flex-1 whitespace-pre-wrap break-words">{appError}</p>
            <button
              type="button"
              onClick={() => setAppError(null)}
              aria-label="エラー表示を閉じる"
              className="shrink-0 rounded px-2 hover:bg-red-100 dark:hover:bg-red-900"
            >
              ×
            </button>
          </div>
        )}
        {find.open && (
          <FindBar
            rootRef={scrollRef}
            documentKey={`${tab.activeFileId ?? ""}:${raw}`}
            query={find.query}
            onQueryChange={(query) => setFind((current) => ({ ...current, query }))}
            focusSeq={find.focusSeq}
            unsupported={activeEntry?.status === "loadedBinary"}
            onClose={() => setFind((current) => ({ ...current, open: false }))}
          />
        )}
        <main ref={scrollRef} id={VIEWER_SCROLL_ID} tabIndex={-1} className="min-h-0 flex-1 overflow-y-auto outline-none">
          {/* xlsx の表示が高さいっぱいを使うため h-full に固定する。Markdown の内容の伸びは useScrollMemory が子要素で検知する */}
          <div ref={contentRef} className="h-full">
            <ErrorBoundary resetKey={tab.activeFileId ?? ""}>
              <Viewer entry={activeEntry} settings={settings} raw={raw} onOpenRelative={(baseDir, path) => void openRelative(baseDir, path)} />
            </ErrorBoundary>
          </div>
        </main>
      </div>
      {dragging && (
        <div className="pointer-events-none absolute inset-0 flex items-center justify-center border-4 border-dashed border-blue-500 bg-blue-500/10 text-xl text-blue-600 dark:text-blue-400">
          ここにドロップして開く
        </div>
      )}
    </div>
  );
};
