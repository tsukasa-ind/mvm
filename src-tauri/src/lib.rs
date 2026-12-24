mod files;
mod launch;
mod pattern;
mod scan;
mod session;
mod tabs;
mod watcher;

use files::{file_id, resolve_image, OpenedFile, Registry};
use launch::LaunchQueue;
use pattern::{is_viewable, WatchPattern};
use scan::{expand, parse_args, scan_pattern, CliOptions, Expansion, ParsedArgs};
use serde::Serialize;
use session::{ClosedFile, SessionFile, SessionTab};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex};
use tabs::{RenameError, TabRef, Tabs};
use tauri::{AppHandle, Emitter, Manager, State};
use watcher::DirWatcher;

const DEFAULT_TAB_ID: &str = "main";

/// 2つ目以降の起動の (argv, cwd)。フロントとの間では配列として受け渡す
type Launch = (Vec<String>, PathBuf);

/// フロントが起動時の状態を受け取るまでの2つ目以降の起動。
/// single-instance のコールバックは `AppState` の登録前にも呼ばれうるため、state ではなく static に置く
static LAUNCHES: LaunchQueue<Launch> = LaunchQueue::new();

struct AppState {
    registry: Registry,
    watcher: DirWatcher,
    /// タブの名前、タブごとのファイル所属、監視パターン、閉じた履歴
    tabs: Mutex<Tabs>,
    /// アクティブなタブ。フロントの `save_session` と `close_tab` で更新し、タブを指定しない起動引数の追加先に使う。
    /// `tabs` と同時にロックするときは `tabs` を先に取る
    active_tab: Mutex<String>,
    session_path: PathBuf,
    /// 起動時の状態。最初の `get_startup` で `layout` などに反映して取り除く
    startup: Mutex<Option<Startup>>,
    /// タブとファイルの並び順、選択中のファイル。`save_session` で更新し、`current_view` で `tabs` と突き合わせて使う
    layout: Mutex<Vec<SessionTab>>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct OpenFilesPayload {
    files: Vec<OpenedFile>,
    /// 追加先のタブ。存在しなければフロントが `tab_title` の名前で作る
    tab_id: String,
    tab_title: String,
    /// 先頭のファイルを選択するか。監視パターンによる自動追加では表示中のファイルを維持する
    select: bool,
    /// この通知の元になった起動。通知が届く前にタブが閉じられていたら、フロントが `relaunch` に渡して処理し直す
    launch: Option<Launch>,
}

#[derive(Serialize, Clone)]
struct FileChangedPayload {
    id: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct RestoredTab {
    id: String,
    title: String,
    file_ids: Vec<String>,
    active_file_id: Option<String>,
}

impl RestoredTab {
    fn empty(tab: TabRef) -> Self {
        Self {
            id: tab.id,
            title: tab.title,
            file_ids: Vec::new(),
            active_file_id: None,
        }
    }
}

/// 復元するタブの中の `tab` の位置。なければ末尾に加える。
fn restored_index(tabs: &mut Vec<RestoredTab>, tab: TabRef) -> usize {
    match tabs.iter().position(|known| known.id == tab.id) {
        Some(index) => index,
        None => {
            tabs.push(RestoredTab::empty(tab));
            tabs.len() - 1
        }
    }
}

/// `get_startup` の戻り値
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct View {
    tabs: Vec<RestoredTab>,
    active_tab_id: String,
    /// `tabs` が参照するファイル
    files: Vec<OpenedFile>,
}

#[derive(Default, Debug, PartialEq)]
struct Startup {
    tabs: Vec<RestoredTab>,
    active_tab_id: String,
    /// `tabs` が参照するファイル
    files: Vec<OpenedFile>,
    /// 起動引数で渡されたファイル。`cli_tab` に加えて選択する
    cli_files: Vec<OpenedFile>,
    /// `cli_files` の追加先のタブの id
    cli_tab: String,
    cli_tab_title: String,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum ReadError {
    Missing,
    Failed { message: String },
}

/// ファイルをタブに加える経緯。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Origin {
    /// 起動引数・ダイアログなど明示的に開いた。タブの閉じた履歴から外す
    Explicit,
    /// 監視パターンによる自動追加。タブが閉じられた・ファイルが閉じられた後なら加えない
    Pattern,
}

impl AppState {
    /// ファイルをタブに加えて登録し、親ディレクトリを監視する。画像の asset protocol の許可は `resolve_markdown_image` が画像ごとに行う。
    /// `tabs` のロックを保持して呼び、同時の登録や `close_files` / `close_tab` と直列化する。
    /// タブが開いていないか、`Origin::Pattern` で加える対象でなくなっていれば None。
    fn register(
        &self,
        tabs: &mut Tabs,
        path: &Path,
        tab: &str,
        origin: Origin,
    ) -> Option<OpenedFile> {
        let added = match origin {
            Origin::Explicit => tabs.add_member(tab, path),
            Origin::Pattern => tabs.add_pending(tab, path),
        };
        added.then(|| {
            self.registry
                .insert_with(path, || match self.watcher.watch_file(path) {
                    Ok(()) => true,
                    Err(err) => {
                        eprintln!("watch failed: {}: {err}", path.display());
                        false
                    }
                })
        })
    }

    fn register_all(&self, tabs: &mut Tabs, paths: &[PathBuf], tab: &str) -> Vec<OpenedFile> {
        paths
            .iter()
            .filter_map(|path| self.register(tabs, path, tab, Origin::Explicit))
            .collect()
    }

    /// 監視パターンに一致したファイルを `tab` に加える。判定の後にタブやファイルが閉じられたものは加えない
    /// (タブを復活させない)。加えたものがなければ None。
    fn register_matches(&self, paths: &[PathBuf], tab: &str) -> Option<(TabRef, Vec<OpenedFile>)> {
        let mut tabs = self.tabs.lock().unwrap();
        let files: Vec<OpenedFile> = paths
            .iter()
            .filter_map(|path| self.register(&mut tabs, path, tab, Origin::Pattern))
            .collect();
        let tab = tabs.get(tab)?;
        (!files.is_empty()).then_some((tab, files))
    }

    /// パターンを `tab` のものとして登録する。新しいパターンだけ監視を始め、監視に失敗したものは登録しない
    /// (タブを閉じたときの `unwatch_dir` と対にするため)。
    fn add_patterns(&self, tabs: &mut Tabs, patterns: Vec<WatchPattern>, tab: &str) {
        for pattern in patterns {
            let result = tabs.add_pattern_with(tab, pattern, |pattern| {
                self.watcher
                    .watch_dir(&pattern.base, pattern.recursive)
                    .map_err(|err| format!("{}: {err}", pattern.base.display()))
            });
            if let Err(err) = result {
                eprintln!("watch failed: {err}");
            }
        }
    }

    /// 起動引数の追加先を決め、ファイルと監視パターンを登録する。`name` は `--tab` の値で、title として解決する。
    /// 追加先の決定から登録までを1つのロック内で行い、同時の改名やタブの削除で別のタブに入らないようにする。
    fn open_launch(&self, name: Option<&str>, expansion: Expansion) -> (TabRef, Vec<OpenedFile>) {
        let mut tabs = self.tabs.lock().unwrap();
        let tab = match name {
            Some(name) => tabs.resolve_title(name),
            None => {
                let active = self.active_tab.lock().unwrap().clone();
                tabs.get(&active)
                    .or_else(|| tabs.first())
                    .unwrap_or_else(|| tabs.resolve_title(DEFAULT_TAB_ID))
            }
        };
        let files = self.register_all(&mut tabs, &expansion.files, &tab.id);
        self.add_patterns(&mut tabs, expansion.patterns, &tab.id);
        (tab, files)
    }

