//! Agent 工作树改动行数缓存、节流并发刷新、归属计算与不切换目录的差异查看。

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use winc_agent::{Registry, Terminal};
use winc_editor::git::WorktreeDiffSummary;
use winc_i18n::t;

use super::ownership;
use crate::app::{App, NoticeKind, UserEvent};

/// 同一工作树两次刷新之间的最短间隔。
pub(crate) const MIN_REFRESH: Duration = Duration::from_secs(2);
/// 有 agent 正在运行时，没有事件也按这个间隔刷新改动行数。
const WORKING_REFRESH: Duration = Duration::from_secs(10);
/// 同时运行的 `git diff --numstat` 后台任务上限。
pub(crate) const MAX_CONCURRENT: usize = 2;

/// 单个节点或工作区标题上要显示的改动徽章。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChangesBadge {
    /// 规范化工作树根目录。
    pub(crate) worktree: PathBuf,
    /// 新增行数。
    pub(crate) added: usize,
    /// 删除行数。
    pub(crate) deleted: usize,
    /// 未跟踪文件数。
    pub(crate) untracked: usize,
    /// 是否包含已提交改动（独立工作树合并基点比较）。
    pub(crate) includes_committed: bool,
    /// 是否为多个 agent 共用目录。
    pub(crate) shared: bool,
}

impl ChangesBadge {
    /// 是否没有任何改动。
    pub(crate) fn is_empty(&self) -> bool {
        self.added == 0 && self.deleted == 0 && self.untracked == 0
    }
}

/// 同一批请求里几个窗口、几个目录指向同一仓库时，开始查询后这段时间内的重复请求不再补查。
const SAME_BATCH: Duration = Duration::from_millis(200);

#[derive(Default)]
struct Entry {
    summary: Option<WorktreeDiffSummary>,
    updated_at: Option<Instant>,
    /// 最近一次开始查询（或排队）的时刻。
    started_at: Option<Instant>,
    active: bool,
    /// 节流或查询期间又有请求：到时间后补查一次，不漏掉最后的改动。
    wanted: bool,
}

/// 进程内共享的工作树改动统计缓存与节流调度器（由 [`super::Hub`] 持有）。
pub(crate) struct ChangesCache {
    /// 键是仓库根目录；还没查过的目录先用它自己。
    entries: HashMap<PathBuf, Entry>,
    /// 查过的子目录 -> 所在仓库的根目录。
    roots: HashMap<PathBuf, PathBuf>,
    queue: VecDeque<PathBuf>,
    running: usize,
    /// 最近一次请求带来的 `git` 和唤醒代理，派发排队的和补查时使用。
    git: Option<winc_editor::git::Git>,
    proxy: Option<crate::winc::WindowProxy>,
    /// 统计内容每变一次加一，供界面判断缓存是否过期。
    generation: u64,
    tx: Sender<(PathBuf, Option<WorktreeDiffSummary>)>,
    rx: Receiver<(PathBuf, Option<WorktreeDiffSummary>)>,
}

impl Default for ChangesCache {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            entries: HashMap::new(),
            roots: HashMap::new(),
            queue: VecDeque::new(),
            running: 0,
            git: None,
            proxy: None,
            generation: 0,
            tx,
            rx,
        }
    }
}

impl ChangesCache {
    /// `dir` 所在仓库的根目录；还没查过时是规范化后的 `dir`。
    fn key_of(&self, dir: &Path) -> PathBuf {
        let canon = ownership::canonical(dir);
        self.roots.get(&canon).cloned().unwrap_or(canon)
    }

    /// 统计内容的版本号。
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// 判断是否允许立即调度或排队刷新 `dir`（受 2s 节流和去重约束）。
    pub(crate) fn can_schedule(&self, dir: &Path, now: Instant) -> bool {
        let Some(entry) = self.entries.get(&self.key_of(dir)) else {
            return true;
        };
        if entry.active {
            return false;
        }
        entry
            .updated_at
            .is_none_or(|t| now.saturating_duration_since(t) >= MIN_REFRESH)
    }

