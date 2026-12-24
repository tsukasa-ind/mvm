import { describe, expect, it } from "vitest";
import type { FileId, OpenedFile, Startup, TabId } from "../domain/types";
import { initialState, reducer } from "../state/reducer";
import type { OpenFilesEvent } from "./ipc";
import { createRestoreGate } from "./restoreGate";
import { toSessionPayload } from "./session";

/** 実行できる継続がなくなるまで待つ */
const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

describe("createRestoreGate", () => {
  it("復元前の処理を待たせ、復元後に呼び出し順で実行する", async () => {
    const gate = createRestoreGate();
    const order: number[] = [];
    const tasks = [1, 2, 3].map((n) => gate.run(async () => order.push(n)));
    await settle();
    expect(order).toEqual([]);
    gate.open();
    await Promise.all(tasks);
    expect(order).toEqual([1, 2, 3]);
  });

  it("復元後は待たせず、もう一度 open しても実行し直さない", async () => {
    const gate = createRestoreGate();
    gate.open();
    const order: number[] = [];
    await gate.run(async () => order.push(1));
    gate.open();
    await settle();
    expect(order).toEqual([1]);
  });

  it("1件の失敗は呼び出し元に返し、後続を止めない", async () => {
    const gate = createRestoreGate();
    const failed = expect(
      gate.run(async () => {
        throw new Error("ipc");
      }),
    ).rejects.toThrow("ipc");
    const next = gate.run(async () => "ok");
    gate.open();
    await failed;
    expect(await next).toBe("ok");
  });
});

describe("get_startup の応答より先に届いた open-files", () => {
  const MAIN = "main" as TabId;
  const SPEC = "spec" as TabId;
  const file = (name: string): OpenedFile => ({ id: name as FileId, path: `/d/${name}`, name });
  const event = (tabId: TabId, files: OpenedFile[], select = true): OpenFilesEvent => ({
    files,
    tabId,
    tabTitle: tabId,
    select,
    launch: select ? [["mvm"], "/d"] : null,
  });
  /** 応答を作った時点の状態。spec への起動を含まない */
  const startup: Startup = {
    tabs: [{ id: MAIN, title: "main", fileIds: [file("a.md").id], activeFileId: file("a.md").id }],
    activeTabId: MAIN,
    files: [file("a.md")],
  };

  /** `events` が届いた後に復元が終わる。`restored` が null なら復元に失敗する */
  const receiveBeforeStartup = async (events: OpenFilesEvent[], restored: Startup | null, gated = true) => {
    const gate = createRestoreGate();
    let state = initialState;
    const apply = async ({ files, tabId, tabTitle, select }: OpenFilesEvent) => {
      state = reducer(state, { type: "filesOpened", files, tabId, title: tabTitle, select });
    };
    const received = events.map((item) => (gated ? gate.run(() => apply(item)) : apply(item)));
    await settle();
    if (restored !== null) state = reducer(state, { type: "sessionRestored", ...restored });
    gate.open();
    await Promise.all(received);
    return toSessionPayload(state);
  };
  const main = { id: "main", title: "main", files: ["/d/a.md"], activeFile: "/d/a.md" };

  it("待たせないと、復元で起動のタブとファイルが失われる", async () => {
    const payload = await receiveBeforeStartup([event(SPEC, [file("b.md")])], startup, false);
    expect(payload).toEqual({ activeTabId: "main", tabs: [main] });
  });

  it("起動のタブとファイル、監視パターンによる追加が復元後に残る", async () => {
    const payload = await receiveBeforeStartup([event(MAIN, [file("new.md")], false), event(SPEC, []), event(SPEC, [file("b.md")])], startup);
    expect(payload).toEqual({
      activeTabId: "spec",
      tabs: [
        { ...main, files: ["/d/a.md", "/d/new.md"] },
        { id: "spec", title: "spec", files: ["/d/b.md"], activeFile: "/d/b.md" },
      ],
    });
  });

  it("応答に既に含まれる内容を反映しても、タブとファイルは重複しない", async () => {
    const payload = await receiveBeforeStartup([event(MAIN, [file("a.md")])], startup);
    expect(payload).toEqual({ activeTabId: "main", tabs: [main] });
  });

  it("復元に失敗しても、届いた起動を反映する", async () => {
    const payload = await receiveBeforeStartup([event(SPEC, [file("b.md")])], null);
    expect(payload.tabs[1]).toEqual({ id: "spec", title: "spec", files: ["/d/b.md"], activeFile: "/d/b.md" });
  });
});
