export type Point = { x: number; y: number };

type Rect = { left: number; top: number; right: number; bottom: number };

/**
 * コンテキストメニューを開く位置。ポインタが要素の上ならその位置、
 * 要素の外 (キーボードで開いたときに WebView が別の座標を渡した場合) なら要素の左下。
 */
export const menuAnchor = (point: Point, rect: Rect): Point => {
  const inside = point.x >= rect.left && point.x <= rect.right && point.y >= rect.top && point.y <= rect.bottom;
  return inside ? point : { x: rect.left, y: rect.bottom };
};
