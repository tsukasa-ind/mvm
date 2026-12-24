import { type ReactNode, type Ref, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { Point } from "../lib/menuAnchor";

/**
 * コンテキストメニューの表示状態。`menuRef` を付けたメニューを `open` の位置に、画面からはみ出さないように置く。
 * クリック、Esc、別のコンテキストメニュー、ウィンドウのフォーカス喪失やサイズ変更で閉じる。
 */
export const useContextMenu = <T,>(onEscape?: (target: T) => void) => {
  const [menu, setMenu] = useState<{ at: Point; target: T } | null>(null);
  const menuRef = useRef<HTMLUListElement>(null);
  const onEscapeRef = useRef(onEscape);

  // 項目の増減で大きさが変わるため、描画のたびに合わせる
  useLayoutEffect(() => {
    onEscapeRef.current = onEscape;
    const element = menuRef.current;
    if (menu === null || element === null) return;
    const { clientWidth, clientHeight } = document.documentElement;
    const { width, height } = element.getBoundingClientRect();
    element.style.left = `${Math.max(0, Math.min(menu.at.x, clientWidth - width))}px`;
    element.style.top = `${Math.max(0, Math.min(menu.at.y, clientHeight - height))}px`;
  });

  useEffect(() => {
    if (menu === null) return;
    const dismiss = () => setMenu(null);
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      dismiss();
      onEscapeRef.current?.(menu.target);
    };
    window.addEventListener("click", dismiss);
    window.addEventListener("keydown", onKey);
    window.addEventListener("blur", dismiss);
    window.addEventListener("resize", dismiss);
    // 同じイベントで開くメニューを閉じないよう、要素のハンドラより先 (capture) に閉じる
    window.addEventListener("contextmenu", dismiss, true);
    return () => {
      window.removeEventListener("click", dismiss);
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("blur", dismiss);
      window.removeEventListener("resize", dismiss);
      window.removeEventListener("contextmenu", dismiss, true);
    };
  }, [menu]);

  return {
    menu,
    menuRef,
    open: (at: Point, target: T) => setMenu({ at, target }),
    close: () => setMenu(null),
  };
};

export const ContextMenu = ({ ref, children }: { ref: Ref<HTMLUListElement>; children: ReactNode }) => (
  <ul
    ref={ref}
    role="menu"
    className="fixed z-50 max-h-screen w-max max-w-[100vw] min-w-[min(10rem,100vw)] overflow-y-auto rounded border border-neutral-300 bg-white py-1 text-sm shadow-lg dark:border-neutral-700 dark:bg-neutral-900"
  >
    {children}
  </ul>
);

export const ContextMenuItem = ({ onClick, children }: { onClick: () => void; children: ReactNode }) => (
  <li role="none">
    <button
      type="button"
      role="menuitem"
      onClick={onClick}
      className="block w-full truncate px-3 py-1.5 text-left hover:bg-neutral-100 dark:hover:bg-neutral-800"
    >
      {children}
    </button>
  </li>
);
