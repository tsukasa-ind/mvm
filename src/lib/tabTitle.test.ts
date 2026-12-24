import { describe, expect, it } from "vitest";
import type { Tab, TabId } from "../domain/types";
import { checkTabTitle, decideRename, nextTabName, type RenameEvent } from "./tabTitle";

const tab = (id: string, title: string): Tab => ({ id: id as TabId, title, fileIds: [], activeFileId: null });
const SPEC = "spec" as TabId;

describe("checkTabTitle", () => {
  const tabs = [tab("main", "main"), tab("spec", "design")];

  it("前後の空白を除いた title を返す", () => {
    expect(checkTabTitle(tabs, SPEC, " 仕様 書 ")).toEqual({ kind: "ok", title: "仕様 書" });
  });

  it("空・変更なし・重複・存在しないタブを区別する", () => {
    expect(checkTabTitle(tabs, SPEC, " \t")).toEqual({ kind: "empty" });
    expect(checkTabTitle(tabs, SPEC, " design ")).toEqual({ kind: "unchanged" });
    expect(checkTabTitle(tabs, SPEC, " main ")).toEqual({ kind: "duplicate", title: "main" });
    expect(checkTabTitle(tabs, "x" as TabId, "y")).toEqual({ kind: "missing" });
  });

  it("title ではない id とは重複とみなさない", () => {
    expect(checkTabTitle(tabs, "main" as TabId, "spec")).toEqual({ kind: "ok", title: "spec" });
  });
});

describe("nextTabName", () => {
  it("既存の id・title・予約済みの名前を避ける", () => {
    expect(nextTabName([tab("main", "main")], [])).toBe("タブ 2");
    expect(nextTabName([tab("タブ 2", "design")], [])).toBe("タブ 3");
    expect(nextTabName([tab("main", "タブ 2")], [])).toBe("タブ 3");
    expect(nextTabName([tab("タブ 2", "タブ 3")], ["タブ 4"])).toBe("タブ 5");
  });
});

describe("decideRename", () => {
  const key = (name: string, overrides: { isComposing?: boolean; keyCode?: number } = {}): RenameEvent => ({
    type: "keydown",
    key: name,
    isComposing: false,
    keyCode: name === "Enter" ? 13 : 27,
    ...overrides,
  });

  it("Enter と blur で確定し、Esc で取り消す", () => {
    expect(decideRename(false, key("Enter"))).toBe("commit");
    expect(decideRename(false, { type: "blur" })).toBe("commit");
    expect(decideRename(false, key("Escape"))).toBe("cancel");
    expect(decideRename(false, key("a", { keyCode: 65 }))).toBe("continue");
  });

  it.each(["Enter", "Escape"])("変換中・変換を終える %s では編集を続ける", (name) => {
    expect(decideRename(false, key(name, { isComposing: true }))).toBe("continue");
    expect(decideRename(false, key(name, { keyCode: 229 }))).toBe("continue");
  });

  it("確定・取り消しの後の blur とキー入力では何もしない", () => {
    expect(decideRename(true, { type: "blur" })).toBe("continue");
    expect(decideRename(true, key("Enter"))).toBe("continue");
  });
});