    /// 開いているタブにファイルを加える。タブが閉じられていれば None。
    fn open_in_tab(&self, paths: &[PathBuf], tab: &str) -> Option<Vec<OpenedFile>> {
        let mut tabs = self.tabs.lock().unwrap();
        tabs.get(tab)?;
        Some(self.register_all(&mut tabs, paths, tab))
    }

    /// 「タブ N」を作ってファイルを加える。ファイルがなければタブを作らずに None。
    fn open_in_new_tab(&self, paths: &[PathBuf]) -> Option<(TabRef, Vec<OpenedFile>)> {
        if paths.is_empty() {
            return None;
        }
        let mut tabs = self.tabs.lock().unwrap();
        let tab = tabs.create_numbered();
        let files = self.register_all(&mut tabs, paths, &tab.id);
        Some((tab, files))
    }

    /// 登録と監視を解除する。監視に失敗していたファイルは、他の用途の参照数を減らさないよう unwatch しない。
    fn release(&self, id: &str) {
        if let Some(removed) = self.registry.remove(id) {
            if removed.watched {
                self.watcher.unwatch_file(&removed.path);
            }
        }
    }

    /// `tab_id` からファイルを外す。どのタブも持たなくなったときだけ、登録と監視を解除する。
    fn close_files(&self, tab_id: &str, ids: &[String]) {
        let mut tabs = self.tabs.lock().unwrap();
        for id in ids {
            let Some(path) = self.registry.get(id) else {
                continue;
            };
            if tabs.close_file(tab_id, &path) {
                self.release(id);
            }
        }
    }

    /// タブを閉じる。タブの監視パターンと閉じた履歴を消し、どのタブも持たなくなったファイルを解除する。
    /// `active_tab_id` は閉じた後に選択されるタブ。最後の1つは閉じずに false。
    fn close_tab(&self, tab_id: &str, active_tab_id: &str) -> bool {
        let mut tabs = self.tabs.lock().unwrap();
        let Some((patterns, released)) = tabs.close_tab(tab_id) else {
            return false;
        };
        for pattern in patterns {
            self.watcher.unwatch_dir(&pattern.base);
        }
        for path in released {
            self.release(&file_id(&path));
        }
        self.set_active(&tabs, active_tab_id);
        true
    }

    /// 閉じる前に送られた保存などが、閉じたタブをアクティブに戻さないよう、開いているタブだけを受け付ける。
    fn set_active(&self, tabs: &Tabs, tab_id: &str) {
        if tabs.get(tab_id).is_some() {
            *self.active_tab.lock().unwrap() = tab_id.to_string();
        }
    }

    /// 保存する内容を組み立てる。フロントと Rust の両方で開いているタブと、その監視パターン・閉じた履歴だけを含める。
    /// フロントにまだ届いていないタブは、届いた後の保存で書き出される。
    fn session_file(&self, mut saved: Vec<SessionTab>, active_tab_id: &str) -> SessionFile {
        let tabs = self.tabs.lock().unwrap();
        self.set_active(&tabs, active_tab_id);
        saved.retain(|tab| tabs.get(&tab.id).is_some());
        *self.layout.lock().unwrap() = saved.clone();
        let is_saved = |id: &str| saved.iter().any(|tab| tab.id == id);
        let mut patterns = tabs.patterns();
        patterns.retain(|pattern| is_saved(&pattern.tab));
        let closed = tabs
            .closed()
            .into_iter()
            .filter(|(tab, _)| is_saved(tab))
            .map(|(tab, path)| ClosedFile { tab, path })
            .collect();
        let active = self.active_tab.lock().unwrap().clone();
        SessionFile::new(saved, active, patterns, closed)
    }

    /// 起動引数を反映した起動時の並び順と選択を、`current_view` の元にする。
    fn apply_startup(&self, startup: Startup) {
        let Startup {
            mut tabs,
            cli_files,
            cli_tab,
            cli_tab_title,
            ..
        } = startup;
        let index = restored_index(
            &mut tabs,
            TabRef {
                id: cli_tab.clone(),
                title: cli_tab_title,
            },
        );
        let target = &mut tabs[index];
        if let Some(first) = cli_files.first() {
            target.active_file_id = Some(first.id.clone());
        }
        for file in cli_files {
            if !target.file_ids.contains(&file.id) {
                target.file_ids.push(file.id);
            }
        }
        let owner = self.tabs.lock().unwrap();
        self.set_active(&owner, &cli_tab);
        *self.layout.lock().unwrap() = tabs
            .into_iter()
            .map(|tab| SessionTab {
                id: tab.id,
                title: tab.title,
                files: tab
                    .file_ids
                    .iter()
                    .filter_map(|id| self.registry.get(id))
                    .collect(),
                active_file: tab.active_file_id.and_then(|id| self.registry.get(&id)),
            })
            .collect();
    }

