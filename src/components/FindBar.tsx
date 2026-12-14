import { type KeyboardEvent, type RefObject, useCallback, useEffect, useRef, useState } from "react";
import { MAX_MATCHES, findRanges } from "../lib/findInDocument";

const HIGHLIGHT_ALL = "find-match";
const HIGHLIGHT_CURRENT = "find-current";
const OBSERVE_DEBOUNCE_MS = 150;
const SCROLL_MARGIN_PX = 48;
// 検索語・文書の変更から、先頭の一致へスクロールする機会を残す時間。本文は非同期に描画されるため、直後の検索では見つからないことがある
const SCROLL_WINDOW_MS = 1500;

type Props = {
  /** 検索対象を含むスクロール領域 */
  rootRef: RefObject<HTMLElement | null>;
  /** 表示中の文書が変わったことを知らせる値 (ファイル・Raw 表示の切替)。変わると一致を探し直して先頭へ移る */
  documentKey: string;
  /** 検索語。閉じて開き直しても残すため、親が持つ */
  query: string;
  onQueryChange: (query: string) => void;
  /** Ctrl+F のたびに増える。入力欄にフォーカスして全選択する */
  focusSeq: number;
  /** 表示中の文書が検索に対応していない (Excel) */
  unsupported: boolean;
  onClose: () => void;
};

/** 現在の一致が見える位置までスクロール領域を動かす。すでに見えているときは動かさない。 */
const scrollToRange = (root: HTMLElement, range: Range) => {
  const rect = range.getBoundingClientRect();
  // 表示されていない範囲 (矩形が空) へは動かさない
  if (rect.width === 0 && rect.height === 0) return;
  const area = root.getBoundingClientRect();
  if (rect.top < area.top + SCROLL_MARGIN_PX || rect.bottom > area.bottom - SCROLL_MARGIN_PX) {
    root.scrollTop += rect.top - area.top - area.height / 2;
  }
  scrollHorizontally(root, range);
};

/** 一致を含む、横にスクロールできる祖先 (幅の広い表・コードブロック・Mermaid) を、一致が見える位置まで動かす。 */
const scrollHorizontally = (root: HTMLElement, range: Range) => {
  for (let element = range.startContainer.parentElement; element !== null && element !== root; element = element.parentElement) {
    if (element.scrollWidth <= element.clientWidth) continue;
    if (!["auto", "scroll"].includes(getComputedStyle(element).overflowX)) continue;
    // 先に縦方向の移動が済んでいるため、矩形は取り直す
    const rect = range.getBoundingClientRect();
    const area = element.getBoundingClientRect();
    if (rect.left < area.left + SCROLL_MARGIN_PX || rect.right > area.right - SCROLL_MARGIN_PX) {
      element.scrollLeft += rect.left - area.left - area.width / 2;
    }
    return;
  }
};

/**
 * IME の変換中、または変換確定のキー入力か。WebKit (WKWebView、WebKitGTK) は compositionend を keydown より先に
 * 発火するため、確定の Enter では isComposing が false になる。その keydown は keyCode が 229 になる。
 */
const isComposing = (event: KeyboardEvent<HTMLElement>): boolean => event.nativeEvent.isComposing || event.keyCode === 229;

