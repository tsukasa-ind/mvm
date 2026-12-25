export type RestoreGate = {
  /** 復元が終わったことを知らせる。失敗したときも呼び、待っている処理を実行する。2回目以降は何もしない */
  open: () => void;
  /** 復元が終わってから `task` を実行する。待っていたものは呼び出し順に始め、失敗は呼び出し元だけに返す */
  run: <T>(task: () => Promise<T>) => Promise<T>;
};

/**
 * 復元を反映するまで `open-files` の反映を待たせる。イベントとコマンドの応答は到着順が保証されず、
 * `get_startup` の応答より後の起動を先に反映すると、応答の内容で state を置き換えたときに失われるため。
 */
export const createRestoreGate = (): RestoreGate => {
  let open: () => void = () => {};
  const opened = new Promise<void>((resolve) => {
    open = resolve;
  });
  return {
    open: () => open(),
    run: async (task) => {
      await opened;
      return task();
    },
  };
};