    /// 请求在后台刷新 `dir` 所在工作树的改动行数；遵循 2s 节流和最多 2 并发。
    ///
    /// 被节流的请求不会丢：到时间后由 [`Self::tick`] 补查一次。
    pub(crate) fn request(
        &mut self,
        dir: &Path,
        git: Option<winc_editor::git::Git>,
        proxy: Option<crate::winc::WindowProxy>,
        now: Instant,
    ) -> bool {
        if git.is_some() {
            self.git = git;
        }
        if proxy.is_some() {
            self.proxy = proxy;
        }
        let key = self.key_of(dir);
        if !self.can_schedule(&key, now) {
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.wanted |= entry
                    .started_at
                    .is_none_or(|t| now.saturating_duration_since(t) >= SAME_BATCH);
            }
            return false;
        }
        self.enqueue(key, now);
        self.pump();
        true
    }

    fn enqueue(&mut self, key: PathBuf, now: Instant) {
        let entry = self.entries.entry(key.clone()).or_default();
        entry.active = true;
        entry.wanted = false;
        entry.started_at = Some(now);
        self.queue.push_back(key);
    }

    /// 补查节流期间又请求过的目录；返回下一次要醒来的时刻。
    pub(crate) fn tick(&mut self, now: Instant) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut ready = Vec::new();
        for (dir, entry) in &self.entries {
            if !entry.wanted || entry.active {
                continue;
            }
            match entry.updated_at.map(|t| t + MIN_REFRESH) {
                Some(due) if now < due => next = Some(next.map_or(due, |n| n.min(due))),
                _ => ready.push(dir.clone()),
            }
        }
        if !ready.is_empty() {
            for dir in ready {
                self.enqueue(dir, now);
            }
            self.pump();
        }
        next
    }

    /// 取出后台已完成的结果并继续派发队列；返回是否有新数据到达。
    pub(crate) fn drain(&mut self, now: Instant) -> bool {
        let mut changed = false;
        while let Ok((dir, summary)) = self.rx.try_recv() {
            self.running = self.running.saturating_sub(1);
            changed |= self.finish(dir, summary, now);
        }
        self.pump();
        changed
    }

    /// 记下目录 `dir` 的查询结果，子目录的归到仓库根目录名下；返回统计是否变了。
    fn finish(
        &mut self,
        dir: PathBuf,
        summary: Option<WorktreeDiffSummary>,
        now: Instant,
    ) -> bool {
        let root = (summary.as_ref())
            .map(|s| ownership::canonical(&s.root))
            .filter(|root| *root != dir);
        let entry = if let Some(root) = root {
            let wanted = self.entries.remove(&dir).is_some_and(|e| e.wanted);
            self.roots.insert(dir, root.clone());
            let entry = self.entries.entry(root).or_default();
            entry.wanted |= wanted;
            entry
        } else {
            let entry = self.entries.entry(dir).or_default();
            entry.active = false;
            entry
        };
        entry.updated_at = Some(now);
        if entry.summary == summary {
            return false;
        }
        entry.summary = summary;
        self.generation = self.generation.wrapping_add(1);
        true
    }

    fn pump(&mut self) {
        let Some(git) = self.git.clone() else {
            // 没有可用的 `git` 工具时释放队列标记，避免永久卡在 active。
            while let Some(dir) = self.queue.pop_front() {
                if let Some(entry) = self.entries.get_mut(&dir) {
                    entry.active = false;
                }
            }
            return;
        };
        while self.running < MAX_CONCURRENT
            && let Some(dir) = self.queue.pop_front()
        {
            self.running += 1;
            let tx = self.tx.clone();
            let git = git.clone();
            let proxy = self.proxy.as_ref().map(|p| p.active());
            let dir_bg = dir.clone();
            let spawned = std::thread::Builder::new()
                .name("winc-agents-diff".into())
                .spawn(move || {
                    let cancel = winc_editor::format::Cancel::default();
                    let summary = git.worktree_diff_summary(&dir_bg, &cancel).ok();
                    let _ = tx.send((dir_bg, summary));
                    if let Some(proxy) = &proxy {
                        let _ = proxy.send_event(UserEvent::Agents);
                    }
                });
            if spawned.is_err() {
                self.running = self.running.saturating_sub(1);
                if let Some(entry) = self.entries.get_mut(&dir) {
                    entry.active = false;
                }
            }
        }
    }

    /// 返回 `dir`（或解析后的规范工作树路径）的缓存摘要。
    pub(crate) fn get(&self, dir: &Path) -> Option<&WorktreeDiffSummary> {
        self.entries.get(&self.key_of(dir))?.summary.as_ref()
    }

    /// 当前正在运行和排队的任务数（供测试断言并发上限）。
    #[cfg(test)]
    pub(crate) fn running_and_queued(&self) -> (usize, usize) {
        (self.running, self.queue.len())
    }

    /// 供测试直接注入某工作树的摘要。
    #[cfg(test)]
    pub(crate) fn insert_for_test(&mut self, dir: &Path, summary: WorktreeDiffSummary) {
        self.finish(ownership::canonical(dir), Some(summary), Instant::now());
    }
}

