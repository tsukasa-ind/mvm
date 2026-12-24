//! タブの名前と、タブごとのファイル所属・監視パターン・閉じた履歴。
//!
//! 所属・パターン・履歴は、作成後に変わらない id をキーにする。表示名 (title) は変更でき、`--tab` の解決に使う。
//! ファイルの実体 (`Registry`) はタブに依存せず1つで、どのタブも持たなくなったときだけ解放する。
//! 監視パターンと閉じた履歴はタブ単位で持ち、タブを閉じると一緒に消える。
//! 開いていないタブへの登録は拒否する。閉じた後に処理された操作が、タブやその記録を復活させないため。

use crate::pattern::WatchPattern;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

type Key = (String, PathBuf);

/// 閉じた履歴の上限。任意の `tab_id` で `close_files` を呼べるため、上限がないとセッションが際限なく増える。
/// 超えたら古いものから捨てる (捨てたファイルは監視パターンが再び開きうる)
pub const MAX_CLOSED_FILES: usize = 1000;

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct TabRef {
    pub id: String,
    pub title: String,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RenameError {
    /// タブがない (名前の変更中に閉じられた場合など)
    Missing,
    Empty,
    /// 別のタブが同じ title を使っている
    Duplicate,
}

#[derive(Default)]
pub struct Tabs {
    /// 開いているタブ。title は重複しない
    open: Vec<TabRef>,
    /// 閉じたタブの id。新しいタブに再利用すると、フロントに届いていない古いタブ宛ての通知と区別できない
    retired: HashSet<String>,
    /// タブが持つファイル
    members: HashSet<Key>,
    /// タブで閉じたファイルと、閉じた順の通し番号。そのタブの監視パターンが再度開かないようにする
    closed: HashMap<Key, u64>,
    next_closed: u64,
    patterns: Vec<WatchPattern>,
}

fn key(tab: &str, path: &Path) -> Key {
    (tab.to_string(), path.to_path_buf())
}

/// `base` が使えなければ `base-2` から順に、`taken` でない名前を返す。
fn numbered(base: &str, taken: impl Fn(&str) -> bool) -> String {
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|name| !taken(name))
        .expect("使用済みの名前は有限")
}

impl Tabs {
    pub fn first(&self) -> Option<TabRef> {
        self.open.first().cloned()
    }

    /// 開いているタブ。作った順
    pub fn open(&self) -> &[TabRef] {
        &self.open
    }

