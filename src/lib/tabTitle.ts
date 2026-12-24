import type { Tab, TabId } from "../domain/types";

export type TitleCheck = { kind: "ok"; title: string } | { kind: "unchanged" } | { kind: "empty" } | { kind: "missing" } | { kind: "duplicate"; title: string };

/** タブ `id` の title を `input` に変えられるかを判定する。`--tab` の解決先が一意になるよう、他のタブと同じ title は拒否する */
export const checkTabTitle = (tabs: Tab[], id: TabId, input: string): TitleCheck => {
  const title = input.trim();
  const tab = tabs.find((candidate) => candidate.id === id);
  if (tab === undefined) return { kind: "missing" };
  if (title === "") return { kind: "empty" };
  if (title === tab.title) return { kind: "unchanged" };
  if (tabs.some((candidate) => candidate.title === title)) return { kind: "duplicate", title };
  return { kind: "ok", title };
};

export type RenameEvent = { type: "keydown"; key: string; isComposing: boolean; keyCode: number } | { type: "blur" };

/**
 * 名前の入力欄のイベントで、編集を確定・取り消し・継続のどれにするか。
 * `settled` は確定・取り消しが済んだか。済んだ後に入力欄が外れて発生する blur では何もしない。
 * WebKit は変換を終えるキーの keydown を compositionend の後に発火し、isComposing が false になるため、keyCode 229 も見る。
 */
export const decideRename = (settled: boolean, event: RenameEvent): "commit" | "cancel" | "continue" => {
  if (settled) return "continue";
  if (event.type === "blur") return "commit";
  if (event.isComposing || event.keyCode === 229) return "continue";
  if (event.key === "Enter") return "commit";
  if (event.key === "Escape") return "cancel";
  return "continue";
};