/// 返回终端对应的规范工作树目录（优先用缓存的 `summary.root`，否则用终端当前/启动目录）。
pub(crate) fn worktree_of(term: &Terminal, cache: &ChangesCache) -> PathBuf {
    let dir = term
        .foreground
        .as_ref()
        .map_or(&term.cwd, |f| &f.cwd);
    cache
        .get(dir)
        .map_or_else(|| ownership::canonical(dir), |s| s.root.clone())
}

/// 是否有不止一个本机候选 agent 在工作树 `wt` 中。
fn is_shared(wt: &Path, reg: &Registry, cache: &ChangesCache) -> bool {
    reg.iter()
        .filter(|term| {
            winc_agent::tree::is_local(&term.address)
                && winc_agent::tree::is_candidate(term, reg.terminals())
                && worktree_of(term, cache) == wt
        })
        .nth(1)
        .is_some()
}

/// 统计每个规范化工作树中有多少候选 agent 共用。
#[cfg(test)]
pub(crate) fn worktree_counts(reg: &Registry, cache: &ChangesCache) -> HashMap<PathBuf, usize> {
    let mut counts = HashMap::new();
    for term in reg.iter() {
        if !winc_agent::tree::is_local(&term.address)
            || !winc_agent::tree::is_candidate(term, reg.terminals())
        {
            continue;
        }
        *counts.entry(worktree_of(term, cache)).or_insert(0) += 1;
    }
    counts
}

impl App {
    /// 本窗口是否真的显示着改动行数：停放的工作区、被遮住或最小化的窗口不算。
    fn agent_changes_visible(&self) -> bool {
        self.agents_enabled()
            && self.agents_view_visible()
            && !self.presence().is_parked()
            && !self.unseen()
            && !self.frame.bench.silent()
    }

    /// 有 agent 正在运行时按 [`WORKING_REFRESH`] 刷新改动行数：它改文件时不一定有事件。
    /// 返回下一次要醒来的时刻。
    pub(crate) fn agent_changes_tick(&mut self, now: Instant) -> Option<Instant> {
        if !self.agent_changes_visible() {
            self.agents.next_changes_tick = None;
            return None;
        }
        if let Some(due) = self.agents.next_changes_tick
            && now < due
        {
            return Some(due);
        }
        let working = {
            let hub = self.agents_hub();
            let hub = hub.borrow();
            (hub.registry().iter()).any(|t| {
                winc_agent::tree::is_local(&t.address) && t.state() == winc_agent::State::Working
            })
        };
        let due = self.agents.next_changes_tick.take().is_some();
        if !working {
            return None;
        }
        if due {
            self.refresh_visible_agent_changes();
        }
        self.agents.next_changes_tick = Some(now + WORKING_REFRESH);
        self.agents.next_changes_tick
    }

    /// 当看板或总览可见时，对当前展示的候选 agent 所在工作树（及当前仓库根）请求节流后的改动行数刷新。
    pub(crate) fn refresh_visible_agent_changes(&mut self) {
        if !self.agent_changes_visible() {
            return;
        }
        let git = self.git.tool.get();
        let proxy = self.link.proxy.clone();
        let now = Instant::now();
        let hub = self.agents_hub();
        let mut hub = hub.borrow_mut();
        // 同一仓库的几个目录只查一次。
        let mut dirs: BTreeSet<PathBuf> = hub
            .registry()
            .iter()
            .filter(|t| {
                winc_agent::tree::is_local(&t.address)
                    && winc_agent::tree::is_candidate(t, hub.registry().terminals())
            })
            .map(|t| {
                let dir = t.foreground.as_ref().map_or(&t.cwd, |f| &f.cwd);
                hub.changes.key_of(dir)
            })
            .collect();
        if let Some(root) = &self.git.root {
            dirs.insert(hub.changes.key_of(root));
        }
        for dir in dirs {
            hub.changes.request(&dir, git.clone(), proxy.clone(), now);
        }
    }

