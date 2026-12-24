import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { FileId, OpenedFile, Startup, TabId } from "../domain/types";
import type { SessionPayload } from "./session";

export type ReadResult = { kind: "ok"; content: string } | { kind: "missing" } | { kind: "failed"; message: string };

type ReadErrorPayload = { kind: "missing" } | { kind: "failed"; message: string };

/** 現在のタブとファイル。再読み込みの後も、起動時ではなく現在の状態を返す */
export const getStartup = (): Promise<Startup> => invoke("get_startup");

/** `recursive` はディレクトリを Markdown ファイルに展開するときの再帰指定。タブが閉じられていれば null */
export const openPaths = (baseDir: string, paths: string[], recursive: boolean, tabId: TabId): Promise<OpenedFile[] | null> =>
  invoke("open_paths", { baseDir, paths, recursive, tabId });

/** 絶対パスのファイルを新しいタブで開く。開けるファイルがなければ、タブを作らずに null */
export const openPathsInNewTab = (paths: string[]): Promise<OpenFilesEvent | null> => invoke("open_paths_in_new_tab", { paths });

/** タブからファイルを外す。どのタブも持たなくなったときだけ、Rust が登録と監視を解除する */
export const closeFiles = (tabId: TabId, ids: FileId[]): Promise<void> => invoke("close_files", { tabId, ids });

/** Rust が名前と id を決めてタブを作る */
export const createTab = (): Promise<{ id: TabId; title: string }> => invoke("create_tab");

export type RenameTabResult = { kind: "ok"; title: string } | { kind: "missing" } | { kind: "empty" } | { kind: "duplicate" };

/** タブの title を変える。id は変わらない */
export const renameTab = async (tabId: TabId, title: string): Promise<RenameTabResult> => {
  try {
    return { kind: "ok", title: await invoke<string>("rename_tab", { tabId, title }) };
  } catch (error) {
    const kind = (error as { kind?: unknown } | null)?.kind;
    if (kind === "missing" || kind === "empty" || kind === "duplicate") return { kind };
    throw error;
  }
};

/** タブを閉じ、監視パターンと閉じた履歴を消す。`activeTabId` は閉じた後に選択するタブ。最後の1つは閉じずに false */
export const closeTab = (tabId: TabId, activeTabId: TabId): Promise<boolean> => invoke("close_tab", { tabId, activeTabId });

export const saveSession = (session: SessionPayload): Promise<void> => invoke("save_session", { ...session });

export const readMarkdown = async (id: FileId): Promise<ReadResult> => {
  try {
    return { kind: "ok", content: await invoke<string>("read_markdown", { id }) };
  } catch (error) {
    const payload = error as ReadErrorPayload;
    return payload.kind === "missing" ? { kind: "missing" } : { kind: "failed", message: payload.message ?? String(error) };
  }
};

export type OpenFilesEvent = {
  files: OpenedFile[];
  tabId: TabId;
  tabTitle: string;
  select: boolean;
  /** 通知の元になった起動の argv と cwd。監視パターンによる自動追加では null */
  launch: [argv: string[], cwd: string] | null;
};

/** 通知が届く前に追加先のタブを閉じた起動を、Rust でもう一度処理する */
export const relaunch = (launch: NonNullable<OpenFilesEvent["launch"]>): Promise<OpenFilesEvent | null> => invoke("relaunch", { launch });

export type ReadBytesResult = { kind: "ok"; bytes: Uint8Array } | { kind: "missing" } | { kind: "failed"; message: string };

export const readBytes = async (id: FileId): Promise<ReadBytesResult> => {
  try {
    return { kind: "ok", bytes: new Uint8Array(await invoke<ArrayBuffer>("read_bytes", { id })) };
  } catch (error) {
    const payload = error as ReadErrorPayload;
    return payload.kind === "missing" ? { kind: "missing" } : { kind: "failed", message: payload.message ?? String(error) };
  }
};

/** ファイル `id` の Markdown 内の画像参照を絶対パスに解決する。見つからなければ null */
export const resolveMarkdownImage = (id: FileId, reference: string): Promise<string | null> => invoke("resolve_markdown_image", { id, reference });

export const onOpenFiles = (handler: (event: OpenFilesEvent) => void): Promise<UnlistenFn> =>
  listen<OpenFilesEvent>("open-files", (event) => handler(event.payload));

export const onFileChanged = (handler: (id: FileId) => void): Promise<UnlistenFn> =>
  listen<{ id: FileId }>("file-changed", (event) => handler(event.payload.id));
