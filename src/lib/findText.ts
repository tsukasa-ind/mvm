/** 検索対象のテキスト断片。DOM のテキストノード1つに対応する。 */
export type Segment = {
  text: string;
  /** 直前の断片と別のブロック要素に属する。段落をまたぐ一致を防ぐため、間に改行を挟んで検索する */
  breakBefore: boolean;
};

export type Position = { segment: number; offset: number };
export type Match = { start: Position; end: Position };

/**
 * 大文字小文字を区別しないための正規化。UTF-16 の長さを変えない (İ のように
 * 小文字化で長さが変わる文字はそのまま残す) ので、変換後の位置を元の文字列に使える。
 */
export const fold = (text: string): string => {
  let folded = "";
  for (const char of text) {
    const lower = char.toLowerCase();
    folded += lower.length === char.length ? lower : char;
  }
  return folded;
};

/**
 * 断片を連結した文字列から query を大文字小文字を区別せず検索し、断片内の位置で返す。
 * 一致は重ならない (見つかった末尾から次を探す)。limit を超えたら打ち切る。
 */
export const findMatches = (segments: readonly Segment[], query: string, limit = Number.POSITIVE_INFINITY): Match[] => {
  const needle = fold(query);
  if (needle.trim() === "" || needle.includes("\n")) return [];

  // flat は断片の連結。ブロックの境界には "\n" を1文字挟む。starts[i] は断片 i の flat 上の開始位置
  const starts: number[] = [];
  let flat = "";
  segments.forEach((segment, index) => {
    if (index > 0 && segment.breakBefore) flat += "\n";
    starts.push(flat.length);
    flat += fold(segment.text);
  });

  // flat 上の位置 target が属する断片。starts[i] <= target を満たす最大の i
  const segmentAt = (target: number): number => {
    let low = 0;
    let high = starts.length - 1;
    while (low < high) {
      const mid = (low + high + 1) >> 1;
      if ((starts[mid] ?? 0) <= target) low = mid;
      else high = mid - 1;
    }
    return low;
  };

  const matches: Match[] = [];
  let from = 0;
  while (matches.length < limit) {
    const index = flat.indexOf(needle, from);
    if (index < 0) break;
    const end = index + needle.length;
    // 一致の末尾は「直前の文字が属する断片の、その文字の次」とする (断片の境界で次の断片に入らない)
    const startSegment = segmentAt(index);
    const endSegment = segmentAt(end - 1);
    matches.push({
      start: { segment: startSegment, offset: index - (starts[startSegment] ?? 0) },
      end: { segment: endSegment, offset: end - (starts[endSegment] ?? 0) },
    });
    from = end;
  }
  return matches;
};