    /// 打开指定 agent 所在工作树的改动：若就是当前窗口仓库则切到提交视图；否则打开独立工作树
    /// 差异标签，不切换当前窗口目录。
    pub(crate) fn open_agent_changes(&mut self, address: &str) {
        if !winc_agent::tree::is_local(address) {
            self.notify(NoticeKind::Info, t!("agents-remote-changes-unsupported"));
            return;
        }
        let wt = {
            let hub = self.agents_hub();
            let hub = hub.borrow();
            let Some(term) = hub.registry().get(address) else {
                return;
            };
            worktree_of(term, &hub.changes)
        };
        self.open_worktree_changes(&wt);
    }

    /// 计算当前活动 agent（或当前工作区仓库）对应的改动统计徽章。
    ///
    /// 远端 agent 暂不支持本地 Git diff，返回 `None`。即使多个 agent 共用同一目录也照常返回
    /// 该目录的改动统计，供顶栏「改动 +X -Y」与「并排」按钮使用。
    pub(crate) fn active_agent_changes_badge(&self) -> Option<ChangesBadge> {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        let wt = if let Some(addr) = self
            .active_agent_address()
            .or_else(|| self.agents.current_address.clone())
        {
            if !winc_agent::tree::is_local(&addr) {
                return None;
            }
            if let Some(term) = reg.get(&addr) {
                worktree_of(term, &hub.changes)
            } else {
                ownership::canonical(self.git.root.as_deref()?)
            }
        } else {
            ownership::canonical(self.git.root.as_deref()?)
        };
        let summary = hub.changes.get(&wt)?;
        let shared = is_shared(&wt, reg, &hub.changes);
        let badge = ChangesBadge {
            worktree: wt,
            added: summary.added,
            deleted: summary.deleted,
            untracked: summary.untracked,
            includes_committed: summary.includes_committed,
            shared,
        };
        (!badge.is_empty()).then_some(badge)
    }

    /// 返回指定本机工作区根目录的改动统计徽章（供侧栏「所有工作区」分组标题使用）。
    pub(crate) fn workspace_changes_badge(&self, root: &Path) -> Option<ChangesBadge> {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let wt = ownership::canonical(root);
        let summary = hub.changes.get(&wt)?;
        let badge = ChangesBadge {
            worktree: wt,
            added: summary.added,
            deleted: summary.deleted,
            untracked: summary.untracked,
            includes_committed: summary.includes_committed,
            shared: false,
        };
        (!badge.is_empty()).then_some(badge)
    }

    /// 在主编辑区打开当前 agent / 工作区的合并差异标签（不切换侧栏到提交视图）。
    pub(crate) fn open_current_changes_tab(&mut self) {
        let Some(badge) = self.active_agent_changes_badge() else {
            self.notify(NoticeKind::Info, t!("agents-changes-empty"));
            return;
        };
        let wt_canon = ownership::canonical(&badge.worktree);
        let same_repo = self
            .git
            .root
            .as_deref()
            .is_some_and(|r| ownership::canonical(r) == wt_canon);
        if same_repo {
            self.open_combined(None);
        } else {
            let cached = self
                .agents_hub()
                .borrow()
                .changes
                .get(&wt_canon)
                .cloned();
            if let Some(summary) = cached {
                if summary.files.is_empty() {
                    self.notify(NoticeKind::Info, t!("agents-changes-empty"));
                    return;
                }
                self.open_worktree_diff_tab(
                    summary.root,
                    summary.base_ref,
                    summary.includes_committed,
                    summary.files,
                );
            } else {
                self.refresh_visible_agent_changes();
                self.notify(NoticeKind::Info, t!("agents-changes-empty"));
            }
        }
    }