    /// タブが持つファイル。パスの順
    pub fn members(&self, id: &str) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = self
            .members
            .iter()
            .filter(|(tab, _)| tab == id)
            .map(|(_, path)| path.clone())
            .collect();
        paths.sort();
        paths
    }

    pub fn get(&self, id: &str) -> Option<TabRef> {
        self.open.iter().find(|tab| tab.id == id).cloned()
    }

    fn has_title(&self, title: &str) -> bool {
        self.open.iter().any(|tab| tab.title == title)
    }

    fn is_open(&self, id: &str) -> bool {
        self.open.iter().any(|tab| tab.id == id)
    }

    fn is_id_used(&self, id: &str) -> bool {
        self.retired.contains(id) || self.is_open(id)
    }

    fn push(&mut self, id: &str, title: String) -> TabRef {
        let tab = TabRef {
            id: id.to_string(),
            title,
        };
        self.open.push(tab.clone());
        tab
    }

    /// セッションの復元用。`id` のタブを返す。なければ `title` で作る。
    /// `title` が空なら id を、別のタブが使っていれば番号を付けた名前を title にする。
    pub fn ensure(&mut self, id: &str, title: &str) -> TabRef {
        if let Some(tab) = self.get(id) {
            return tab;
        }
        let title = match title.trim() {
            "" => id,
            title => title,
        };
        let title = if self.has_title(title) {
            numbered(title, |name| self.has_title(name))
        } else {
            title.to_string()
        };
        self.push(id, title)
    }

    /// title が `name` のタブを返す。なければ作る。
    /// id は `name` と同じにし、改名したタブや閉じたタブが使っていれば重複しないものを割り当てる。
    pub fn resolve_title(&mut self, name: &str) -> TabRef {
        if let Some(tab) = self.open.iter().find(|tab| tab.title == name) {
            return tab.clone();
        }
        let id = if self.is_id_used(name) {
            numbered(name, |id| self.is_id_used(id) || self.has_title(id))
        } else {
            name.to_string()
        };
        self.push(&id, name.to_string())
    }

    /// 開いているタブの id・title のどちらとも重複しない「タブ N」を作る。
    pub fn create_numbered(&mut self) -> TabRef {
        let name = (self.open.len() + 1..)
            .map(|n| format!("タブ {n}"))
            .find(|name| !self.is_open(name) && !self.has_title(name))
            .expect("使用済みの名前は有限");
        self.resolve_title(&name)
    }

    /// title だけを変える。戻り値は、前後の空白を除いた title。
    pub fn rename(&mut self, id: &str, title: &str) -> Result<String, RenameError> {
        let title = title.trim();
        let index = self
            .open
            .iter()
            .position(|tab| tab.id == id)
            .ok_or(RenameError::Missing)?;
        if title.is_empty() {
            return Err(RenameError::Empty);
        }
        if self
            .open
            .iter()
            .any(|tab| tab.id != id && tab.title == title)
        {
            return Err(RenameError::Duplicate);
        }
        self.open[index].title = title.to_string();
        Ok(title.to_string())
    }

    /// 古い順に渡す。上限を超えた分は古いものから捨てる。
    pub fn restore_closed(&mut self, closed: impl IntoIterator<Item = (String, PathBuf)>) {
        for key in closed {
            self.record_closed(key);
        }
    }

    /// 閉じた履歴を古い順に返す。
    pub fn closed(&self) -> Vec<(String, PathBuf)> {
        let mut entries: Vec<(&Key, &u64)> = self.closed.iter().collect();
        entries.sort_by_key(|(_, order)| **order);
        entries.into_iter().map(|(key, _)| key.clone()).collect()
    }

    fn record_closed(&mut self, key: Key) {
        if !self.is_open(&key.0) {
            return;
        }
        self.closed.insert(key, self.next_closed);
        self.next_closed += 1;
        if self.closed.len() > MAX_CLOSED_FILES {
            if let Some(oldest) = self
                .closed
                .iter()
                .min_by_key(|(_, order)| **order)
                .map(|(key, _)| key.clone())
            {
                self.closed.remove(&oldest);
            }
        }
    }

    pub fn patterns(&self) -> Vec<WatchPattern> {
        self.patterns.clone()
    }

    /// 明示的に開いたものとして、タブに加え、そのタブの閉じた履歴から外す。タブが開いていなければ false。
    pub fn add_member(&mut self, tab: &str, path: &Path) -> bool {
        if !self.is_open(tab) {
            return false;
        }
        self.closed.remove(&key(tab, path));
        self.members.insert(key(tab, path));
        true
    }

    pub fn is_referenced(&self, path: &Path) -> bool {
        self.members.iter().any(|(_, member)| member == path)
    }

    /// 監視パターンによる自動追加。判定 (`pending_additions`) の後にタブが閉じられた・ファイルが閉じられた場合に
    /// タブを復活させたり閉じた履歴を消したりしないよう、加える直前に同じロック内で再判定する。加えたら true。
    pub fn add_pending(&mut self, tab: &str, path: &Path) -> bool {
        let matched = self
            .patterns
            .iter()
            .any(|pattern| pattern.tab == tab && pattern.matches(path));
        if !matched || !self.should_add(tab, path) {
            return false;
        }
        self.members.insert(key(tab, path));
        true
    }

    /// パターンを `tab` のものとして登録する。同じ (パターン, タブ) が既にあるか、タブが開いていなければ false。
    #[cfg(test)]
    pub fn add_pattern(&mut self, tab: &str, pattern: WatchPattern) -> bool {
        self.add_pattern_with(tab, pattern, |_| Ok::<(), ()>(()))
            .unwrap()
    }

    /// 新しいパターンなら `watch` で監視を始め、成功したときだけ `tab` のものとして登録する。
    /// 監視に失敗したパターンを登録すると、タブを閉じたときの `unwatch_dir` が他の用途の参照数を減らすため。
    /// 同じ (パターン, タブ) が既にあるか、タブが開いていなければ、`watch` を呼ばずに Ok(false)。
    pub fn add_pattern_with<E>(
        &mut self,
        tab: &str,
        mut pattern: WatchPattern,
        watch: impl FnOnce(&WatchPattern) -> Result<(), E>,
    ) -> Result<bool, E> {
        pattern.tab = tab.to_string();
        if !self.is_open(tab) || self.patterns.contains(&pattern) {
            return Ok(false);
        }
        watch(&pattern)?;
        self.patterns.push(pattern);
        Ok(true)
    }

    /// タブからファイルを外し、閉じた履歴に記録する。どのタブも持たなくなったら true。タブが開いていなければ何もしない。
    pub fn close_file(&mut self, tab: &str, path: &Path) -> bool {
        if !self.is_open(tab) {
            return false;
        }
        self.members.remove(&key(tab, path));
        self.record_closed(key(tab, path));
        !self.is_referenced(path)
    }

    /// タブを一覧から外して id を再利用禁止にし、パターンと履歴を消す。戻り値は、消したパターンと、どのタブも持たなくなったファイル。
    /// 最後の1つは閉じずに None。既に閉じたタブなら、何も消さずに空の結果を返す。
    pub fn close_tab(&mut self, tab: &str) -> Option<(Vec<WatchPattern>, Vec<PathBuf>)> {
        if self.is_open(tab) {
            if self.open.len() == 1 {
                return None;
            }
            self.open.retain(|open| open.id != tab);
            self.retired.insert(tab.to_string());
        }
        let (removed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.patterns)
            .into_iter()
            .partition(|pattern| pattern.tab == tab);
        self.patterns = kept;
        self.closed.retain(|(owner, _), _| owner != tab);
        let owned: Vec<PathBuf> = self
            .members
            .iter()
            .filter(|(owner, _)| owner == tab)
            .map(|(_, path)| path.clone())
            .collect();
        self.members.retain(|(owner, _)| owner != tab);
        let released = owned
            .into_iter()
            .filter(|path| !self.is_referenced(path))
            .collect();
        Some((removed, released))
    }

    /// パターンが `tab` に加えるべきファイルか。タブが持っている、またはタブで閉じたものは対象外。
    pub fn should_add(&self, tab: &str, path: &Path) -> bool {
        let key = key(tab, path);
        !self.members.contains(&key) && !self.closed.contains_key(&key)
    }

    /// 変更されたパスのうち、パターンに一致して、そのタブへ加えるべき (タブ, パス)。
    pub fn pending_additions(&self, paths: &[PathBuf]) -> Vec<(String, PathBuf)> {
        let mut found: Vec<(String, PathBuf)> = Vec::new();
        for path in paths {
            for pattern in &self.patterns {
                let candidate = (pattern.tab.clone(), path.clone());
                if pattern.matches(path)
                    && self.should_add(&pattern.tab, path)
                    && !found.contains(&candidate)
                {
                    found.push(candidate);
                }
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(base: &str) -> WatchPattern {
        WatchPattern {
            base: PathBuf::from(base),
            recursive: false,
            glob: None,
            tab: String::new(),
        }
    }

    fn tab(id: &str, title: &str) -> TabRef {
        TabRef {
            id: id.into(),
            title: title.into(),
        }
    }

    fn open_tabs(ids: &[&str]) -> Tabs {
        let mut tabs = Tabs::default();
        for id in ids {
            tabs.ensure(id, id);
        }
        tabs
    }

    #[test]
    fn title_resolves_to_the_same_tab_until_renamed() {
        let mut tabs = Tabs::default();
        assert_eq!(tabs.resolve_title("spec"), tab("spec", "spec"));
        assert_eq!(tabs.resolve_title("spec"), tab("spec", "spec"));
        assert_eq!(tabs.rename("spec", " design "), Ok("design".into()));
        assert_eq!(tabs.resolve_title("design"), tab("spec", "design"));
        // 改名前の名前のタブはもうないので、id が衝突しない新しいタブを作る
        assert_eq!(tabs.resolve_title("spec"), tab("spec-2", "spec"));
        assert_eq!(tabs.resolve_title("spec"), tab("spec-2", "spec"));
        // 割り当てた id を名前に指定しても、そのタブには解決しない
        assert_eq!(tabs.resolve_title("spec-2"), tab("spec-2-2", "spec-2"));
        assert_eq!(tabs.open.len(), 3);
    }

    #[test]
    fn numbered_id_skips_ids_and_titles() {
        let mut tabs = open_tabs(&["spec-3"]);
        tabs.ensure("spec", "design");
        tabs.ensure("other", "spec-2");
        assert_eq!(tabs.resolve_title("spec"), tab("spec-4", "spec"));
    }

    #[test]
    fn numbered_tab_avoids_open_ids_and_titles_and_never_reuses_a_closed_id() {
        let mut tabs = open_tabs(&["main"]);
        assert_eq!(tabs.create_numbered(), tab("タブ 2", "タブ 2"));
        tabs.rename("タブ 2", "design").unwrap();
        tabs.rename("main", "タブ 3").unwrap();
        assert_eq!(tabs.create_numbered(), tab("タブ 4", "タブ 4"));
        tabs.close_tab("タブ 4");
        assert_eq!(tabs.create_numbered(), tab("タブ 4-2", "タブ 4"));
    }

    #[test]
    fn registrations_for_a_closed_tab_are_rejected() {
        let mut tabs = open_tabs(&["a", "b"]);
        let path = Path::new("/d/a.md");
        tabs.close_tab("a");
        assert!(!tabs.add_member("a", path));
        assert!(!tabs.add_pattern("a", pattern("/d")));
        assert!(!tabs.close_file("a", path));
        tabs.restore_closed([("a".to_string(), path.to_path_buf())]);
        assert_eq!(tabs.open, vec![tab("b", "b")]);
        assert!(!tabs.is_referenced(path));
        assert!(tabs.patterns().is_empty() && tabs.closed().is_empty());
    }

    #[test]
    fn rename_rejects_empty_duplicate_and_missing() {
        let mut tabs = Tabs::default();
        tabs.ensure("a", "a");
        tabs.ensure("b", "b");
        assert_eq!(tabs.rename("a", " \t"), Err(RenameError::Empty));
        assert_eq!(tabs.rename("a", " b "), Err(RenameError::Duplicate));
        assert_eq!(tabs.rename("x", "c"), Err(RenameError::Missing));
        assert_eq!(tabs.rename("a", "a"), Ok("a".into()));
        assert_eq!(tabs.open, vec![tab("a", "a"), tab("b", "b")]);
    }

    #[test]
    fn rename_keeps_patterns_and_closed_history() {
        let mut tabs = Tabs::default();
        tabs.resolve_title("spec");
        tabs.add_pattern("spec", pattern("/d"));
        tabs.close_file("spec", Path::new("/d/closed.md"));
        tabs.rename("spec", "design").unwrap();
        let added = tabs.pending_additions(&["/d/closed.md".into(), "/d/new.md".into()]);
        assert_eq!(added, vec![("spec".to_string(), "/d/new.md".into())]);
    }

    #[test]
    fn closed_tab_releases_its_title_but_not_its_id() {
        let mut tabs = Tabs::default();
        tabs.ensure("main", "main");
        tabs.ensure("spec", "design");
        tabs.close_tab("spec");
        assert_eq!(tabs.rename("spec", "x"), Err(RenameError::Missing));
        assert_eq!(tabs.resolve_title("design"), tab("design", "design"));
        assert_eq!(tabs.resolve_title("spec"), tab("spec-2", "spec"));
    }

    #[test]
    fn last_tab_is_not_closed() {
        let mut tabs = open_tabs(&["a", "b"]);
        let path = PathBuf::from("/d/a.md");
        tabs.add_pattern("a", pattern("/d"));
        tabs.add_member("a", &path);
        assert!(tabs.close_tab("b").is_some());
        assert_eq!(tabs.close_tab("a"), None);
        assert_eq!(tabs.open(), [tab("a", "a")]);
        assert_eq!(tabs.members("a"), [path]);
        assert_eq!(tabs.patterns().len(), 1);
        // 応答が失われて、もう一度閉じた場合
        assert_eq!(tabs.close_tab("b"), Some((vec![], vec![])));
    }

    #[test]
    fn ensure_keeps_titles_unique_and_non_empty() {
        let mut tabs = Tabs::default();
        assert_eq!(tabs.ensure("a", " x "), tab("a", "x"));
        assert_eq!(tabs.ensure("b", "x"), tab("b", "x-2"));
        assert_eq!(tabs.ensure("c", " "), tab("c", "c"));
        assert_eq!(tabs.ensure("a", "ignored"), tab("a", "x"));
    }

    #[test]
    fn same_pattern_registers_once_per_tab() {
        let mut tabs = open_tabs(&["a", "b", "c"]);
        assert!(tabs.add_pattern("a", pattern("/d")));
        assert!(!tabs.add_pattern("a", pattern("/d")));
        assert!(tabs.add_pattern("b", pattern("/d")));
        assert_eq!(tabs.patterns().len(), 2);
    }

    #[test]
    fn file_is_released_only_when_no_tab_holds_it() {
        let mut tabs = open_tabs(&["a", "b", "c"]);
        let path = Path::new("/d/a.md");
        tabs.add_member("a", path);
        tabs.add_member("b", path);
        assert!(!tabs.close_file("a", path));
        assert!(tabs.is_referenced(path));
        assert!(tabs.close_file("b", path));
        assert!(!tabs.is_referenced(path));
    }

    #[test]
    fn closed_file_is_not_added_back_by_the_pattern_of_that_tab() {
        let mut tabs = open_tabs(&["a", "b", "c"]);
        let path = PathBuf::from("/d/a.md");
        tabs.add_pattern("a", pattern("/d"));
        tabs.add_pattern("b", pattern("/d"));
        tabs.add_member("a", &path);
        tabs.close_file("a", &path);
        // a は閉じたので除外され、b はまだ持っていないので対象になる
        assert_eq!(
            tabs.pending_additions(std::slice::from_ref(&path)),
            vec![("b".to_string(), path.clone())]
        );
    }

    #[test]
    fn new_file_goes_to_every_matching_tab() {
        let mut tabs = open_tabs(&["a", "b", "c"]);
        tabs.add_pattern("a", pattern("/d"));
        tabs.add_pattern("b", pattern("/d"));
        tabs.add_pattern("c", pattern("/other"));
        let added = tabs.pending_additions(&[PathBuf::from("/d/new.md")]);
        assert_eq!(
            added,
            vec![
                ("a".to_string(), PathBuf::from("/d/new.md")),
                ("b".to_string(), PathBuf::from("/d/new.md")),
            ]
        );
    }

    #[test]
    fn explicit_open_clears_the_closed_entry_of_that_tab_only() {
        let mut tabs = open_tabs(&["a", "b", "c"]);
        let path = Path::new("/d/a.md");
        tabs.add_pattern("a", pattern("/d"));
        tabs.add_pattern("b", pattern("/d"));
        tabs.close_file("a", path);
        tabs.close_file("b", path);
        tabs.add_member("a", path);
        assert!(!tabs.should_add("a", path)); // 持っている
        assert!(!tabs.should_add("b", path)); // b では閉じたまま
    }

    #[test]
    fn closing_a_tab_drops_its_patterns_history_and_unshared_files() {
        let mut tabs = open_tabs(&["a", "b", "c"]);
        let shared = Path::new("/d/shared.md");
        let own = Path::new("/d/own.md");
        tabs.add_pattern("a", pattern("/d"));
        tabs.add_pattern("b", pattern("/d"));
        tabs.add_member("a", shared);
        tabs.add_member("b", shared);
        tabs.add_member("a", own);
        tabs.close_file("a", Path::new("/d/x.md"));

        let (patterns, released) = tabs.close_tab("a").unwrap();
        assert_eq!(patterns.len(), 1);
        assert_eq!(patterns[0].tab, "a");
        assert_eq!(released, vec![own.to_path_buf()]);
        assert!(tabs.is_referenced(shared));
        assert!(tabs.closed().is_empty());
        assert_eq!(tabs.patterns().len(), 1);
    }

    #[test]
    fn pattern_is_registered_only_when_watch_succeeds() {
        let mut tabs = open_tabs(&["a", "b", "c"]);
        assert_eq!(
            tabs.add_pattern_with("a", pattern("/d"), |_| Err("ENOSPC")),
            Err("ENOSPC")
        );
        assert!(tabs.patterns().is_empty());
        // 失敗後の再試行では監視をやり直す
        let mut watched = 0;
        let result = tabs.add_pattern_with("a", pattern("/d"), |_| {
            watched += 1;
            Ok::<(), &str>(())
        });
        assert_eq!(result, Ok(true));
        // 登録済みなら監視しない (参照数を増やさない)
        let result = tabs.add_pattern_with("a", pattern("/d"), |_| {
            watched += 1;
            Ok::<(), &str>(())
        });
        assert_eq!(result, Ok(false));
        assert_eq!(watched, 1);
        assert_eq!(tabs.patterns().len(), 1);
    }

    #[test]
    fn pending_addition_is_dropped_after_the_tab_is_closed() {
        let mut tabs = open_tabs(&["a", "b", "c"]);
        let path = PathBuf::from("/d/new.md");
        tabs.add_pattern("a", pattern("/d"));
        assert_eq!(tabs.pending_additions(std::slice::from_ref(&path)).len(), 1);
        tabs.close_tab("a");
        assert!(!tabs.add_pending("a", &path));
        assert!(!tabs.is_referenced(&path));
    }

    #[test]
    fn pending_addition_keeps_a_file_closed_in_the_meantime() {
        let mut tabs = open_tabs(&["a", "b", "c"]);
        let path = PathBuf::from("/d/new.md");
        tabs.add_pattern("a", pattern("/d"));
        assert_eq!(tabs.pending_additions(std::slice::from_ref(&path)).len(), 1);
        tabs.close_file("a", &path);
        assert!(!tabs.add_pending("a", &path));
        assert!(!tabs.should_add("a", &path)); // 閉じた履歴は残る
        assert!(tabs.add_pending("a", Path::new("/d/other.md")));
        assert!(tabs.is_referenced(Path::new("/d/other.md")));
        assert!(!tabs.add_pending("a", Path::new("/elsewhere/x.md")));
    }

    #[test]
    fn closed_history_keeps_the_most_recent_entries() {
        let mut tabs = open_tabs(&["a", "b", "c"]);
        let path = |i: usize| PathBuf::from(format!("/d/{i}.md"));
        tabs.restore_closed((0..MAX_CLOSED_FILES).map(|i| ("a".to_string(), path(i))));
        tabs.close_file("a", &path(MAX_CLOSED_FILES));
        tabs.close_file("a", &path(1)); // 閉じ直すと新しい扱い
        tabs.close_file("a", &path(MAX_CLOSED_FILES + 1));
        let closed = tabs.closed();
        assert_eq!(closed.len(), MAX_CLOSED_FILES);
        assert!(!closed.contains(&("a".to_string(), path(0))));
        assert!(!closed.contains(&("a".to_string(), path(2))));
        assert_eq!(
            closed[closed.len() - 2..],
            [
                ("a".to_string(), path(1)),
                ("a".to_string(), path(MAX_CLOSED_FILES + 1))
            ]
        );
    }
}