export const FindBar = ({ rootRef, documentKey, query, onQueryChange, focusSeq, unsupported, onClose }: Props) => {
  const [ranges, setRanges] = useState<Range[]>([]);
  const [truncated, setTruncated] = useState(false);
  // 現在の一致の位置。検索語・文書が変わったら先頭に戻るよう、どの検索語・文書に対する値かを対にして持つ
  const searchKey = `${documentKey}\u0000${query}`;
  const [position, setPosition] = useState({ searchKey, index: 0 });
  // 検索語・文書が変わったら先頭に戻す (描画中に state を調整する React 推奨の書き方。古い検索語に戻っても前回の位置を引き継がない)
  if (position.searchKey !== searchKey) setPosition({ searchKey, index: 0 });
  const index = position.searchKey === searchKey ? position.index : 0;
  const inputRef = useRef<HTMLInputElement>(null);
  // この時刻まで、最初に見つかった一致へスクロールする。使い切るか、時間切れで無効になる
  const scrollUntil = useRef(0);
  // 直前に探した検索語・文書。アンマウントまで持つ。開き直し (マウント) では先頭へスクロールしない
  const lastTarget = useRef({ query, documentKey });
  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
  }, [focusSeq]);

  // 先頭の一致へのスクロールは、検索語・文書の変更から SCROLL_WINDOW_MS の間の、最初に見つかった検索で 1 回だけ行う。
  // それ以外の再検索 (本文の再描画) では動かさない
  const search = useCallback(() => {
    const root = rootRef.current;
    const { ranges: found, truncated: overflow } = root === null || unsupported ? { ranges: [], truncated: false } : findRanges(root, query);
    setTruncated(overflow);
    // 結果が空のままなら state を更新せず、再描画とハイライトの再設定を避ける
    setRanges((previous) => (previous.length === 0 && found.length === 0 ? previous : found));
    const first = found[0];
    if (root !== null && first !== undefined && performance.now() < scrollUntil.current) {
      scrollUntil.current = 0;
      scrollToRange(root, first);
    }
  }, [rootRef, query, unsupported]);

  // 検索語・文書が変わったら探し直して先頭の一致へ
  useEffect(() => {
    const previous = lastTarget.current;
    // 検索語・文書が同じなら (保持した検索語で開き直した場合など) 読んでいる位置を動かさない
    if (previous.query !== query || previous.documentKey !== documentKey) {
      scrollUntil.current = performance.now() + SCROLL_WINDOW_MS;
    }
    lastTarget.current = { query, documentKey };
    search();
  }, [search, query, documentKey]);

  // 本文は非同期に描画され (Markdown 変換、Mermaid)、保存で再読み込みもされるため、DOM の変化に追従する
  useEffect(() => {
    const root = rootRef.current;
    if (root === null || unsupported) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const observer = new MutationObserver(() => {
      clearTimeout(timer);
      timer = setTimeout(search, OBSERVE_DEBOUNCE_MS);
    });
    // frontmatter の <details> の開閉は open 属性の変化だけで、表示される文字が変わる
    observer.observe(root, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ["open"] });
    return () => {
      clearTimeout(timer);
      observer.disconnect();
    };
  }, [rootRef, search, unsupported]);

  const current = ranges.length === 0 ? -1 : Math.min(index, ranges.length - 1);

  // CSS Custom Highlight API が使えない WebView (古い macOS の WKWebView) では、色は付かず件数と移動だけ働く
  useEffect(() => {
    const currentRange = ranges[current];
    if (typeof CSS !== "undefined" && "highlights" in CSS) {
      CSS.highlights.set(HIGHLIGHT_ALL, new Highlight(...ranges));
      const currentHighlight = new Highlight(...(currentRange === undefined ? [] : [currentRange]));
      // 全件の色より優先して、現在の一致を重ねる
      currentHighlight.priority = 1;
      CSS.highlights.set(HIGHLIGHT_CURRENT, currentHighlight);
    }
  }, [ranges, current]);

  // 閉じたとき (アンマウント) に色を消す
  useEffect(
    () => () => {
      if (typeof CSS !== "undefined" && "highlights" in CSS) {
        CSS.highlights.delete(HIGHLIGHT_ALL);
        CSS.highlights.delete(HIGHLIGHT_CURRENT);
      }
    },
    [],
  );

  const move = (delta: 1 | -1) => {
    const root = rootRef.current;
    if (ranges.length === 0 || root === null) return;
    const next = (current + delta + ranges.length) % ranges.length;
    setPosition({ searchKey, index: next });
    // スクロールは index の変化ではなく移動の操作で行う (一致が 1 件のときは index が変わらないため)
    const target = ranges[next];
    if (target !== undefined) scrollToRange(root, target);
  };

  const countLabel = unsupported
    ? "Excel は対象外"
    : query.trim() === ""
      ? ""
      : ranges.length === 0
        ? "0件"
        : `${current + 1} / ${truncated ? `${MAX_MATCHES}+` : ranges.length}`;

  // 検索欄を閉じるとフォーカスされた要素が消えて body に移るため、↑↓・PageDown がスクロール領域に効くよう戻す
  const close = () => {
    onClose();
    rootRef.current?.focus({ preventScroll: true });
  };

  const buttonClass = "rounded px-2 py-1 hover:bg-neutral-200 disabled:opacity-40 disabled:hover:bg-transparent dark:hover:bg-neutral-800";
  return (
    <div
      role="search"
      // 入力欄だけでなく ↑↓ ボタンにフォーカスがあるときも閉じる。ZoomModal が window で Esc を受けるため、
      // 伝播を止めて同時に閉じないようにする
      onKeyDown={(event) => {
        if (event.key !== "Escape" || isComposing(event)) return;
        event.preventDefault();
        event.stopPropagation();
        close();
      }}
      className="flex shrink-0 items-center gap-2 border-b border-neutral-200 px-4 py-1.5 text-sm dark:border-neutral-800"
    >
      <input
        ref={inputRef}
        type="text"
        value={query}
        placeholder="文書内を検索"
        aria-label="文書内を検索"
        spellCheck={false}
        className="w-64 rounded border border-neutral-300 bg-transparent px-2 py-1 dark:border-neutral-700"
        onChange={(event) => onQueryChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" && !isComposing(event)) {
            event.preventDefault();
            move(event.shiftKey ? -1 : 1);
          }
        }}
      />
      <span role="status" className="min-w-16 text-xs text-neutral-500">
        {countLabel}
      </span>
      <button
        type="button"
        className={buttonClass}
        aria-label="前の一致"
        title="前の一致 (Shift+Enter)"
        disabled={ranges.length === 0}
        onClick={() => move(-1)}
      >
        ↑
      </button>
      <button type="button" className={buttonClass} aria-label="次の一致" title="次の一致 (Enter)" disabled={ranges.length === 0} onClick={() => move(1)}>
        ↓
      </button>
      <button type="button" className={buttonClass} aria-label="検索を閉じる" title="閉じる (Esc)" onClick={close}>
        ×
      </button>
    </div>
  );
};
