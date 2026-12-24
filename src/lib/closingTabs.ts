import type { TabId } from "../domain/types";
import type { OpenFilesEvent } from "./ipc";

export type ClosingTabs = {
  /** 閉じる処理中か、閉じ終えたタブ。閉じる操作をした順 */
  ids: () => TabId[];
  /** `request` で Rust のタブを閉じる。失敗したら開いているタブとして扱いに戻し、例外をそのまま投げる */
  close: (id: TabId, request: () => Promise<void>) => Promise<void>;
  /** 閉じられたか。閉じる処理中なら結果を待つ */
  isClosed: (id: TabId) => Promise<boolean>;
};

export const createClosingTabs = (): ClosingTabs => {
  // Rust は閉じたタブの id を再利用しないため、閉じ終えた id も残す
  const results = new Map<TabId, Promise<boolean>>();
  return {
    ids: () => [...results.keys()],
    close: async (id, request) => {
      let settle: (closed: boolean) => void = () => {};
      const result = new Promise<boolean>((resolve) => {
        settle = resolve;
      });
      results.set(id, result);
      try {
        await request();
        settle(true);
      } catch (error) {
        results.delete(id);
        settle(false);
        throw error;
      }
    },
    isClosed: async (id) => (await results.get(id)) ?? false,
  };
};

/**
 * `open-files` を反映できる形にする。追加先のタブが閉じられていたら、起動によるものは `relaunch` で処理し直し
 * (閉じたタブと同じ名前の新しいタブか、アクティブなタブに入る)、監視パターンによるものは捨てる (null)。
 */
export const redirectFromClosedTab = async (
  event: OpenFilesEvent,
  closing: ClosingTabs,
  relaunch: (launch: NonNullable<OpenFilesEvent["launch"]>) => Promise<OpenFilesEvent | null>,
): Promise<OpenFilesEvent | null> => {
  let current: OpenFilesEvent | null = event;
  while (current !== null && (await closing.isClosed(current.tabId))) {
    current = current.launch === null ? null : await relaunch(current.launch);
  }
  return current;
};
