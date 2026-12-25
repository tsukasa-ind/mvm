# mvm 設計

[k1LoW/mo](https://github.com/k1LoW/mo) を参考にした、Tauri v2 製のスタンドアロン Markdown ビューア。

## 方針

- mo は Go の HTTP サーバとブラウザ SPA の構成である。mvm は HTTP サーバを持たず、Tauri ウィンドウ内の SPA と Rust 側のファイル処理で構成する。
- Markdown のレンダリングはフロントエンド(TypeScript)で行う。Mermaid、KaTeX、Shiki はどの方式でもフロントで描画するため、Rust 側でパースしない。
- Rust 側の責務は、ファイル読み込み、ファイル監視、CLI 引数処理、single-instance、セッション永続化に限定する。

## 決定事項と除外

| 項目 | 決定 |
|---|---|
| グループ(mo の `-t`) | タブとして実装する(「タブの設計」節) |
| stdin 入力 | 実装しない |
| MDX | 実装しない |
| UI フレームワーク | React |
| 対象 OS | Linux と Windows を先行し、macOS は後 |
| mo のサーバ系機能(`--port` / `--bind` / `--status` / `--shutdown` / `--restart` / リモートアクセス) | HTTP サーバがないため廃止 |

## アーキテクチャ

```mermaid
flowchart LR
  CLI["mvm file.md / dir / glob"] --> RS
  subgraph RS["Rust (src-tauri)"]
    SI["single-instance"]
    CMD["commands: read_file / list_dir / session"]
    WT["notify watcher (親ディレクトリ単位)"]
    SS["session store (JSON)"]
  end
  subgraph FE["WebView (TypeScript)"]
    ST["state (discriminated union)"]
    MD["unified pipeline"]
    UI["sidebar / ToC / search / viewer"]
  end
  SI -- "emit: open-files" --> ST
  WT -- "emit: file-changed" --> ST
  ST -- "invoke" --> CMD
  CMD --> SS
  ST --> MD --> UI
```

### mo との対応

| mo | mvm |
|---|---|
| 1ポート1サーバ、既存サーバへの POST でファイル追加 | `tauri-plugin-single-instance`。2つ目の起動時に `argv` と `cwd` を受け取り、アクティブなタブにファイルを追加する |
| SSE による live reload | Rust の `notify` で監視し、Tauri のイベントでフロントへ通知する |
| ドラッグ&ドロップ(メモリ読み込みで live reload 不可) | `onDragDropEvent` で絶対パスを取得するため live reload が有効 |
| `$XDG_STATE_HOME/mo/backup/mo-<port>.json` | アプリデータディレクトリに JSON を原子的に保存する |

### 設計判断

1. **ファイル読み込みと監視は fs プラグインを使わず、自前の Rust コマンドと `notify` で実装する。** `tauri-plugin-fs` は任意パス読み取りにスコープの明示が必要で、任意の Markdown を開く用途ではスコープが広くなる。自前コマンドなら capabilities を最小にできる。`src-tauri/capabilities/*.json` には `core:default` が必要で、変更後は `tauri dev` の再起動が要る(Growi: `/knowledge/libraries/rust/tauri/capabilities`)。
2. **監視は親ディレクトリ単位で行い、参照カウントで管理する。** 多くのエディタは一時ファイルへの書き込み後に rename で保存するため、ファイル単位の監視では通知が途絶えるおそれがある。監視はタブとは独立し、全タブのファイル集合から導出する。
3. **相対パス画像は asset protocol で表示する。** 参照の解決は Rust の `resolve_markdown_image` が行い(Markdown のディレクトリ基準、`../` 可)、画像の拡張子で、symlink を解決した後の実体が画像であるファイルだけを実行時にスコープへ追加して `convertFileSrc` で表示する。ディレクトリ単位では許可しない。静的スコープに `**/*` は許可しない。
4. **サニタイズと CSP を有効にする。** `rehype-raw` で生 HTML を通すため `rehype-sanitize` が必須。CSP の `img-src` に `asset:` と `http://asset.localhost` を許可する。Markdown 内のリンクは WebView 内遷移を禁止し、外部 URL は OS のブラウザで開く。
5. **フロントの状態は discriminated union で表現する。** ファイルは `loading | loaded | missing | error`。ファイル ID は branded type で、絶対パスの SHA-256 先頭8桁とする(mo と同方式)。

## タブの前提

M1〜M3 ではタブ UI を作らず、`tabs` が常に1要素の状態として動かした。タブ UI を足すときに、状態モデルとセッション形式の変更を不要にするのが目的。

- 状態: `AppState = { tabs: Tab[]; activeTabId: TabId }`、`Tab = { id: TabId; title: string; files: FileId[]; activeFileId: FileId | null }`。ファイルの内容と状態は、タブの外の `files: Record<FileId, FileEntry>` に持つ。同じファイルを複数タブで開いても、内容と監視は1つで済む。
- セッション JSON: `{ version: 1, tabs: [...], activeTabId }`。単一リストをトップレベルに置く形式にはしない。
- イベント: `open-files` のペイロードは `{ files: OpenedFile[]; tabId?: TabId }`(Rust がパスを解決・登録した後の値)。省略時はアクティブなタブに追加する。`file-changed` はタブに依存せずファイル単位で発行する。

## タブの設計

タブは mo のグループに相当する、ファイルの集合。ブラウザのように1ファイル1タブにはしない(サイドバーのファイル一覧と役割が重複し、1000ファイルの展開でタブバーが破綻するため)。分割表示は含めない。ペインのレイアウトは、後から `Tab` に追加できる。

### 識別とライフサイクル

- タブは `id` と `title`(表示名)を持つ。既定のタブはどちらも `main`。`id` は、監視パターン・閉じた履歴・ファイルの所属・IPC のキーで、作成後は変えない。名前の変更で `id` も変えると、これらと処理中の IPC の付け替えが必要になるため、`title` だけを変える。
- `title` はタブ間で重複させない(`--tab` の解決先を一意にするため)。前後の空白を除き、空と重複は拒否する。旧バージョンは `title` を見ずに `--tab` を解決するので、重複したセッションを保存しうる。復元時に `title` が重複していれば後のタブに番号を付け、`id` が重複していれば1つのタブにまとめる。
- 新しいタブの `id` は `title` と同じ文字列にする。改名したタブや、起動中に閉じたタブがその `id` を使っていれば、`spec-2` のように番号を付ける。割り当ては、どの作り方でも Rust が行う。閉じたタブの `id` を避けるのは、閉じる前に発行された `open-files` が遅れて届いたとき、フロントが新しいタブ宛てのものと区別できるようにするため。
- Rust は開いているタブの `id` と `title` を持つ(`Tabs`)。作成・改名・削除は、それぞれのコマンドで `Tabs` に反映する。`save_session` は 300ms 遅れるため、その内容は `--tab` の解決に使わない。改名・「＋タブ」・削除は、Rust の応答を待ってから表示に反映する。IPC が失敗すると、フロントの表示は変わらない。
- タブは `--tab` での指定、ヘッダーの「＋タブ」ボタン、サイドバーの「新規タブで開く」で作る。最後の1つは閉じられない(フロントが判定し、Rust も `close_tab` で拒否する)。タブが1つだけのときはタブバーを表示しない。
- タブを閉じると、そのタブの監視パターンと閉じた履歴を削除する。パターンの寿命がタブの寿命と一致するので、パターンを解除する UI の代わりになる。
- 閉じた `id` への登録は `Tabs` が拒否する(ファイル、監視パターン、閉じた履歴)。閉じる前に発行され、後から処理された `open_paths` などが、タブを復活させない。
- フロントが閉じる操作をしてから Rust が `close_tab` を処理するまでの間に届いた起動は、閉じるタブに解決されることがある。`open-files` に起動の argv と cwd(`launch`)を付け、追加先のタブが閉じられていたら、フロントが `relaunch` で処理し直す。閉じるタブの名前を指定した起動は、同じ名前の新しいタブに入る。監視パターンによる通知は捨てる。`-w` だけでファイルのない起動も、処理し直せるよう `select: false` で通知する。

### 監視パターンと閉じた履歴

- 監視パターンは `(パターン, タブ)` の組で重複を判定する。同じフォルダを複数のタブに登録できる。
- 新規ファイルは、一致したパターンのタブに追加する(選択は変えない)。以前はアクティブなタブに追加していた。
- 閉じた履歴は `(タブ, パス)` の組で持つ。あるタブで閉じたファイルを、別のタブのパターンは追加し続ける。
- 起動時の再走査で見つけたファイルも、`pattern.tab` に追加する。

### ファイルの共有

- ファイルの実体は `AppState.files` に1つ。同じファイルを複数のタブで開いても、内容、Rust 側の登録、監視は1つ。
- Rust は、どのタブがどのファイルを持つか(`members`)を管理する。ファイルをタブに加える操作は、すべて Rust のコマンド(`open_paths`、`open-files` の発行、起動時の復元)を経由するので、フロントの状態とずれない。
- ファイルを閉じると、そのタブから外す。どのタブも持たなくなったときだけ、Rust は登録と監視を解除し、フロントは実体を破棄する。
- スクロール位置はファイル単位で記憶するので、同じファイルを複数のタブで開くと共有する。
- サイドバーの右クリックメニュー「別のタブへ追加」は `open_paths` に `tab_id` を渡し、「新規タブで開く」は `open_paths_in_new_tab` を呼ぶ。

### CLI と IPC

- `-t NAME` / `--tab NAME` / `--tab=NAME`。`title` が NAME のタブ(なければ作成)にファイルを追加し、そのタブを選択する。`-w` を併用すると、そのタブにパターンを登録する。指定しなければ、アクティブなタブに追加する。改名前の名前を指定しても改名したタブには解決せず、その名前のタブがなければ新しいタブを作る。
- 初回起動、2回目の起動、`get_startup` より前に届いた2回目の起動は、どれも `open_launch` で追加先を決める。追加先の決定からファイルとパターンの登録までを `Tabs` の1つのロック内で行い、途中で改名や削除が入らないようにする。
- Rust はアクティブなタブの ID を持つ(起動時はセッションから、以後は `save_session` と `close_tab` の引数から更新)。`--tab` のない2回目の起動は、これで追加先を決める。閉じたタブの ID への更新は無視する。
- `get_startup` は、起動時の状態ではなく現在の状態を返す。WebView を再読み込みしたとき、フロントのタブを Rust の `Tabs` と一致させるため。開いているタブ・名前・所属するファイルは `Tabs` に従い、並び順と選択は最後の `save_session` の内容を使う。並び順と選択を変えてから保存されるまで(300ms)に再読み込みすると、その変更は失われる。起動引数の反映は最初の呼び出しで Rust が行い、以後は再適用しない。
- `open-files` のペイロードは `{ files, tabId, tabTitle, select, launch }`。未知の `tabId` は、フロントが `tabTitle` の名前でタブを作る。
- `create_tab()` は、既存の `id`・`title` と重複しない「タブ N」を作り、`{ id, title }` を返す。
- `open_paths_in_new_tab(paths)` は、「タブ N」を作ってファイルを登録する。開けるファイルがなければ作らない。
- `rename_tab(tab_id, title)` は `title` を変える。タブがない・空・重複のときはエラーを返す。
- `open_paths` は `tab_id` を受け取る(ドラッグ&ドロップ、ダイアログ、相対リンクはアクティブなタブ)。タブが閉じられていれば、登録せずに null を返す。
- `close_files(tab_id, ids)` は、指定したファイルをそのタブで閉じた履歴に記録し、どのタブも持たなくなったファイルだけ登録と監視を解除する。
- `close_tab(tab_id, active_tab_id)` は、タブを一覧から外し、タブのパターン(監視を解除)と閉じた履歴を削除し、どのタブも持たなくなったファイルを解除する。最後の1つは閉じずに `false` を返す。`active_tab_id` は閉じた後に選択するタブで、直後の `--tab` のない起動の追加先になる。

### 名前の編集

- タブのダブルクリック、`F2`、右クリックメニューの「名前を変更」で、タブのボタンを入力欄に置き換える(`role=tab` の中に入力欄を入れない)。`Enter` と blur で確定し、`Esc` で取り消す。キーボードで終えたときはフォーカスをタブのボタンへ戻す。
- コンテキストメニューの位置の補正、閉じる処理、見た目は、サイドバーとタブバーで共通(`ContextMenu.tsx`)。別のコンテキストメニューを開くと、表示中のメニューは閉じる。
- タブのメニューは、開いたときに項目へフォーカスを移し、`Esc` で閉じるとタブへ戻す。キーボードで開いた場合に座標がタブの外なら、タブの左下に出す(`menuAnchor.ts`)。編集中のタブでは、貼り付けなどのために WebView 標準のメニューを残す。
- イベントから確定・取り消し・継続を決める処理は、純関数 `decideRename`(`tabTitle.ts`)に分けている。確定・取り消しの後の blur と、IME の変換を終える `Enter` / `Esc`(`isComposing` または `keyCode` 229)では何もしない。
- 編集中のタブの × は、`mousedown` の既定動作を止めて blur を起こさず、名前を確定せずに閉じる。

### セッション形式

- `version` は 1 のまま。`tabs` の `id` と `title` は当初からあり、改名しても形式は変わらない。旧バージョンでも `title` は復元される。`WatchPattern` に `tab`(省略時は `main`)を追加し、`closedTabs: [{ tab, path }]` を追加する。旧 `closed` は読み込み時に `main` の履歴として扱い、書き込みでは出力しない。
- 保存するのは、フロントと Rust の両方で開いているタブと、そのパターン・履歴だけ。作成直後でフロントに届いていないタブは、届いた後の保存で書き出す。復元時も、`tabs` にないタブのパターンと履歴は捨てる。
- `closed` を書き換えずに新しいフィールドを足すのは、旧バージョンが新しいセッションを読んだときに解析が失敗してセッション全体を失うのを避けるため。

### 検証状況

- cage(隔離した Wayland と D-Bus)上で確認した: `-w -t spec docs/` でタブ作成と選択、`Ctrl+1/2` の切替、別のタブを表示中に作成したファイルが `spec` に入ること、`-t main` の2回目の起動が `main` に追加されて選択されること、再起動後のタブとパターンの復元、アプリ停止中に作成したファイルが再走査で `spec` に入ること。
- Xvfb と `xdotool`(隔離した D-Bus と XDG ディレクトリ、WebKitGTK)で操作して確認した: ダブルクリックと `F2` での改名、全選択、`Enter`・blur・`Esc`、終了後のフォーカス、重複の拒否と表示、改名直後の `--tab`、改名前の名前の `--tab`、改名したタブへの自動追加・停止中に増えたファイルの再走査・閉じた履歴、再起動後の復元、編集中のタブを含む × での削除、「＋タブ」、サイドバーの「新規タブで開く」と「別のタブへ追加」、アクティブなタブを閉じた直後の `--tab` のない起動。
- 閉じる操作と起動の競合は、WebView のプロセスを止めている間に × のクリックと2回目の起動を送り、再開して確認した。`--tab` と `-w` を指定した起動は同じ名前の新しいタブに、`--tab` のない起動と、空のディレクトリへの `-w` だけの起動は、閉じた後のアクティブなタブに入った。
- フロントが保存する内容を変えない `-w` の起動(空のフォルダ、開いているファイルだけのフォルダ、選択中のタブを指定した `--tab`)の後に、監視パターンが保存され、再起動後に作成したファイルが開くことを Xvfb 上で確認した。閉じる途中のタブに届いて処理し直した起動でも、最終的な登録先のタブで同じ結果になった。
- `get_startup` の応答がフロントに届くのを6秒遅らせたビルドで、その間の `-w --tab` の起動、ファイルを指定した起動、自動追加が、復元後の表示と保存に残ることを確認した。応答の後に失敗させたビルドでは、間に届いた起動のファイルが開き、セッションは保存されなかった。
- コンテキストメニューの「再読み込み」で確認した: 改名したタブと、閉じてから同じ名前で作り直したタブの表示、直後の保存、再読み込み後の自動追加・閉じた履歴・「別のタブへ追加」、その後の再起動での復元。
- 変換中の `Enter` と `Esc` は、GTK 標準の Unicode 入力(`Ctrl+Shift+U`)の変換状態で、編集が終わらないことを確認した。
- 単体テスト: `tabs.rs`(title の解決と改名、パターンの重複、所属の参照、閉じた履歴、タブを閉じたときの解放)、`lib.rs`(3つの起動経路の `--tab`、改名したセッションの復元、閉じたタブへの登録の拒否、保存するタブの選別、`id` の重複したセッション、再読み込み、最後のタブの拒否、旧形式のセッションからの起動)、`parse_args` の `--tab`、`session.rs` の旧形式の読み込み、`reducer` のタブ操作、`tabTitle.ts`、`menuAnchor.ts`、`closingTabs.ts`(閉じる処理中の通知、IPC の失敗)、`restoreGate.ts`(復元前に届いた通知の順序、復元の失敗)。
- 同じ環境で、タブのコンテキストメニューを確認した: アクティブ・非アクティブなタブの改名、`Esc`・外側のクリック・サイドバーのメニューを開く操作で閉じること、`Shift+F10` とメニューキー、右端での位置の補正、編集中の標準メニュー。対象のタブが閉じるとメニューも閉じることは、`close_tab` の応答を2秒遅らせたビルドで確認した。
- 利用者が実機で、日本語 IME の変換を確定する `Enter` で名前の編集が終わらないことを確認した。
- 未確認: 日本語 IME の変換を取り消す `Esc`、Windows と macOS での改名とタブの削除、IPC が失敗したときの実機の表示、開発時の StrictMode での動作。

## 技術スタック

| 層 | 選定 |
|---|---|
| シェル | Tauri v2 |
| Rust crate | `tauri-plugin-single-instance`、`tauri-plugin-dialog`、`notify`(+ debouncer)、`serde`、`sha2` |
| フロント | TypeScript、Vite、React 19、Tailwind CSS v4 |
| Markdown | unified(remark-parse、remark-gfm、remark-rehype、rehype-raw、rehype-sanitize、rehype-slug、@shikijs/rehype)+ hast-util-to-jsx-runtime。M2 以降で remark-math、rehype-katex、rehype-github-alerts、mermaid を追加 |
| パッケージ管理 | pnpm |
| テスト | vitest、`cargo test`。E2E は `tauri-driver` を検討し、ビルド済みバイナリを対象にする。CI で開発サーバは使わない |
| 開発環境 | `flake.nix` + direnv(NixOS)。WebKitGTK など Tauri の Linux 依存を含める |
| 配布 | Linux は AppImage/deb、Windows は msi/nsis、macOS は dmg。OS ごとの CI マトリクスでビルドする |

Windows 向けビルドは WSL の UNC パス上で行うとコンパイルがクラッシュするため、Windows 側のファイルシステムで行う(Growi: `/knowledge/libraries/rust/tauri/wsl-windows-build`)。

## 実装範囲

1. **M1**: CLI でファイルを開く / GFM・Shiki・相対画像 / 保存時の live reload / single-instance / ダーク・ライトテーマ
2. **M2**: ディレクトリ・glob 監視 / サイドバー(ツリー)・ToC・全文検索 / ドラッグ&ドロップ・ダイアログでの追加 / Mermaid・KaTeX・GitHub Alerts / セッション永続化
3. **M3**: フォントサイズ・本文幅 / frontmatter 折りたたみ / Raw 表示とコピー / 画像・Mermaid のズーム / `.md` の関連付け / 配布 CI

## M1 の実装で確定した事項

- `@shikijs/rehype` は非同期プラグインのため、同期の `react-markdown` では変換に失敗する(描画時に例外となる)。`unified().run()` で hast を得て `hast-util-to-jsx-runtime` で React 要素に変換する。変換は `src/lib/pipeline.ts`(Tauri 非依存、vitest で検証)に分離している。
- Shiki の Oniguruma は WASM を使うため、CSP の `script-src` に `'wasm-unsafe-eval'` が必要。
- `ErrorBoundary` を表示領域に置く。描画中の例外でアプリ全体が空白になるのを防ぐ。
- 実行時の asset スコープ追加は `app.asset_protocol_scope().allow_file(path)`(Tauri 2.12)。許可は解決済みの画像ファイル単位で、ファイルを閉じても解除しない。
- 親ディレクトリ監視は、一時ファイルへ書き込んでから rename する保存方式でも live reload が動作する(Linux で確認)。
- `img-src` は `https:` を許可している。外部画像(README のバッジなど)を表示するためで、リモート画像による閲覧の追跡は許容している。

## M2 の実装で確定した事項

### CLI

`mvm [-R] [-w] <file | dir | glob>...`

| 引数 | 動作 |
|---|---|
| ファイル | そのまま開く(拡張子は問わない) |
| ディレクトリ | 直下の Markdown(`md` / `markdown` / `mdown` / `mkd`)を開く。`-R` で再帰する。`.` 始まりのディレクトリ、`node_modules`、`target` は辿らない |
| glob | `*` `?` `[` を含む引数。cwd 基準で展開する。`**` を含むと再帰とみなす |
| `-w` | 展開元(ディレクトリ・glob)を監視パターンとして登録し、一致する新規ファイルを自動で開く |

- 1回の展開で開くファイル数は1000件が上限。
- 未知のフラグは無視する(GTK 等が付与する引数を拒否しないため)。
- 2つ目の起動(single-instance)も同じ引数を解釈し、既存ウィンドウの先頭の新規ファイルを選択する。監視パターンによる自動追加では選択を変えない。
- フロントが `get_startup` で起動時の状態を受け取る前に届いた2つ目の起動(setup 前を含む)は保留し、`get_startup` で起動時の状態に合流させる(起動引数の指定がなければ最初の起動を起動引数として扱い、別のタブへの起動は復元するタブに加える)。`open-files` のリスナ登録前の emit が失われるのを避けるため。
- `open-files` はスクリプトの評価、`get_startup` の応答は `fetch` で届き、到着順は保証されない。`get_startup` が応答を作った後の起動や自動追加が先に届くと、応答の内容で状態を置き換えたときに失われる。フロントは復元の反映まで `open-files` の反映を待たせ、終わったら届いた順に反映する(`restoreGate.ts`)。復元に失敗したときも反映する。

### 監視パターンとセッション

- 保存先は `app_data_dir()/session.json`(`version: 1`)。タブ、各タブのファイルパスと選択中ファイル、監視パターン、閉じたファイルを持つ。一時ファイルへ書いて fsync してから rename し、親ディレクトリも fsync する。正常に読める本体は rename の前に `session.json.bak` へ退避し、本体が読めない・解析できないときは `.bak` から復元する。
- フロントは、保存する内容が変わるか、起動による `open-files`(`launch` が null でないもの)を反映すると、300ms のデバウンス後に保存する。監視パターンは Rust だけが持ち、`-w` で増えてもフロントが保存する内容は変わらないことがあるため、起動の反映では内容が同じでも保存する(判定は `session.ts` の `needsSave`)。復元が終わるまで保存しない(保存済みセッションを空の状態で上書きしないため)。
- 起動時は、保存済みセッションを復元してから、監視パターンを再走査して前回終了後に増えたファイルを加え、最後に起動引数のファイルを開く。
- 閉じたファイルは `closed` に記録し、監視パターンが再度開かないようにする。明示的に開くと記録から外れる。記録は直近 1000 件までで、超えたら古いものから捨てる。
- 監視パターンを解除する UI は未実装。タブを閉じるとそのタブのパターンが消える。

### 描画

- 数式は `remark-math` + `rehype-katex`、GitHub Alerts は `rehype-github-alerts`、Mermaid は最初の図を描画するときに動的 import する。いずれも sanitize の後段に置く。
- `rehype-github-alerts` は名前付きエクスポートのみ。デフォルトインポートは `undefined` になり、`unified().use(undefined)` はエラーにならず何もしない。
- Mermaid は `securityLevel: "strict"` で描画し、ダーク/ライトの切替に追従して再描画する。構文エラーの図は、エラー文とソースを表示する。
- 目次は hast の見出し(`rehype-slug` が付けた id)から生成する。幅が狭いウィンドウでは非表示(`xl` 以上で表示)。

### 検証状況

- ヘッドレス Wayland(cage)で、ディレクトリの再帰展開、ツリー表示、目次、数式、アラート、Mermaid(正常系と構文エラー)、監視パターンによる新規ファイルの自動追加、2つ目の起動によるファイル追加、セッション復元、検索(`Ctrl+K`)を確認した。
- ドラッグ&ドロップとファイル選択ダイアログは、ポインタ操作とデスクトップポータルが必要なため未確認。

## M3 の実装で確定した事項

- 表示設定(文字サイズ4段階、本文幅の狭/広)は `localStorage` の `mvm.settings` に保存する。不正な保存値は項目ごとに既定値へ戻す。本文幅は `max-w-3xl` / `max-w-6xl` で、実際の幅はウィンドウ幅とサイドバー・目次の幅で制限される。
- サイドバーはヘッダー左端の ☰ ボタンまたは `Ctrl+B`(macOS は `Cmd+B`)で表示/非表示を切り替える。開閉状態は `mvm.settings` の `sidebarOpen` に保存する。非表示の間もアンマウントせず `display: none` にし、検索語とツリーの折りたたみ状態を保つ。非表示中の `Ctrl+K` は表示に戻してから検索欄にフォーカスする。
- 文書内検索(`Ctrl+F`、`FindBar.tsx`)は、`data-findable` を付けた領域(本文と frontmatter、Raw 表示)のテキストノードを連結して大文字小文字を区別せず検索する(`findText.ts` は DOM 非依存の純関数)。一致は `CSS.highlights` の `find-match` / `find-current` で塗り、DOM は書き換えない(Shiki・KaTeX・Mermaid の描画に影響しない)。
  - ブロック要素の境界をまたぐ一致は返さず、`**bold**` のようなインライン要素をまたぐ一致は返す。`pre` の外では、ソース上の改行・タブを空白として照合する(折り返した段落を `foo bar` で見つけるため。1 文字ずつの置換で長さは変わらず、Range の位置は元のテキストノードで使える)。
  - 対象外は、矩形を持たない要素、閉じた `<details>`(`<summary>` は除く)、KaTeX の `.katex-mathml`(MathML と HTML の二重出力)。閉じた `<details>` は、最近のエンジンでは中身が矩形を返す(`content-visibility: hidden`)ため、矩形とは別に `open` 属性で判定する。目次は `data-findable` の外なので数えない。
  - 本文は非同期に描画され、保存でも再読み込みされるため、`MutationObserver`(子孫・文字・`open` 属性)で 150ms デバウンスして探し直す。クエリが空、または Excel のときは走査しない。スクロールは、検索語・文書の変更から 1.5 秒の間に最初に一致が見つかった検索での 1 回(先頭の一致。ファイル切替では本文の描画が検索より遅れるため、時間窓で待つ)と、一致の移動のときだけで、それ以外の再描画による探し直しでは動かさない。一致が 1 件でも移動操作でスクロールできるよう、移動時にその場でスクロールする。一致は 2000 件で打ち切る。
  - 検索語は App が持ち、バーを閉じても残す(開き直すと全選択)。`Esc` は検索バーのコンテナで受け、↑↓ ボタンにフォーカスがあるときも閉じる。ZoomModal が `window` で `Esc` を受けるため伝播を止めて同時に閉じないようにし、`role=dialog` の表示中は `Ctrl+F` で開かない(WebView 組み込みの検索が出ないよう、既定動作は止める)。本文にフォーカスがあるときの `Esc` は未対応(サイドバー検索の `Esc` と区別できないため)。
  - IME の変換確定の `Enter` では移動しない。WebKit(WKWebView、WebKitGTK)は `compositionend` を `keydown` より先に発火し、確定の `Enter` で `isComposing` が `false` になるため、`keyCode === 229` も見る。実機の WebKit では未確認で、Chromium で `keyCode` 229 の `Enter` を送って確認した。
  - Excel(`loadedBinary`)は対象外で、検索バーに「Excel は対象外」と出す。`CSS.highlights` がない WebView(Safari 17.2 未満の WKWebView)では色が付かず、件数と移動だけが働く。
  - 検証: `findText.test.ts`(10 ケース)。IPC をモックした一時ページを Chromium(headless)に載せ、CDP で `Ctrl+F`・入力・`Enter`・`Shift+Enter`・Raw 切替・`Esc` を確認した。WebKitGTK の実機(Tauri のウィンドウ)での目視は未実施。
- スクロール位置はファイルごとに記憶し(`src/lib/scrollMemory.ts`)、ファイルを切り替えたときに復元する。位置はメモリ上のみで、再起動後は先頭から表示する。内容は非同期に描画され、画像や Mermaid の図で高さが後から変わるため、目標位置に届くまで内容のサイズ変化(`ResizeObserver`)のたびに再適用する。ユーザーの操作(ホイール、タッチ、キー、ポインタ)か 2 秒で打ち切る。復元中の `scroll` イベントは保存しない(内容の入れ替えで `scrollTop` が丸められた値を、新しいファイルの位置として上書きしないため)。
- YAML frontmatter は先頭の `---` から次の `---` 行までを分離し、折りたたみ(`<details>`)で表示する。Markdown の変換対象には含めない。閉じ行がない場合は frontmatter として扱わない。
- Raw 表示は元のテキストをそのまま表示する。文字サイズと本文幅の設定に連動する。
- コピーは Markdown(元のテキスト)、テキスト(`innerText`)、HTML(`innerHTML`)の3種類。`navigator.clipboard` を使い、使えない場合は `execCommand("copy")` に切り替える。テキストと HTML は Raw 表示中は選択できない。
- 画像と Mermaid の図をクリックすると、`react-zoom-pan-pinch` による全画面モーダルで拡大・パンできる。Esc または背景のクリックで閉じる。Mermaid の図はキーボード(Enter)でも開ける。図は背景が透明なため、半透明の背景越しにページが重なると線が見えなくなる。図は不透明なパネル(ライトは白、ダークは `neutral-900`。Mermaid の配色がテーマに追従するため、線とパネルのコントラストが保たれる)に載せる。
- `.md` の関連付けは `bundle.fileAssociations`(`md` / `markdown` / `mdown` / `mkd`、`role: Viewer`)で設定する。
  - Tauri が生成する `.desktop` は `Exec=mvm` で `%F` が付かず、ファイルマネージャーからの起動でパスが渡らない。`src-tauri/desktop-template.desktop` を `bundle.linux.deb.desktopTemplate` / `rpm.desktopTemplate` に指定し、`Exec={{exec}} %F` としている(deb で生成結果を確認)。
  - macOS は Finder からの起動時に引数ではなく `RunEvent::Opened` でパスが渡されるため、現状は未対応(関連付けはするが、開いたファイルは表示されない)。
- CI(`.github/workflows/ci.yml`)は、フロント(型検査、テスト、ビルド)と Rust(clippy `-D warnings`、テスト。Ubuntu / Windows / macOS)を実行する。Rust のビルドには `dist/` が必要なため、先にフロントをビルドする。開発サーバは使わない。
- リリース(`.github/workflows/release.yml`)は `v*` タグの push で、`tauri-apps/tauri-action` により Ubuntu / Windows / macOS(arm64 と Intel)の配布物をドラフトリリースに添付する。公開は手動。シークレットは `GITHUB_TOKEN` のみ。コード署名と公証は未設定。
  - ドラフトは `draft` ジョブがタグとバージョンの一致を確認してから1つだけ用意し、OS ごとのジョブは渡されたリリース ID に添付する。OS ごとのジョブに作成させると、同時に実行されたときにドラフトが複数できる(v0.6.0 で発生)。
  - 再実行では同じタグのドラフトを再利用し、同名の配布物を置き換える。ドラフトが2つ以上ある場合と、公開済みのリリースがある場合は、変更せずに失敗する。
- どちらのワークフローも `actionlint` で検証し、GitHub 上で実行済み。ただし `release.yml` の `draft` ジョブとリリース ID の受け渡しは、タグの push では未確認。

## Excel(.xlsx)の表示

### 方針

対象の設計資料(業務フロー図)は、セルがほぼ空で、内容の大半が図形(`xdr:sp` / `xdr:cxnSp` / `xdr:pic`)である。ExcelJS は描画の配置を解釈する処理が画像(`xdr:pic`)だけで、図形とグラフを読み捨てるため、`xl/drawings/drawingN.xml`(DrawingML)を自前で解析して SVG に描画する。

### 構成

- Rust: `read_bytes(id)` が、バイト列を `tauri::ipc::Response` で返す(JSON の数値配列にしない)。ファイル種別の判定は拡張子(`xlsx`)で、Markdown は従来どおり `read_markdown`。登録・監視・セッションは Markdown と共通で、ディレクトリの展開対象にも `xlsx` を加えた。Excel の一時ファイル(`~$name.xlsx`)は除く。
- フロント(`src/lib/xlsx/`): zip の展開に `fflate`、XML の解析に `@xmldom/xmldom` を使う(ブラウザの `DOMParser` ではなく xmldom にして、vitest(Node)でも同じ実装で検証できるようにした)。`xml.ts`(名前空間の接頭辞を無視する走査)、`color.ts`、`theme.ts`、`styles.ts`、`numfmt.ts`、`sheet.ts`(セル・列幅・行高・結合)、`layout.ts`(座標)、`drawing.ts`(図形)、`geometry.ts`(プリセット図形の SVG パス。純関数)、`workbook.ts`(zip 全体)。
- 表示: `SheetSvg.tsx` がシート全体を 1 つの SVG に描き、`XlsxView.tsx` がシートのタブ、拡大縮小、ドラッグでの移動を持つ。テキストは SVG の `<text>` ではなく `<foreignObject>` に HTML を置き、折り返し・揃え・縦書きをブラウザに任せる。`XlsxView` は xlsx を開くときだけ読み込む(別チャンク約 125KB)。

### 座標と寸法

- 図形の位置は、アンカー(`from` / `to` のセルと EMU のオフセット)から求める。列幅は文字数なので、`px = round(width × mdw)`(mdw は既定フォントの最大桁幅)。mdw は、既定フォントが Calibri・Arial などなら 7、それ以外(Meiryo UI、游ゴシック)は 8 とした。13 ファイルで、図形の絶対座標(`xfrm`)とアンカーから求めた位置の差が最小になる値(8)を選んだ。行高は `pt × 96/72`。
- 回転した図形のアンカーは、回転後の外接矩形になる。`xfrm` の `ext` は回転前の大きさなので、外接矩形との拡縮比で補正した回転前の矩形を、アンカーの中心に置く(`unrotatedRect`)。補正しないと、90° 回転したコネクタが 90° 倒れた長さで描かれる。
- グループの子は、`chOff` / `chExt` の座標系から、グループの絶対矩形への変換で配置する(入れ子に対応)。
- 回転と反転は、図形の中心を基準にした SVG の変換で表す。テキストは反転させず、反転した図形に対しては、テキスト領域だけを鏡像の位置に置く。

### スタイル

- 図形の塗りと線は、`spPr` の指定を優先し、なければ `xdr:style` の参照(`fillRef` / `lnRef` / `fontRef`)の色を使う。線幅は、`ln@w` がなければテーマの `lnStyleLst` の `lnRef idx` 番目。
- 色は `srgbClr` / `schemeClr` / `sysClr` / `prstClr` に対応し、変換 `lumMod` / `lumOff`(HSL の明度)、`tint`、`shade`、`alpha` を文書順に適用する。
- 矢印の端点は、色・種類・大きさの組ごとに SVG の `<marker>` を作る(`context-stroke` に依存しない)。
- 縦書きは、`vert` が文字を 90° 回転、`eaVert` が日本語の縦書き、`vert270` が 270° 回転で、CSS の `writing-mode` と `text-orientation` に対応させる。
- 初期倍率は、シートに保存された `zoomScale` を使い、なければ幅に合わせる。ファイルが更新されて再読み込みされたときは、選択中のシートと倍率を保つ。

### 対応範囲と制約

- 図形は 18 種類(`rect`、`roundRect`、`ellipse`、`triangle`、`diamond`、`flowChartInputOutput`、`flowChartDocument`、`flowChartMagneticDisk`、`foldedCorner`、`wedgeRectCallout`、`wedgeRoundRectCallout`、`arc`、`line`、`straightConnector1`、`bentConnector2` から `5`)。サンプル 13 ファイルの図形をすべて含む。未対応の種類は外接する矩形で代用し、種類と個数をツールバーに出す。
- 画像は PNG / JPEG / GIF / SVG / BMP / WebP に対応する。Excel は PNG を本体にし、SVG を拡張(`svgBlip`)に持つため、SVG があれば優先する。EMF / WMF は対象外。
- 未対応: グラフ(`graphicFrame`)、SmartArt、条件付き書式、セル内のリッチテキスト(プレーンテキストで表示)、ウィンドウ枠の固定、パターン塗りと画像塗り(パターンは前景色の単色で近似、画像塗りは塗りなし)、セルのグラデーション塗り(先頭の色の単色)、`.xls` と `.xlsm`。
- 本文の検索は Markdown のみ。Excel はファイル名が対象。
- Excel のフォント(Meiryo UI など)がない環境では代替フォントになり、文字の折り返し位置が変わる。折り返しやクリップは再現せず、図形の外にはみ出した文字はそのまま表示する。

### 検証

- 単体テスト: 幾何(`geometry.test.ts`)、数値書式、色、回転図形の補正、合成した xlsx(`workbook.test.ts`。zip を `fflate` で組み立て、結合・グループ変換・回転コネクタ・画像・未対応図形の報告を検証)。
- 実ファイル: `samples.test.ts` は、環境変数 `XLSX_SAMPLES` にフォルダを指定したときだけ実行する(資料は非公開で、リポジトリに含めない)。13 ファイルの全シートが例外なく解析でき、図形の個数が XML の集計と一致した(例: 1 シートのファイルで 649 + 263 + 51 = 963)。
- 実機(ヘッドレス Wayland): 3 ファイルを表示して確認した。LibreOffice で PDF に変換した出力とも目視で比較した。回転したコネクタの位置、縦書きの向き、再読み込み時の状態保持は、この確認で見つかった不具合を修正した。
- 実機で確認していない: Windows と macOS での表示、Excel 本体との画素単位の比較。

## TODO

- ウィキリンク(`[[name]]`、`[[name|表示名]]`、`[[name#見出し]]`)。現状はテキスト `[[name]]` のまま表示する(パイプラインに対応するプラグインがない)。実装するときは、解決方式(開いているファイルのディレクトリ基準か、vault 全体のファイル名検索か)を先に決める。

## 未検証事項

実装前に context7 または実機で確認する。

- `dragDropEnabled` を有効にしたとき、Windows で WebView 内の HTML5 DnD が無効になるか
- `bundle.fileAssociations` の設定方法
- ドラッグ&ドロップ(`onDragDropEvent`)とファイル選択ダイアログの実機動作
- 配布物のインストールと起動(CI は 2026-10-05、リリース `release.yml` は v0.1.0 のタグ push で全ジョブ成功し、ドラフトリリースに deb / rpm / AppImage / msi / NSIS / dmg(arm64・Intel)を添付できた。生成物は起動して確認していない)
- ファイルマネージャーのダブルクリックで `.md` が開くこと(`.desktop` の内容のみ確認)
- macOS の `RunEvent::Opened` への対応
- Windows / macOS での GUI の動作(CI でビルドとテストのみ確認。Linux 以外では起動して確認していない)
- Excel: 図形・グラフ・SmartArt を含む他の資料での再現度(確認したのは業務フロー図 13 ファイルのみ)
- mo の監視ライブラリが fsnotify か fswatcher か(mo の CLAUDE.md と go.mod の記述が食い違っている。ソース未読)
