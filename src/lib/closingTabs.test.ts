import { describe, expect, it, vi } from "vitest";
import type { TabId } from "../domain/types";
import { createClosingTabs, redirectFromClosedTab } from "./closingTabs";
import type { OpenFilesEvent } from "./ipc";

const SPEC = "spec" as TabId;
const event = (tabId: string, launch: OpenFilesEvent["launch"]): OpenFilesEvent => ({
  files: [],
  tabId: tabId as TabId,
  tabTitle: "spec",
  select: launch !== null,
  launch,
});
const LAUNCH: NonNullable<OpenFilesEvent["launch"]> = [["mvm", "--tab", "spec", "new.md"], "/d"];

const deferred = () => {
  let resolve: (closed: boolean) => void = () => {};
  let reject: (error: Error) => void = () => {};
  const promise = new Promise<boolean>((onResolve, onReject) => {
    resolve = onResolve;
    reject = onReject;
  });
  return { promise, resolve, reject };
};

describe("redirectFromClosedTab", () => {
  it("開いているタブへの通知はそのまま返す", async () => {
    const relaunch = vi.fn();
    const opened = event("spec", LAUNCH);
    expect(await redirectFromClosedTab(opened, createClosingTabs(), relaunch)).toBe(opened);
    expect(relaunch).not.toHaveBeenCalled();
  });

  it("閉じる処理中のタブへの起動は、閉じ終えてから処理し直す", async () => {
    const closing = createClosingTabs();
    const request = deferred();
    const closed = closing.close(SPEC, () => request.promise);
    const reopened = event("spec-2", LAUNCH);
    const relaunch = vi.fn(async () => reopened);
    const result = redirectFromClosedTab(event("spec", LAUNCH), closing, relaunch);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(relaunch).not.toHaveBeenCalled();
    request.resolve(true);
    await closed;
    expect(await result).toBe(reopened);
    expect(relaunch).toHaveBeenCalledExactlyOnceWith(LAUNCH);
  });

  it("閉じた後に届いた自動追加は捨てる", async () => {
    const closing = createClosingTabs();
    await closing.close(SPEC, async () => true);
    expect(await redirectFromClosedTab(event("spec", null), closing, vi.fn())).toBeNull();
  });

  it("Rust が閉じるのを拒否したら、開いているタブとして通知を反映する", async () => {
    const closing = createClosingTabs();
    expect(await closing.close(SPEC, async () => false)).toBe(false);
    const added = event("spec", null);
    expect(await redirectFromClosedTab(added, closing, vi.fn())).toBe(added);
    expect(closing.ids()).toEqual([]);
  });

  it("閉じる処理に失敗したら、開いているタブとして通知を反映し、もう一度閉じられる", async () => {
    const closing = createClosingTabs();
    const request = deferred();
    const closed = closing.close(SPEC, () => request.promise);
    const added = event("spec", null);
    const result = redirectFromClosedTab(added, closing, vi.fn());
    request.reject(new Error("ipc"));
    await expect(closed).rejects.toThrow("ipc");
    expect(await result).toBe(added);
    expect(closing.ids()).toEqual([]);
    await closing.close(SPEC, async () => true);
    expect(await closing.isClosed(SPEC)).toBe(true);
  });
});
