import { findMatches, type Segment } from "./findText";

/** 検索対象にする領域の目印。目次・ツールバー・Excel など、本文でない領域を除くため */
export const FINDABLE_ATTRIBUTE = "data-findable";

/** 検索対象の領域の中にある、本文でない表示 (frontmatter の見出しなど) の目印 */
export const FIND_IGNORE_ATTRIBUTE = "data-find-ignore";

export const MAX_MATCHES = 2000;

const BLOCK_SELECTOR = "p,li,h1,h2,h3,h4,h5,h6,td,th,tr,pre,blockquote,dt,dd,div,figcaption,summary,section";
// KaTeX は同じ式を MathML (視覚的に隠す) と HTML で二重に出力する。MathML 側は数えない
// ZoomModal は本文の中にインラインで描画されるため、拡大表示の複製 ([role=dialog]) も数えない
const EXCLUDED_SELECTOR = `script,style,noscript,.katex-mathml,[role=dialog],[${FIND_IGNORE_ATTRIBUTE}]`;

/** 閉じた <details> の中身か。<summary> (常に表示される) は含めない。入れ子の祖先もすべて調べる。 */
const isInClosedDetails = (element: Element): boolean => {
  for (let details = element.closest("details"); details !== null; details = details.parentElement?.closest("details") ?? null) {
    if (!details.open && element.closest("summary")?.parentElement !== details) return true;
  }
  return false;
};

type Collected = { nodes: Text[]; segments: Segment[] };

/** root 配下の、画面に表示されているテキストノードを文書順に集める。 */
const collect = (roots: Element[]): Collected => {
  const nodes: Text[] = [];
  const segments: Segment[] = [];
  const visibility = new Map<Element, boolean>();
  const isRendered = (element: Element): boolean => {
    let rendered = visibility.get(element);
    if (rendered === undefined) {
      // display: none の要素は矩形を持たない。閉じた <details> の中身は、エンジンによっては
      // 矩形を返す (content-visibility: hidden) ので、矩形とは別に判定する
      rendered = element.getClientRects().length > 0 && !isInClosedDetails(element);
      visibility.set(element, rendered);
    }
    return rendered;
  };

  let previousBlock: Element | null = null;
  for (const root of roots) {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node !== null; node = walker.nextNode()) {
      const text = node as Text;
      const parent = text.parentElement;
      if (parent === null || text.data === "" || parent.closest(EXCLUDED_SELECTOR) !== null || !isRendered(parent)) continue;
      const block = parent.closest(BLOCK_SELECTOR);
      // Markdown の折り返し (ソース上の改行) は、本文では空白として表示される。pre 以外は空白に揃える。
      // 1 文字ずつの置換なので長さは変わらず、Range の位置は元のテキストノードに対してそのまま使える
      const display = parent.closest("pre") === null ? text.data.replace(/[\n\r\t]/g, " ") : text.data;
      segments.push({ text: display, breakBefore: nodes.length > 0 && block !== previousBlock });
      nodes.push(text);
      previousBlock = block;
    }
  }
  return { nodes, segments };
};

export type FindResult = {
  ranges: Range[];
  /** MAX_MATCHES を超える一致があり、ranges は先頭の MAX_MATCHES 件だけ */
  truncated: boolean;
};

/** root 内の検索対象領域から query に一致する範囲を、文書順に返す。 */
export const findRanges = (root: Element, query: string): FindResult => {
  // 空のクエリで DOM の走査とレイアウトの強制 (getClientRects) をしない
  if (query.trim() === "") return { ranges: [], truncated: false };
  const { nodes, segments } = collect(Array.from(root.querySelectorAll(`[${FINDABLE_ATTRIBUTE}]`)));
  // 超過の有無を知るため 1 件多く探す
  const matches = findMatches(segments, query, MAX_MATCHES + 1);
  const ranges = matches.slice(0, MAX_MATCHES).flatMap((match) => {
    const startNode = nodes[match.start.segment];
    const endNode = nodes[match.end.segment];
    if (startNode === undefined || endNode === undefined) return [];
    const range = document.createRange();
    range.setStart(startNode, match.start.offset);
    range.setEnd(endNode, match.end.offset);
    return [range];
  });
  return { ranges, truncated: matches.length > MAX_MATCHES };
};
