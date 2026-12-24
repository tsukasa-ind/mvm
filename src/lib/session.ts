import type { AppState } from "../domain/types";

/** Rust の `SessionTab` と対応。ファイルは id ではなくパスで保存する */
export type SessionTabPayload = {
  id: string;
  title: string;
  files: string[];
  activeFile: string | null;
};

export type SessionPayload = { tabs: SessionTabPayload[]; activeTabId: string };

export const toSessionPayload = (state: AppState): SessionPayload => ({
  activeTabId: state.activeTabId,
  tabs: state.tabs.map((tab) => ({
    id: tab.id,
    title: tab.title,
    files: tab.fileIds.flatMap((id) => {
      const entry = state.files[id];
      return entry === undefined ? [] : [entry.file.path];
    }),
    activeFile: tab.activeFileId === null ? null : (state.files[tab.activeFileId]?.file.path ?? null),
  })),
});

/** 保存した、または保存しようとしている内容。`request` は payload に現れない変更 (監視パターン) の保存を求めるたびに増える番号 */
export type SessionSnapshot = { serialized: string; request: number };

/** 保存が必要か。`last` は最後に保存したもので、まだ保存していなければ null */
export const needsSave = (restored: boolean, current: SessionSnapshot, last: SessionSnapshot | null): boolean =>
  // 復元が終わる前に保存すると、保存済みセッションを空の状態で上書きしてしまう
  restored && (last === null || current.serialized !== last.serialized || current.request !== last.request);