    /// フロントに渡す現在の状態。開いているタブ・名前・所属するファイルは `tabs` に従い、並び順と選択だけを `layout` から取る。
    /// `layout` にない (まだ保存されていない) タブとファイルは末尾に置く。
    fn current_view(&self) -> View {
        let tabs = self.tabs.lock().unwrap();
        let layout = self.layout.lock().unwrap();
        let position = |id: &str| layout.iter().position(|saved| saved.id == id);
        let mut open = tabs.open().to_vec();
        open.sort_by_key(|tab| position(&tab.id).unwrap_or(usize::MAX));
        let mut files: Vec<OpenedFile> = Vec::new();
        let restored: Vec<RestoredTab> = open
            .into_iter()
            .map(|tab| {
                let saved = position(&tab.id).map(|index| &layout[index]);
                let file_position =
                    |path: &PathBuf| saved?.files.iter().position(|known| known == path);
                let mut paths = tabs.members(&tab.id);
                paths.sort_by_key(|path| file_position(path).unwrap_or(usize::MAX));
                let active = match saved.map(|saved| &saved.active_file) {
                    // ファイルを選択していないタブ
                    Some(None) => None,
                    Some(Some(path)) if paths.contains(path) => Some(path),
                    // 選択していたファイルが閉じられたか、まだ保存されていないタブ
                    _ => paths.first(),
                };
                let active_file_id = active.map(|path| file_id(path));
                let opened: Vec<OpenedFile> =
                    paths.iter().map(|path| files::opened_file(path)).collect();
                let file_ids = opened.iter().map(|file| file.id.clone()).collect();
                for file in opened {
                    if !files.contains(&file) {
                        files.push(file);
                    }
                }
                RestoredTab {
                    file_ids,
                    active_file_id,
                    ..RestoredTab::empty(tab)
                }
            })
            .collect();
        let active_tab_id = self.active_tab.lock().unwrap().clone();
        View {
            tabs: restored,
            active_tab_id,
            files,
        }
    }
}

/// ファイル変更の通知と、監視パターンに一致する新規ファイルの、パターンを登録したタブへの自動追加。
fn on_fs_event(app: &AppHandle, paths: Vec<PathBuf>) {
    let state = app.state::<AppState>();
    for id in state
        .registry
        .ids_for_paths(paths.iter().map(PathBuf::as_path))
    {
        let _ = app.emit("file-changed", FileChangedPayload { id });
    }

    let existing: Vec<PathBuf> = paths.into_iter().filter(|path| path.is_file()).collect();
    let additions = state.tabs.lock().unwrap().pending_additions(&existing);
    let mut by_tab: Vec<(String, Vec<PathBuf>)> = Vec::new();
    for (tab, path) in additions {
        match by_tab.iter_mut().find(|(owner, _)| *owner == tab) {
            Some((_, group)) => group.push(path),
            None => by_tab.push((tab, vec![path])),
        }
    }
    for (tab, group) in by_tab {
        let Some((tab, files)) = state.register_matches(&group, &tab) else {
            continue;
        };
        let _ = app.emit(
            "open-files",
            OpenFilesPayload {
                files,
                tab_id: tab.id,
                tab_title: tab.title,
                select: false,
                launch: None,
            },
        );
    }
}

/// 起動引数を展開する。`-w` がなければ監視パターンは登録しない。
fn expand_launch(parsed: &ParsedArgs, cwd: &Path) -> Expansion {
    let mut expansion = expand(&parsed.targets, cwd, parsed.options);
    if !parsed.options.watch {
        expansion.patterns.clear();
    }
    expansion
}

/// 保存済みセッション、監視パターンの再走査、起動引数から起動時の状態を組み立てる。
fn build_startup(state: &AppState, args: &[String], cwd: &Path) -> Startup {
    let mut files: Vec<OpenedFile> = Vec::new();
    let mut tabs: Vec<RestoredTab> = Vec::new();
    let mut active_tab_id = DEFAULT_TAB_ID.to_string();

    if let Some(saved) = session::load(&state.session_path) {
        let mut owner = state.tabs.lock().unwrap();
        // 一覧にないタブの履歴とパターンは登録されないため、先にタブを開く
        for tab in &saved.tabs {
            // 旧バージョンは title を見ずに `--tab` を解決するため、title の重複したセッションを保存しうる
            let opened = owner.ensure(&tab.id, &tab.title);
            restored_index(&mut tabs, opened);
        }
        owner.restore_closed(
            saved
                .closed_files()
                .into_iter()
                .map(|closed| (closed.tab, closed.path)),
        );
        for pattern in saved.patterns {
            let tab = pattern.tab.clone();
            state.add_patterns(&mut owner, vec![pattern], &tab);
        }
        active_tab_id = saved.active_tab_id;
        for tab in saved.tabs {
            // 同じ id のタブが複数あれば、最初のタブにまとめる
            let Some(restored) = tabs.iter_mut().find(|known| known.id == tab.id) else {
                continue;
            };
            for path in tab.files.iter().filter(|path| path.is_file()) {
                let Some(file) = state.register(&mut owner, path, &tab.id, Origin::Explicit) else {
                    continue;
                };
                if !restored.file_ids.contains(&file.id) {
                    restored.file_ids.push(file.id.clone());
                    files.push(file);
                }
            }
            if restored.active_file_id.is_none() {
                restored.active_file_id = tab
                    .active_file
                    .filter(|path| path.is_file())
                    .map(|path| file_id(&path));
            }
        }
    }
    if !tabs.iter().any(|tab| tab.id == active_tab_id) {
        if tabs.is_empty() {
            let mut owner = state.tabs.lock().unwrap();
            tabs.push(RestoredTab::empty(
                owner.ensure(DEFAULT_TAB_ID, DEFAULT_TAB_ID),
            ));
        }
        active_tab_id = tabs[0].id.clone();
    }
    *state.active_tab.lock().unwrap() = active_tab_id.clone();

    // 前回終了後に監視パターンへ追加されたファイルを、パターンを登録したタブへ加える
    let patterns = state.tabs.lock().unwrap().patterns();
    for pattern in patterns {
        let Some((tab, added)) = state.register_matches(&scan_pattern(&pattern), &pattern.tab)
        else {
            continue;
        };
        let index = restored_index(&mut tabs, tab);
        tabs[index]
            .file_ids
            .extend(added.iter().map(|file| file.id.clone()));
        files.extend(added);
    }

    let parsed = parse_args(args);
    let (cli_tab, cli_files) =
        state.open_launch(parsed.tab.as_deref(), expand_launch(&parsed, cwd));

    Startup {
        tabs,
        active_tab_id,
        files,
        cli_files,
        cli_tab: cli_tab.id,
        cli_tab_title: cli_tab.title,
    }
}

/// 2つ目以降の起動を処理する。フロントに伝えるもの (ファイル、指定されたタブ、監視パターン) がなければ None。
fn process_launch(state: &AppState, argv: &[String], cwd: &Path) -> Option<OpenFilesPayload> {
    let parsed = parse_args(argv);
    let expansion = expand_launch(&parsed, cwd);
    let watches = !expansion.patterns.is_empty();
    let (tab, files) = state.open_launch(parsed.tab.as_deref(), expansion);
    // タブを指定した起動は、ファイルがなくてもそのタブを作って選択する
    let select = !files.is_empty() || parsed.tab.is_some();
    // 監視パターンだけの起動も、閉じる途中のタブに登録されたときにフロントが処理し直せるよう通知する
    (select || watches).then_some(OpenFilesPayload {
        files,
        tab_id: tab.id,
        tab_title: tab.title,
        select,
        launch: Some((argv.to_vec(), cwd.to_path_buf())),
    })
}

/// フロントが起動時の状態を受け取る前に届いた起動を、起動時の状態に合流させる。
/// 起動引数でファイルもタブも指定していなければ、最初の起動を起動引数として扱う (フロントが選択する)。
/// 起動引数の追加先と同じタブへの起動はそのファイルに加え、別のタブへの起動は復元するタブに加える。
fn merge_launch(startup: &mut Startup, launch: OpenFilesPayload) {
    let cli_requested = !startup.cli_files.is_empty() || startup.cli_tab != startup.active_tab_id;
    if !cli_requested {
        startup.cli_tab = launch.tab_id.clone();
        startup.cli_tab_title = launch.tab_title.clone();
    }
    if launch.tab_id == startup.cli_tab {
        for file in launch.files {
            if !startup.cli_files.iter().any(|known| known.id == file.id) {
                startup.cli_files.push(file);
            }
        }
        return;
    }
    let index = restored_index(
        &mut startup.tabs,
        TabRef {
            id: launch.tab_id,
            title: launch.tab_title,
        },
    );
    let tab = &mut startup.tabs[index];
    if let Some(first) = launch.files.first() {
        tab.active_file_id = Some(first.id.clone());
    }
    for file in launch.files {
        if !tab.file_ids.contains(&file.id) {
            tab.file_ids.push(file.id.clone());
        }
        if !startup.files.iter().any(|known| known.id == file.id) {
            startup.files.push(file);
        }
    }
}

/// 現在の状態を返す。最初の呼び出しでは、保留していた起動を起動時の状態に合流させてから反映し、以後の起動は `open-files` で通知する。
/// 2回目以降 (WebView の再読み込みと、開発時の StrictMode による再実行) は、起動引数を再適用しない。
fn take_startup(state: &AppState, launches: &LaunchQueue<Launch>) -> View {
    let mut startup = state.startup.lock().unwrap();
    if let Some(mut startup) = startup.take() {
        launches.drain_into(|pending| {
            for (argv, cwd) in pending {
                if let Some(launch) = process_launch(state, &argv, &cwd) {
                    merge_launch(&mut startup, launch);
                }
            }
        });
        state.apply_startup(startup);
    }
    state.current_view()
}

#[tauri::command]
fn get_startup(state: State<'_, AppState>) -> View {
    take_startup(&state, &LAUNCHES)
}

/// `base_dir` 基準でパスを解決し、ディレクトリは Markdown ファイルに展開する。存在しないものは除外する。
fn resolve_paths(base_dir: &str, paths: &[String], recursive: bool) -> Vec<PathBuf> {
    let base = Path::new(base_dir);
    let mut resolved: Vec<PathBuf> = Vec::new();
    for path in paths {
        // glob は解釈しない。Markdown 内の相対リンクが `*` を含んでも、基準外のファイルを開かないため
        let expanded = match base.join(path).canonicalize() {
            Ok(target) if target.is_file() => {
                if is_viewable(&target) {
                    vec![target]
                } else {
                    Vec::new()
                }
            }
            Ok(target) if target.is_dir() => {
                expand(
                    &[target.to_string_lossy().into_owned()],
                    base,
                    CliOptions {
                        recursive,
                        watch: false,
                    },
                )
                .files
            }
            _ => Vec::new(),
        };
        for file in expanded {
            if !resolved.contains(&file) {
                resolved.push(file);
            }
        }
    }
    resolved
}

/// ドラッグ&ドロップ、ダイアログ、相対リンク、「別のタブへ追加」で開くパスを `tab_id` に登録する。
/// タブが閉じられていれば、登録せずに None を返す。
#[tauri::command]
fn open_paths(
    state: State<'_, AppState>,
    base_dir: String,
    paths: Vec<String>,
    recursive: bool,
    tab_id: String,
) -> Option<Vec<OpenedFile>> {
    state.open_in_tab(&resolve_paths(&base_dir, &paths, recursive), &tab_id)
}

/// 絶対パスのファイルを新しいタブで開く。開けるファイルがなければ、タブを作らずに None を返す。
#[tauri::command]
fn open_paths_in_new_tab(
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Option<OpenFilesPayload> {
    let (tab, files) = state.open_in_new_tab(&resolve_paths("/", &paths, false))?;
    Some(OpenFilesPayload {
        files,
        tab_id: tab.id,
        tab_title: tab.title,
        select: true,
        launch: None,
    })
}

/// 通知が届く前に追加先のタブが閉じられた起動を、もう一度処理する。
#[tauri::command]
fn relaunch(state: State<'_, AppState>, launch: Launch) -> Option<OpenFilesPayload> {
    let (argv, cwd) = launch;
    process_launch(&state, &argv, &cwd)
}

/// 「タブ N」を作る。
#[tauri::command]
fn create_tab(state: State<'_, AppState>) -> TabRef {
    state.tabs.lock().unwrap().create_numbered()
}

/// タブの title を変える。以後の `--tab` は、`save_session` を待たずに新しい title で解決する。
#[tauri::command]
fn rename_tab(
    state: State<'_, AppState>,
    tab_id: String,
    title: String,
) -> Result<String, RenameError> {
    state.tabs.lock().unwrap().rename(&tab_id, &title)
}

#[tauri::command]
fn read_markdown(state: State<'_, AppState>, id: String) -> Result<String, ReadError> {
    let path = state.registry.get(&id).ok_or(ReadError::Missing)?;
    std::fs::read_to_string(&path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => ReadError::Missing,
        _ => ReadError::Failed {
            message: err.to_string(),
        },
    })
}

/// ファイル `id` の Markdown 内の画像参照を絶対パスに解決し、そのファイルだけ asset protocol で表示できるようにする。
/// 開いたファイルのディレクトリ外を `../` で参照する画像のため。
#[tauri::command]
fn resolve_markdown_image(app: AppHandle, id: String, reference: String) -> Option<String> {
    let path = app.state::<AppState>().registry.get(&id)?;
    let image = resolve_image(&reference, path.parent()?)?;
    if let Err(err) = app.asset_protocol_scope().allow_file(&image) {
        eprintln!("asset scope failed: {}: {err}", image.display());
        return None;
    }
    Some(image.to_string_lossy().into_owned())
}

/// Excel などバイナリのファイルを、そのままのバイト列で返す (JSON の数値配列にしない)。
#[tauri::command]
fn read_bytes(state: State<'_, AppState>, id: String) -> Result<tauri::ipc::Response, ReadError> {
    let path = state.registry.get(&id).ok_or(ReadError::Missing)?;
    std::fs::read(&path)
        .map(tauri::ipc::Response::new)
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => ReadError::Missing,
            _ => ReadError::Failed {
                message: err.to_string(),
            },
        })
}

