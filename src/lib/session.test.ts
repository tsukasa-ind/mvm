import { describe, expect, it } from "vitest";
import type { FileId, OpenedFile, TabId } from "../domain/types";
import { initialState, reducer } from "../state/reducer";
import { needsSave, toSessionPayload } from "./session";

const file = (name: string): OpenedFile => ({ id: name as FileId, path: `/d/${name}`, name });

describe("toSessionPayload", () => {
  it("ファイルを id ではなくパスで保存する", () => {
    let state = reducer(initialState, { type: "filesOpened", files: [file("a.md"), file("b.md")] });
    state = reducer(state, { type: "fileSelected", id: "a.md" as FileId });
    expect(toSessionPayload(state)).toEqual({
      activeTabId: "main",
      tabs: [{ id: "main", title: "main", files: ["/d/a.md", "/d/b.md"], activeFile: "/d/a.md" }],
    });
  });

  it("改名したタブは id を変えずに title を保存する", () => {
    const state = reducer(initialState, { type: "tabRenamed", id: "main" as TabId, title: "design" });
    expect(toSessionPayload(state).tabs).toEqual([{ id: "main", title: "design", files: [], activeFile: null }]);
  });

  it("ファイルがないときは activeFile が null", () => {
    expect(toSessionPayload(initialState).tabs[0]?.activeFile).toBeNull();
  });
});

describe("needsSave", () => {
  const last = { serialized: "a", request: 1 };

  it("復元が終わるまでは、内容や保存要求が変わっても保存しない", () => {
    expect(needsSave(false, { serialized: "b", request: 2 }, null)).toBe(false);
    expect(needsSave(false, { serialized: "b", request: 2 }, last)).toBe(false);
  });

  it("復元後の最初の1回は保存する", () => {
    expect(needsSave(true, { serialized: "a", request: 0 }, null)).toBe(true);
  });

  it("内容が同じでも、新しい保存要求があれば保存する", () => {
    expect(needsSave(true, { serialized: "a", request: 2 }, last)).toBe(true);
  });

  it("内容が変われば保存する", () => {
    expect(needsSave(true, { serialized: "b", request: 1 }, last)).toBe(true);
  });

  it("内容も保存要求も同じなら保存しない", () => {
    expect(needsSave(true, { serialized: "a", request: 1 }, last)).toBe(false);
  });
});
