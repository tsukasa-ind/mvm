import { describe, expect, it } from "vitest";
import { menuAnchor } from "./menuAnchor";

describe("menuAnchor", () => {
  const rect = { left: 100, top: 0, right: 180, bottom: 32 };

  it("要素の上 (境界を含む) ならポインタの位置で開く", () => {
    expect(menuAnchor({ x: 120, y: 10 }, rect)).toEqual({ x: 120, y: 10 });
    expect(menuAnchor({ x: 180, y: 32 }, rect)).toEqual({ x: 180, y: 32 });
  });

  it("要素の外なら要素の左下で開く", () => {
    expect(menuAnchor({ x: 0, y: 0 }, rect)).toEqual({ x: 100, y: 32 });
    expect(menuAnchor({ x: 120, y: 400 }, rect)).toEqual({ x: 100, y: 32 });
  });
});