/// `tab_id` からファイルを外す。どのタブも持たなくなったときだけ、登録と監視を解除する。
#[tauri::command]
fn close_files(state: State<'_, AppState>, tab_id: String, ids: Vec<String>) {
    state.close_files(&tab_id, &ids);
}

/// タブを閉じる。`active_tab_id` は閉じた後に選択されるタブ。既に閉じたタブを渡しても結果は変わらない。
/// 最後の1つは閉じずに false を返す。
#[tauri::command]
fn close_tab(state: State<'_, AppState>, tab_id: String, active_tab_id: String) -> bool {
    state.close_tab(&tab_id, &active_tab_id)
}

#[tauri::command]
fn save_session(
    state: State<'_, AppState>,
    tabs: Vec<SessionTab>,
    active_tab_id: String,
) -> Result<(), String> {
    let session = state.session_file(tabs, &active_tab_id);
    session::save(&state.session_path, &session).map_err(|err| err.to_string())
}

fn focus_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut builder = tauri::Builder::default();

    // single-instance は他のプラグインより先に登録する必要がある
    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            // AppState の登録前・フロントの準備前に届いた起動は積んでおき、get_startup で合流させる
            if let Some((argv, cwd)) = LAUNCHES.push_or_pass((argv, PathBuf::from(cwd))) {
                // 準備完了は AppState の登録後なので、ここで None になることはない
                if let Some(state) = app.try_state::<AppState>() {
                    if let Some(payload) = process_launch(&state, &argv, &cwd) {
                        let _ = app.emit("open-files", payload);
                    }
                }
            }
            focus_main_window(app);
        }));
    }

    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            // デバウンサのスレッドで重い処理をしないよう、イベントは別スレッドへ渡す
            let (sender, receiver) = mpsc::channel::<Vec<PathBuf>>();
            let watcher = DirWatcher::new(move |paths| {
                let _ = sender.send(paths);
            })?;
            let session_path = app.path().app_data_dir()?.join("session.json");
            app.manage(AppState {
                registry: Registry::default(),
                watcher,
                tabs: Mutex::new(Tabs::default()),
                active_tab: Mutex::new(DEFAULT_TAB_ID.to_string()),
                session_path,
                startup: Mutex::new(None),
                layout: Mutex::default(),
            });

            let handle = app.handle().clone();
            std::thread::spawn(move || {
                for paths in receiver {
                    on_fs_event(&handle, paths);
                }
            });

            let args: Vec<String> = std::env::args_os()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            let cwd = std::env::current_dir()?;
            let state = app.state::<AppState>();
            let startup = build_startup(&state, &args, &cwd);
            *state.startup.lock().unwrap() = Some(startup);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_startup,
            open_paths,
            open_paths_in_new_tab,
            relaunch,
            read_markdown,
            read_bytes,
            resolve_markdown_image,
            close_files,
            close_tab,
            create_tab,
            rename_tab,
            save_session
        ])
        .run(tauri::generate_context!())
        .expect("error while running mvm");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn app_state(dir: &Path) -> AppState {
        AppState {
            registry: Registry::default(),
            watcher: DirWatcher::new(|_| {}).unwrap(),
            tabs: Mutex::new(Tabs::default()),
            active_tab: Mutex::new(DEFAULT_TAB_ID.to_string()),
            session_path: dir.join("session.json"),
            startup: Mutex::new(None),
            layout: Mutex::default(),
        }
    }

    fn open_tabs(state: &AppState, ids: &[&str]) {
        for id in ids {
            state.tabs.lock().unwrap().ensure(id, id);
        }
    }

    fn register(state: &AppState, path: &Path, tab: &str, origin: Origin) -> Option<OpenedFile> {
        state.register(&mut state.tabs.lock().unwrap(), path, tab, origin)
    }

    /// 正規化済みの一時ディレクトリと、その中の Markdown ファイル
    fn fixture(names: &[&str]) -> (tempfile::TempDir, PathBuf, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let files = names
            .iter()
            .map(|name| {
                let path = root.join(name);
                fs::write(&path, "# x").unwrap();
                path
            })
            .collect();
        (dir, root, files)
    }

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn opened(name: &str) -> OpenedFile {
        files::opened_file(Path::new(&format!("/d/{name}")))
    }

    #[test]
    fn closing_files_releases_only_files_owned_by_no_other_tab() {
        let (_dir, root, files) = fixture(&["shared.md", "only-a.md"]);
        let state = app_state(&root);
        open_tabs(&state, &["a", "b"]);
        let shared = register(&state, &files[0], "a", Origin::Explicit).unwrap();
        assert_eq!(
            register(&state, &files[0], "b", Origin::Explicit).unwrap(),
            shared
        );
        let only_a = register(&state, &files[1], "a", Origin::Explicit).unwrap();
        assert_eq!(state.watcher.entry(&root), Some((2, false)));

        state.close_files("a", &[shared.id.clone(), only_a.id.clone()]);
        assert_eq!(state.registry.get(&only_a.id), None);
        assert_eq!(state.registry.get(&shared.id), Some(files[0].clone()));
        assert_eq!(state.watcher.entry(&root), Some((1, false)));

        state.close_files("b", std::slice::from_ref(&shared.id));
        assert_eq!(state.registry.get(&shared.id), None);
        assert_eq!(state.watcher.entry(&root), None);
    }

    #[test]
    fn pattern_addition_after_closing_the_tab_is_dropped() {
        let (_dir, root, files) = fixture(&["new.md"]);
        let state = app_state(&root);
        open_tabs(&state, &["main", "spec"]);
        state.add_patterns(
            &mut state.tabs.lock().unwrap(),
            vec![WatchPattern {
                base: root.clone(),
                recursive: false,
                glob: None,
                tab: String::new(),
            }],
            "spec",
        );
        assert_eq!(state.watcher.entry(&root), Some((1, false)));
        let pending = state.tabs.lock().unwrap().pending_additions(&files);
        assert_eq!(pending.len(), 1);
        // 判定の後、登録の前にタブが閉じられた
        state.close_tab("spec", "main");
        assert_eq!(register(&state, &files[0], "spec", Origin::Pattern), None);
        assert!(!state.registry.contains_path(&files[0]));
        assert_eq!(state.watcher.entry(&root), None);
    }

    #[test]
    fn pattern_that_cannot_be_watched_is_not_registered() {
        let (_dir, root, files) = fixture(&["a.md"]);
        let state = app_state(&root);
        open_tabs(&state, &["main", "spec"]);
        register(&state, &files[0], "main", Origin::Explicit);
        state.add_patterns(
            &mut state.tabs.lock().unwrap(),
            vec![WatchPattern {
                base: root.join("missing"),
                recursive: true,
                glob: None,
                tab: String::new(),
            }],
            "main",
        );
        assert!(state.tabs.lock().unwrap().patterns().is_empty());
        // タブを閉じても、ファイルの監視の参照数以上には解除しない
        state.close_tab("main", "spec");
        assert_eq!(state.watcher.entry(&root), None);
    }

    #[test]
    fn launch_opens_files_or_selects_the_named_tab() {
        let (_dir, root, files) = fixture(&["a.md"]);
        let state = app_state(&root);
        let launch = process_launch(&state, &args(&["mvm", "a.md"]), &root).unwrap();
        assert_eq!(launch.tab_id, DEFAULT_TAB_ID);
        assert_eq!(launch.files, vec![files::opened_file(&files[0])]);
        let launch = process_launch(&state, &args(&["mvm", "-t", "spec"]), &root).unwrap();
        assert_eq!((launch.tab_id.as_str(), launch.files.len()), ("spec", 0));
        assert_eq!(process_launch(&state, &args(&["mvm"]), &root), None);
    }

    #[test]
    fn launches_before_get_startup_are_merged_into_startup() {
        let (_dir, root, files) = fixture(&["a.md", "b.md"]);
        let state = app_state(&root);
        let queue = LaunchQueue::new();
        // setup の完了前 (AppState の登録前を含む) に届いた起動
        assert!(queue
            .push_or_pass((args(&["mvm", "a.md"]), root.clone()))
            .is_none());
        assert!(queue
            .push_or_pass((args(&["mvm", "-t", "spec", "b.md"]), root.clone()))
            .is_none());
        *state.startup.lock().unwrap() = Some(build_startup(&state, &args(&["mvm"]), &root));

        let startup = take_startup(&state, &queue);
        assert_eq!(startup.active_tab_id, DEFAULT_TAB_ID);
        let main = &startup.tabs[0];
        assert_eq!(main.file_ids, vec![file_id(&files[0])]);
        assert_eq!(main.active_file_id, Some(file_id(&files[0])));
        let spec = startup.tabs.iter().find(|tab| tab.id == "spec").unwrap();
        assert_eq!(spec.file_ids, vec![file_id(&files[1])]);
        assert!(startup.files.contains(&files::opened_file(&files[1])));
        // StrictMode の2回目の取得でも同じ内容を返し、以後の起動は直接処理する
        assert_eq!(take_startup(&state, &queue), startup);
        assert!(queue
            .push_or_pass((args(&["mvm", "a.md"]), root.clone()))
            .is_some());
    }

    #[test]
    fn first_merged_launch_becomes_the_cli_request() {
        let mut startup = Startup {
            active_tab_id: "main".into(),
            cli_tab: "main".into(),
            cli_tab_title: "main".into(),
            ..Startup::default()
        };
        merge_launch(
            &mut startup,
            OpenFilesPayload {
                files: vec![opened("a.md")],
                tab_id: "spec".into(),
                tab_title: "spec".into(),
                select: true,
                launch: None,
            },
        );
        assert_eq!(startup.cli_tab, "spec");
        assert_eq!(startup.cli_files, vec![opened("a.md")]);
        // 同じタブへの後続の起動は重複なく加え、別のタブへの起動は復元するタブに加える
        merge_launch(
            &mut startup,
            OpenFilesPayload {
                files: vec![opened("a.md"), opened("b.md")],
                tab_id: "spec".into(),
                tab_title: "spec".into(),
                select: true,
                launch: None,
            },
        );
        merge_launch(
            &mut startup,
            OpenFilesPayload {
                files: vec![opened("c.md")],
                tab_id: "main".into(),
                tab_title: "main".into(),
                select: true,
                launch: None,
            },
        );
        assert_eq!(startup.cli_files, vec![opened("a.md"), opened("b.md")]);
        assert_eq!(
            startup.tabs,
            vec![RestoredTab {
                id: "main".into(),
                title: "main".into(),
                file_ids: vec![opened("c.md").id],
                active_file_id: Some(opened("c.md").id),
            }]
        );
        assert_eq!(startup.files, vec![opened("c.md")]);
    }

    /// id が spec、title が design のタブを持つセッションを保存する
    fn save_renamed_session(state: &AppState, root: &Path, files: &[PathBuf]) {
        let session = SessionFile::new(
            vec![
                session_tab("main", "main", &[]),
                session_tab("spec", "design", files),
            ],
            "main".into(),
            vec![WatchPattern {
                base: root.to_path_buf(),
                recursive: false,
                glob: None,
                tab: "spec".into(),
            }],
            vec![ClosedFile {
                tab: "spec".into(),
                path: root.join("closed.md"),
            }],
        );
        session::save(&state.session_path, &session).unwrap();
    }

    fn launch_target(launch: &OpenFilesPayload) -> (&str, &str) {
        (&launch.tab_id, &launch.tab_title)
    }

    #[test]
    fn renamed_session_restores_title_patterns_and_history() {
        let (_dir, root, files) = fixture(&["a.md", "b.md", "closed.md", "new.md"]);
        let state = app_state(&root);
        save_renamed_session(&state, &root, &files[..2]);
        let startup = build_startup(&state, &args(&["mvm"]), &root);
        assert_eq!(startup.tabs.len(), 2);
        let spec = &startup.tabs[1];
        assert_eq!((spec.id.as_str(), spec.title.as_str()), ("spec", "design"));
        assert_eq!(spec.active_file_id, Some(file_id(&files[1])));
        // 停止中に増えた new.md は改名したタブに入り、閉じた closed.md は入らない
        assert_eq!(
            spec.file_ids,
            vec![file_id(&files[0]), file_id(&files[1]), file_id(&files[3])]
        );
    }

    #[test]
    fn startup_resolves_tab_option_by_title() {
        let (_dir, root, files) = fixture(&["a.md"]);
        for (name, id) in [("design", "spec"), ("spec", "spec-2"), ("new", "new")] {
            let state = app_state(&root);
            save_renamed_session(&state, &root, &files);
            let startup = build_startup(&state, &args(&["mvm", "-t", name, "a.md"]), &root);
            assert_eq!(
                (startup.cli_tab.as_str(), startup.cli_tab_title.as_str()),
                (id, name)
            );
            assert_eq!(startup.cli_files, vec![files::opened_file(&files[0])]);
        }
    }

    #[test]
    fn running_instance_resolves_tab_option_by_title() {
        let (_dir, root, _files) = fixture(&["a.md"]);
        let state = app_state(&root);
        save_renamed_session(&state, &root, &[]);
        build_startup(&state, &args(&["mvm"]), &root);
        let launch =
            |name: &str| process_launch(&state, &args(&["mvm", "-t", name, "a.md"]), &root);
        assert_eq!(
            launch_target(&launch("design").unwrap()),
            ("spec", "design")
        );
        assert_eq!(launch_target(&launch("spec").unwrap()), ("spec-2", "spec"));
        // save_session を待たずに、直前の改名・作成・削除を反映する
        let rename = |id: &str, title: &str| state.tabs.lock().unwrap().rename(id, title);
        rename("spec", "final").unwrap();
        assert_eq!(launch_target(&launch("final").unwrap()), ("spec", "final"));
        assert_eq!(
            launch_target(&launch("design").unwrap()),
            ("design", "design")
        );
        assert_eq!(rename("spec", "design"), Err(RenameError::Duplicate));
        state.close_tab("spec", "main");
        assert_eq!(launch_target(&launch("final").unwrap()), ("final", "final"));
    }

    #[test]
    fn launch_pending_until_startup_resolves_tab_option_by_title() {
        let (_dir, root, files) = fixture(&["a.md", "b.md"]);
        let state = app_state(&root);
        save_renamed_session(&state, &root, &[]);
        let queue = LaunchQueue::new();
        for name in ["design", "spec", "spec"] {
            queue.push_or_pass((args(&["mvm", "-t", name, "b.md"]), root.clone()));
        }
        // 起動引数の追加先 (main) とは別のタブへの起動として合流させる
        let startup = build_startup(&state, &args(&["mvm", "a.md"]), &root);
        *state.startup.lock().unwrap() = Some(startup);
        let startup = take_startup(&state, &queue);
        assert_eq!(startup.active_tab_id, "main");
        let tabs: Vec<(&str, &str)> = startup
            .tabs
            .iter()
            .map(|tab| (tab.id.as_str(), tab.title.as_str()))
            .collect();
        assert_eq!(
            tabs,
            [("main", "main"), ("spec", "design"), ("spec-2", "spec")]
        );
        assert_eq!(startup.tabs[1].active_file_id, Some(file_id(&files[1])));
        assert_eq!(startup.tabs[2].file_ids, vec![file_id(&files[1])]);
    }

    #[test]
    fn launch_without_tab_option_goes_to_the_tab_selected_after_closing() {
        let (_dir, root, _files) = fixture(&["a.md"]);
        let state = app_state(&root);
        open_tabs(&state, &["first", "closing", "selected"]);
        state.close_tab("closing", "selected");
        let launch = || process_launch(&state, &args(&["mvm", "a.md"]), &root).unwrap();
        assert_eq!(launch().tab_id, "selected");
        // 閉じる前に送られた保存が後から処理されても、閉じたタブをアクティブに戻さない
        let session = state.session_file(vec![], "closing");
        assert_eq!(session.active_tab_id, "selected");
        assert_eq!(launch().tab_id, "selected");
    }

    fn watched_dir(root: &Path) -> Vec<WatchPattern> {
        vec![WatchPattern {
            base: root.to_path_buf(),
            recursive: false,
            glob: None,
            tab: String::new(),
        }]
    }

    fn session_tab(id: &str, title: &str, files: &[PathBuf]) -> SessionTab {
        SessionTab {
            id: id.into(),
            title: title.into(),
            files: files.to_vec(),
            active_file: files.last().cloned(),
        }
    }

    #[test]
    fn closing_a_tab_rejects_late_requests_and_keeps_a_concurrent_launch() {
        let (_dir, root, files) = fixture(&["old.md", "late.md", "new.md"]);
        let state = app_state(&root);
        open_tabs(&state, &["main", "spec"]);
        let old = state.open_in_tab(&files[..1], "spec").unwrap();
        state.add_patterns(&mut state.tabs.lock().unwrap(), watched_dir(&root), "spec");
        assert_eq!(state.watcher.entry(&root), Some((2, false)));

        // 閉じる操作の後、close_tab より先に処理された起動は、閉じるタブに解決される
        let argv = args(&["mvm", "-w", "-t", "spec", "new.md", "."]);
        let raced = process_launch(&state, &argv, &root).unwrap();
        assert_eq!(raced.tab_id, "spec");
        state.close_tab("spec", "main");
        assert_eq!(state.watcher.entry(&root), None);

        // 閉じる前に発行され、閉じた後に処理された操作
        assert_eq!(state.open_in_tab(&files[1..2], "spec"), None);
        assert_eq!(state.register_matches(&files, "spec"), None);
        state.add_patterns(&mut state.tabs.lock().unwrap(), watched_dir(&root), "spec");
        state.close_files("spec", &[old[0].id.clone()]);
        assert!(files.iter().all(|path| !state.registry.contains_path(path)));
        assert_eq!(state.watcher.entry(&root), None);
        {
            let tabs = state.tabs.lock().unwrap();
            assert_eq!(tabs.get("spec"), None);
            assert!(tabs.patterns().is_empty() && tabs.closed().is_empty());
        }

        // フロントは、閉じたタブ宛ての起動を relaunch で処理し直す。ファイルとパターンは新しいタブに入る
        let (argv, cwd) = raced.launch.unwrap();
        let again = process_launch(&state, &argv, &cwd).unwrap();
        assert_eq!(launch_target(&again), ("spec-2", "spec"));
        assert_eq!(again.files[0], files::opened_file(&files[2]));
        assert_eq!(state.tabs.lock().unwrap().patterns()[0].tab, "spec-2");
        state.close_tab("spec-2", "main");
        assert_eq!(state.watcher.entry(&root), None);
    }

    #[test]
    fn new_tab_never_reuses_a_closed_id_and_needs_a_file() {
        let (_dir, root, files) = fixture(&["a.md"]);
        let state = app_state(&root);
        open_tabs(&state, &["main"]);
        let open = || state.open_in_new_tab(&files).unwrap().0;
        let first = open();
        assert_eq!(first.id, "タブ 2");
        state.close_tab(&first.id, "main");
        let second = open();
        assert_eq!(
            (second.id.as_str(), second.title.as_str()),
            ("タブ 2-2", "タブ 2")
        );
        assert_eq!(state.open_in_new_tab(&[]), None);
        assert_eq!(state.tabs.lock().unwrap().get("タブ 3"), None);
    }

    #[test]
    fn session_excludes_records_of_tabs_missing_from_either_side() {
        let (_dir, root, files) = fixture(&["a.md"]);
        let state = app_state(&root);
        open_tabs(&state, &["main", "spec"]);
        state.add_patterns(&mut state.tabs.lock().unwrap(), watched_dir(&root), "spec");
        state.open_in_tab(&files, "spec").unwrap();
        state.close_files("spec", &[file_id(&files[0])]);
        let main = session_tab("main", "main", &[]);
        let spec = session_tab("spec", "spec", &[]);

        // フロントの一覧にない間は書き出さず、一覧に入った後の保存で書き出す
        let session = state.session_file(vec![main.clone()], "main");
        assert!(session.patterns.is_empty() && session.closed_tabs.is_empty());
        let session = state.session_file(vec![main.clone(), spec.clone()], "main");
        assert_eq!((session.patterns.len(), session.closed_tabs.len()), (1, 1));

        // Rust で閉じた後に、閉じる前の一覧で保存しても、閉じたタブを書き出さない
        state.close_tab("spec", "main");
        let session = state.session_file(vec![main.clone(), spec], "spec");
        assert_eq!(session.tabs, vec![main]);
        assert_eq!(session.active_tab_id, "main");
        assert!(session.patterns.is_empty() && session.closed_tabs.is_empty());
    }

    #[test]
    fn records_without_a_tab_do_not_revive_it_on_startup() {
        let (_dir, root, _files) = fixture(&["a.md"]);
        let state = app_state(&root);
        let mut patterns = watched_dir(&root);
        patterns[0].tab = "spec".into();
        let session = SessionFile::new(
            vec![session_tab("main", "main", &[])],
            "main".into(),
            patterns,
            vec![],
        );
        session::save(&state.session_path, &session).unwrap();
        let startup = build_startup(&state, &args(&["mvm"]), &root);
        assert_eq!(startup.tabs.len(), 1);
        assert_eq!(state.watcher.entry(&root), None);
    }

    #[test]
    fn duplicate_ids_in_a_session_are_merged_into_one_tab() {
        let (_dir, root, files) = fixture(&["a.md", "b.md", "c.md"]);
        let state = app_state(&root);
        let session = SessionFile::new(
            vec![
                session_tab("spec", "design", &files[..2]),
                session_tab("spec", "other", &files[1..]),
            ],
            "spec".into(),
            vec![],
            vec![],
        );
        session::save(&state.session_path, &session).unwrap();
        let startup = build_startup(&state, &args(&["mvm"]), &root);
        assert_eq!(startup.tabs.len(), 1);
        let tab = &startup.tabs[0];
        assert_eq!((tab.id.as_str(), tab.title.as_str()), ("spec", "design"));
        let ids: Vec<String> = files.iter().map(|path| file_id(path)).collect();
        assert_eq!(tab.file_ids, ids);
        assert_eq!(tab.active_file_id, Some(ids[1].clone()));
    }

    #[test]
    fn recreated_tab_survives_restart_without_the_closed_one() {
        let (_dir, root, files) = fixture(&["a.md", "b.md"]);
        let state = app_state(&root);
        build_startup(&state, &args(&["mvm"]), &root);
        let watch = args(&["mvm", "-w", "-t", "spec", "."]);
        process_launch(&state, &watch, &root).unwrap();
        state.close_files("spec", &[file_id(&files[1])]);
        state.close_tab("spec", "main");
        let created = process_launch(&state, &args(&["mvm", "-t", "spec", "a.md"]), &root).unwrap();
        assert_eq!(launch_target(&created), ("spec-2", "spec"));
        let tabs = vec![
            session_tab("main", "main", &[]),
            session_tab("spec-2", "spec", &files[..1]),
        ];
        let session = state.session_file(tabs, "spec-2");
        session::save(&state.session_path, &session).unwrap();

        let restarted = app_state(&root);
        let startup = build_startup(&restarted, &args(&["mvm"]), &root);
        let ids: Vec<&str> = startup.tabs.iter().map(|tab| tab.id.as_str()).collect();
        assert_eq!(ids, ["main", "spec-2"]);
        // 閉じたタブの監視パターンが残っていれば b.md も加わる
        assert_eq!(startup.tabs[1].file_ids, vec![file_id(&files[0])]);
        let again = process_launch(&restarted, &args(&["mvm", "-t", "spec"]), &root).unwrap();
        assert_eq!(launch_target(&again), ("spec-2", "spec"));
    }

    /// フロントが `view` を表示して保存した内容
    fn save_view(state: &AppState, view: &View) -> SessionFile {
        let path = |id: &String| state.registry.get(id).unwrap();
        let tabs = view
            .tabs
            .iter()
            .map(|tab| SessionTab {
                id: tab.id.clone(),
                title: tab.title.clone(),
                files: tab.file_ids.iter().map(path).collect(),
                active_file: tab.active_file_id.as_ref().map(path),
            })
            .collect();
        let session = state.session_file(tabs, &view.active_tab_id);
        session::save(&state.session_path, &session).unwrap();
        session
    }

    fn start(state: &AppState, argv: &[&str], cwd: &Path) -> View {
        *state.startup.lock().unwrap() = Some(build_startup(state, &args(argv), cwd));
        take_startup(state, &LaunchQueue::new())
    }

    fn reload(state: &AppState) -> View {
        take_startup(state, &LaunchQueue::new())
    }

    #[test]
    fn reload_returns_the_current_tabs_and_saving_it_loses_nothing() {
        let (_dir, root, files) = fixture(&["a.md", "b.md", "z.md"]);
        let state = app_state(&root);
        let session = SessionFile::new(
            vec![
                session_tab("main", "main", &[]),
                session_tab("spec", "spec", &files[..1]),
            ],
            "spec".into(),
            vec![],
            vec![],
        );
        session::save(&state.session_path, &session).unwrap();
        let started = start(&state, &["mvm"], &root);
        assert_eq!(started.active_tab_id, "spec");

        state.close_tab("spec", "main");
        let watch = args(&["mvm", "-w", "--tab", "spec", "z.md", "."]);
        assert_eq!(
            process_launch(&state, &watch, &root).unwrap().tab_id,
            "spec-2"
        );
        state.close_files("spec-2", &[file_id(&files[1])]);
        // フロントの保存。並び順と選択は保存した内容に従う
        state.session_file(
            vec![
                session_tab("spec-2", "spec", &[files[2].clone(), files[0].clone()]),
                session_tab("main", "main", &[]),
            ],
            "spec-2",
        );
        // 保存の後、再読み込みまでの間の変更
        state.tabs.lock().unwrap().rename("main", "top").unwrap();
        let added = state.open_in_new_tab(&files[1..2]).unwrap().0;

        let view = reload(&state);
        assert_eq!(view.active_tab_id, "spec-2");
        let tabs: Vec<(&str, &str)> = view
            .tabs
            .iter()
            .map(|tab| (tab.id.as_str(), tab.title.as_str()))
            .collect();
        assert_eq!(
            tabs,
            [
                ("spec-2", "spec"),
                ("main", "top"),
                (&added.id, &added.title)
            ]
        );
        assert_eq!(
            view.tabs[0].file_ids,
            [file_id(&files[2]), file_id(&files[0])]
        );
        assert_eq!(view.tabs[0].active_file_id, Some(file_id(&files[0])));
        assert_eq!(view.tabs[2].active_file_id, Some(file_id(&files[1])));
        assert_eq!(view.files.len(), 3);
        assert!(state.open_in_tab(&files[..1], &view.tabs[0].id).is_some());

        let saved = save_view(&state, &view);
        assert_eq!((saved.patterns.len(), saved.closed_tabs.len()), (1, 1));
        let restarted = app_state(&root);
        assert_eq!(start(&restarted, &["mvm"], &root), view);
        let owner = restarted.tabs.lock().unwrap();
        assert_eq!(owner.patterns()[0].tab, "spec-2");
        assert_eq!(owner.closed(), [("spec-2".to_string(), files[1].clone())]);
    }

    #[test]
    fn reload_after_rename_keeps_the_title_patterns_and_history() {
        let (_dir, root, files) = fixture(&["a.md", "closed.md"]);
        let state = app_state(&root);
        save_renamed_session(&state, &root, &files[..1]);
        start(&state, &["mvm", "-t", "design"], &root);
        state.tabs.lock().unwrap().rename("spec", "final").unwrap();
        let view = reload(&state);
        assert_eq!(view.active_tab_id, "spec");
        assert_eq!(view.tabs[1].title, "final");
        let saved = save_view(&state, &view);
        assert_eq!((saved.patterns.len(), saved.closed_tabs.len()), (1, 1));
        let restarted = app_state(&root);
        assert_eq!(start(&restarted, &["mvm"], &root), view);
        let again = process_launch(&restarted, &args(&["mvm", "-t", "final"]), &root).unwrap();
        assert_eq!(launch_target(&again), ("spec", "final"));
    }

    #[test]
    fn reload_does_not_reapply_the_command_line() {
        let (_dir, root, files) = fixture(&["a.md", "b.md"]);
        let state = app_state(&root);
        let first = start(&state, &["mvm", "-t", "spec", "a.md", "b.md"], &root);
        assert_eq!(first.active_tab_id, "spec");
        assert_eq!(first.tabs[1].active_file_id, Some(file_id(&files[0])));
        assert_eq!(reload(&state), first);
        // 選択中だった a.md を閉じ、保存する前に再読み込みした場合
        state.close_files("spec", &[file_id(&files[0])]);
        let view = reload(&state);
        assert_eq!(view.tabs[1].file_ids, [file_id(&files[1])]);
        assert_eq!(view.tabs[1].active_file_id, Some(file_id(&files[1])));
        state.close_tab("spec", "main");
        let view = reload(&state);
        assert_eq!((view.tabs.len(), view.files.len()), (1, 0));
        assert_eq!(view.active_tab_id, "main");
    }

    #[test]
    fn last_tab_is_refused_without_losing_its_files_and_patterns() {
        let (_dir, root, files) = fixture(&["a.md"]);
        let state = app_state(&root);
        open_tabs(&state, &["main"]);
        state.open_in_tab(&files, "main").unwrap();
        state.add_patterns(&mut state.tabs.lock().unwrap(), watched_dir(&root), "main");
        assert!(!state.close_tab("main", "main"));
        assert!(state.registry.contains_path(&files[0]));
        assert_eq!(state.watcher.entry(&root), Some((2, false)));
        assert_eq!(state.tabs.lock().unwrap().patterns().len(), 1);
    }

    #[test]
    fn launch_that_only_watches_is_reported_and_can_be_redone() {
        let (_dir, root, _files) = fixture(&[]);
        let state = app_state(&root);
        open_tabs(&state, &["main", "spec"]);
        *state.active_tab.lock().unwrap() = "spec".into();
        let launch = process_launch(&state, &args(&["mvm", "-w", "."]), &root).unwrap();
        assert_eq!((launch.tab_id.as_str(), launch.select), ("spec", false));
        state.close_tab("spec", "main");
        let (argv, cwd) = launch.launch.unwrap();
        process_launch(&state, &argv, &cwd).unwrap();
        assert_eq!(state.tabs.lock().unwrap().patterns()[0].tab, "main");
    }

    #[test]
    fn pattern_added_by_a_launch_without_files_survives_restart() {
        let (_dir, root, files) = fixture(&["a.md"]);
        let empty = root.join("empty");
        fs::create_dir(&empty).unwrap();
        for (argv, id) in [
            (vec!["mvm", "-w", "empty"], "main"),
            (vec!["mvm", "-w", "-t", "design", "empty"], "spec"),
        ] {
            let state = app_state(&root);
            let session = SessionFile::new(
                vec![
                    session_tab("main", "main", &files),
                    session_tab("spec", "design", &[]),
                ],
                "main".into(),
                vec![],
                vec![],
            );
            session::save(&state.session_path, &session).unwrap();
            let view = start(&state, &["mvm"], &root);
            assert!(save_view(&state, &view).patterns.is_empty());
            let launch = process_launch(&state, &args(&argv), &root).unwrap();
            assert_eq!((launch.tab_id.as_str(), launch.files.len()), (id, 0));
            // フロントの保存する内容は起動の前と同じでも、パターンが加わる
            save_view(&state, &view);

            let created = empty.join("new.md");
            fs::write(&created, "# x").unwrap();
            let restarted = app_state(&root);
            let view = start(&restarted, &["mvm"], &root);
            let patterns = restarted.tabs.lock().unwrap().patterns();
            assert_eq!(patterns.len(), 1);
            assert_eq!((&patterns[0].base, patterns[0].tab.as_str()), (&empty, id));
            let owners: Vec<&str> = view
                .tabs
                .iter()
                .filter(|tab| tab.file_ids.contains(&file_id(&created)))
                .map(|tab| tab.id.as_str())
                .collect();
            assert_eq!(owners, [id]);
            fs::remove_file(&created).unwrap();
        }
    }

    #[test]
    fn legacy_session_keeps_patterns_and_history_in_main() {
        let (_dir, root, files) = fixture(&["old.md", "new.md"]);
        let state = app_state(&root);
        let legacy = serde_json::json!({
            "version": 1,
            "tabs": [{ "id": "main", "title": "main", "files": [], "activeFile": null }],
            "activeTabId": "main",
            "patterns": [{ "base": root, "recursive": false, "glob": null }],
            "closed": [files[0]]
        });
        fs::write(&state.session_path, legacy.to_string()).unwrap();
        let view = start(&state, &["mvm"], &root);
        assert_eq!(view.tabs.len(), 1);
        assert_eq!(view.tabs[0].file_ids, [file_id(&files[1])]);
        let saved = save_view(&state, &view);
        assert_eq!(saved.patterns[0].tab, "main");
        assert_eq!(
            saved.closed_tabs,
            [ClosedFile {
                tab: "main".into(),
                path: files[0].clone()
            }]
        );
    }
}