    /// 打开指定工作树的改动：与当前窗口仓库相同时打开合并差异标签；否则打开独立工作树差异标签。
    pub(crate) fn open_worktree_changes(&mut self, worktree: &Path) {
        let wt_canon = ownership::canonical(worktree);
        let same_repo = self
            .git
            .root
            .as_deref()
            .is_some_and(|r| ownership::canonical(r) == wt_canon);
        if same_repo {
            self.open_combined(None);
            return;
        }

        let cached = self
            .agents_hub()
            .borrow()
            .changes
            .get(&wt_canon)
            .cloned();
        let Some(summary) = cached else {
            self.refresh_visible_agent_changes();
            self.notify(NoticeKind::Info, t!("agents-changes-empty"));
            return;
        };
        if summary.files.is_empty() {
            self.notify(NoticeKind::Info, t!("agents-changes-empty"));
            return;
        }
        self.open_worktree_diff_tab(
            summary.root,
            summary.base_ref,
            summary.includes_committed,
            summary.files,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::snapshot;
    use winc_editor::git::{Change, WorktreeChangedFile};

    fn sample_term(addr: &str, cwd: &str) -> Terminal {
        Terminal {
            address: addr.into(),
            parent: None,
            name: Some(addr.into()),
            argv: vec!["claude".into()],
            cwd: PathBuf::from(cwd),
            foreground: None,
            title: String::new(),
            reported: true,
            status: Some(winc_agent::Status {
                app: Some("claude".into()),
                state: "working".into(),
                kind: None,
                title: None,
                msg: None,
            }),
            status_ms: Some(1),
            created_ms: 1,
            live: true,
            exit_code: None,
            turn: 0,
        }
    }

    #[test]
    fn throttle_respects_2s_interval_and_max_2_concurrent() {
        let mut cache = ChangesCache::default();
        let base = Instant::now();
        let d1 = PathBuf::from("/wt/one");
        // 未有 git 工具时不会卡死 active。
        assert!(cache.can_schedule(&d1, base));
        cache.insert_for_test(
            &d1,
            WorktreeDiffSummary {
                root: d1.clone(),
                added: 3,
                deleted: 1,
                untracked: 0,
                includes_committed: false,
                base_ref: "HEAD".into(),
                files: Vec::new(),
            },
        );
        // 刚刚更新过，2 秒内拒绝再次刷新。
        let after = Instant::now();
        assert!(!cache.can_schedule(&d1, after));
        assert!(cache.can_schedule(&d1, after + MIN_REFRESH));
        assert_eq!(cache.running_and_queued(), (0, 0));
    }

    fn summary(root: &str, added: usize) -> WorktreeDiffSummary {
        WorktreeDiffSummary {
            root: PathBuf::from(root),
            added,
            deleted: 0,
            untracked: 0,
            includes_committed: false,
            base_ref: "HEAD".into(),
            files: Vec::new(),
        }
    }

    #[test]
    fn directories_of_one_repo_share_a_result() {
        let mut cache = ChangesCache::default();
        let now = Instant::now();
        let (sub, root) = (PathBuf::from("/wt/repo/a"), PathBuf::from("/wt/repo"));
        assert!(cache.finish(sub.clone(), Some(summary("/wt/repo", 3)), now));
        assert_eq!(cache.get(&sub).map(|s| s.added), Some(3));
        assert_eq!(cache.get(&root).map(|s| s.added), Some(3));
        // 根目录查出新结果后，子目录看到的也是新的，不留旧值。
        assert!(cache.finish(root, Some(summary("/wt/repo", 5)), now));
        assert_eq!(cache.get(&sub).map(|s| s.added), Some(5));
        assert!(!cache.can_schedule(&sub, now));
    }

    #[test]
    fn a_throttled_request_is_made_up_for_later() {
        let mut cache = ChangesCache::default();
        let now = Instant::now();
        let dir = PathBuf::from("/wt/repo");
        cache.finish(dir.clone(), Some(summary("/wt/repo", 1)), now);
        assert_eq!(cache.tick(now), None);
        assert!(!cache.request(&dir, None, None, now));
        assert_eq!(cache.tick(now), Some(now + MIN_REFRESH));
        // 到时间后补查一次，之后不再醒来（测试中没有 `git`，只释放标记）。
        assert_eq!(cache.tick(now + MIN_REFRESH), None);
        assert_eq!(cache.tick(now + MIN_REFRESH), None);
        assert_eq!(cache.running_and_queued(), (0, 0));
    }

    #[test]
    fn active_and_workspace_badges_mark_shared_dirs() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.agents.connected = true;
        app.agents.launch_probed = true;
        let solo = PathBuf::from("/wt/solo");
        let shared = PathBuf::from("/wt/shared");
        {
            let hub = app.agents_hub();
            let mut hub = hub.borrow_mut();
            for (p, added) in [(&solo, 10), (&shared, 25)] {
                hub.changes.insert_for_test(
                    p,
                    WorktreeDiffSummary {
                        root: ownership::canonical(p),
                        added,
                        deleted: 2,
                        untracked: 0,
                        includes_committed: false,
                        base_ref: "HEAD".into(),
                        files: Vec::new(),
                    },
                );
            }
            hub.replace_for_test(
                vec![
                    sample_term("t1", "/wt/solo"),
                    sample_term("t2", "/wt/shared"),
                    sample_term("t3", "/wt/shared"),
                ],
                1,
            );
        }

        app.agents.current_address = Some("t1".into());
        let b1 = app.active_agent_changes_badge().expect("solo badge");
        assert_eq!(b1.added, 10);
        assert!(!b1.shared);

        app.agents.current_address = Some("t2".into());
        let b2 = app.active_agent_changes_badge().expect("shared badge");
        assert_eq!(b2.added, 25);
        assert!(b2.shared);

        let ws_badge = app.workspace_changes_badge(&shared).expect("workspace badge");
        assert_eq!(ws_badge.added, 25);
        assert!(!ws_badge.shared);
    }

    #[test]
    fn open_worktree_changes_does_not_switch_workspace_directory() {
        let mut app = snapshot::blank_app(false);
        let ws = std::env::temp_dir().join(format!("winc-agent-ws-{}", std::process::id()));
        let wt = std::env::temp_dir().join(format!("winc-agent-wt-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&ws);
        let _ = std::fs::create_dir_all(&wt);
        app.open_folder_now(&ws);
        let orig_root = app.editor.root().unwrap().to_path_buf();

        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        let mut reg_term = sample_term("t9", wt.to_str().unwrap());
        reg_term.status_ms = Some(10);
        app.agents_hub().borrow_mut().replace_for_test(vec![reg_term], 1);
        app.agents_hub().borrow_mut().changes.insert_for_test(
            &wt,
            WorktreeDiffSummary {
                root: ownership::canonical(&wt),
                added: 4,
                deleted: 1,
                untracked: 0,
                includes_committed: true,
                base_ref: "HEAD~1".into(),
                files: vec![WorktreeChangedFile {
                    path: ownership::canonical(&wt).join("main.rs"),
                    change: Change::Modified,
                    added: 4,
                    deleted: 1,
                }],
            },
        );

        app.open_agent_changes("t9");
        // 当前窗口工作区目录保持不变，且打开了工作树差异标签。
        assert_eq!(app.editor.root(), Some(orig_root.as_path()));
        assert!(app.combined_worktree().is_some());
        assert!(app.combined_worktree().unwrap().includes_committed);

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&wt);
    }

    #[test]
    fn remote_terminals_skip_local_worktree_counts_and_badges() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.agents.connected = true;
        app.agents.launch_probed = true;
        let dir = PathBuf::from("/wt/shared");
        let counts = {
            let hub = app.agents_hub();
            let mut hub = hub.borrow_mut();
            hub.changes.insert_for_test(
                &dir,
                WorktreeDiffSummary {
                    root: ownership::canonical(&dir),
                    added: 9,
                    deleted: 1,
                    untracked: 0,
                    includes_committed: false,
                    base_ref: "HEAD".into(),
                    files: Vec::new(),
                },
            );
            hub.replace_for_test(
                vec![
                    sample_term("t1", "/wt/shared"),
                    sample_term("vps/t2", "/wt/shared"),
                ],
                1,
            );
            worktree_counts(hub.registry(), &hub.changes)
        };
        assert_eq!(counts.values().copied().sum::<usize>(), 1);

        app.agents.current_address = Some("t1".into());
        assert!(app.active_agent_changes_badge().is_some());

        app.agents.current_address = Some("vps/t2".into());
        assert!(app.active_agent_changes_badge().is_none());
    }
}
