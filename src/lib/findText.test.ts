import { describe, expect, it } from "vitest";
import { findMatches, fold, type Segment } from "./findText";

const seg = (text: string, breakBefore = false): Segment => ({ text, breakBefore });

describe("findMatches", () => {
  it("空・空白だけのクエリは何も返さない", () => {
    expect(findMatches([seg("abc")], "")).toEqual([]);
    expect(findMatches([seg("a b")], "  ")).toEqual([]);
  });

  it("大文字小文字を区別せず、断片内の位置を返す", () => {
    expect(findMatches([seg("Foo foo FOO")], "foo")).toEqual([
      { start: { segment: 0, offset: 0 }, end: { segment: 0, offset: 3 } },
      { start: { segment: 0, offset: 4 }, end: { segment: 0, offset: 7 } },
      { start: { segment: 0, offset: 8 }, end: { segment: 0, offset: 11 } },
    ]);
  });

  it("インライン要素をまたぐ一致 (foo **bar**) を断片をまたいで返す", () => {
    expect(findMatches([seg("say foo "), seg("bar"), seg(" baz")], "foo bar")).toEqual([{ start: { segment: 0, offset: 4 }, end: { segment: 1, offset: 3 } }]);
  });

  it("ブロックの境界をまたぐ一致は返さない", () => {
    expect(findMatches([seg("end"), seg("start", true)], "endstart")).toEqual([]);
    expect(findMatches([seg("end"), seg("start")], "endstart")).toHaveLength(1);
  });

  it("一致の末尾が断片の末尾に一致するとき、次の断片に入らない", () => {
    expect(findMatches([seg("ab"), seg("cd")], "ab")).toEqual([{ start: { segment: 0, offset: 0 }, end: { segment: 0, offset: 2 } }]);
  });

  it("一致は重ならない", () => {
    expect(findMatches([seg("aaaa")], "aa")).toHaveLength(2);
  });

  it("limit で打ち切る", () => {
    expect(findMatches([seg("a a a a a")], "a", 3)).toHaveLength(3);
  });

  it("日本語を検索できる", () => {
    expect(findMatches([seg("検索機能を"), seg("追加する")], "機能を追加")).toEqual([{ start: { segment: 0, offset: 2 }, end: { segment: 1, offset: 2 } }]);
  });

  it("断片がなくても例外にしない", () => {
    expect(findMatches([], "a")).toEqual([]);
  });
});

describe("fold", () => {
  it("小文字化で長さが変わる文字は元のまま残し、位置を保つ", () => {
    expect(fold("İA")).toHaveLength(2);
    expect(fold("ABC")).toBe("abc");
  });
});
