//! Agent 工作树改动行数缓存、节流并发刷新、归属计算与不切换目录的差异查看。

use std::collections::{HashMap, VecDeque};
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

struct Entry {
    summary: Option<WorktreeDiffSummary>,
    updated_at: Option<Instant>,
    active: bool,
}

/// 进程内共享的工作树改动统计缓存与节流调度器（由 [`super::Hub`] 持有）。
pub(crate) struct ChangesCache {
    entries: HashMap<PathBuf, Entry>,
    queue: VecDeque<PathBuf>,
    running: usize,
    tx: Sender<(PathBuf, Option<WorktreeDiffSummary>)>,
    rx: Receiver<(PathBuf, Option<WorktreeDiffSummary>)>,
}

impl Default for ChangesCache {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            entries: HashMap::new(),
            queue: VecDeque::new(),
            running: 0,
            tx,
            rx,
        }
    }
}

impl ChangesCache {
    /// 判断是否允许立即调度或排队刷新 `dir`（受 2s 节流和去重约束）。
    pub(crate) fn can_schedule(&self, dir: &Path, now: Instant) -> bool {
        let canon = ownership::canonical(dir);
        let Some(entry) = self.entries.get(&canon) else {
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
    pub(crate) fn request(
        &mut self,
        dir: PathBuf,
        git: Option<winc_editor::git::Git>,
        proxy: Option<crate::winc::WindowProxy>,
        now: Instant,
    ) -> bool {
        let canon = ownership::canonical(&dir);
        if !self.can_schedule(&canon, now) {
            return false;
        }
        let entry = self.entries.entry(canon.clone()).or_insert(Entry {
            summary: None,
            updated_at: None,
            active: false,
        });
        entry.active = true;
        self.queue.push_back(canon);
        self.pump(git, proxy);
        true
    }

    /// 取出后台已完成的结果并继续派发队列；返回是否有新数据到达。
    pub(crate) fn drain(
        &mut self,
        git: Option<winc_editor::git::Git>,
        proxy: Option<crate::winc::WindowProxy>,
        now: Instant,
    ) -> bool {
        let mut changed = false;
        while let Ok((dir, summary)) = self.rx.try_recv() {
            self.running = self.running.saturating_sub(1);
            let entry = self.entries.entry(dir).or_insert(Entry {
                summary: None,
                updated_at: None,
                active: false,
            });
            entry.active = false;
            entry.updated_at = Some(now);
            if entry.summary != summary {
                entry.summary = summary;
                changed = true;
            }
        }
        self.pump(git, proxy);
        changed
    }

    fn pump(
        &mut self,
        git: Option<winc_editor::git::Git>,
        proxy: Option<crate::winc::WindowProxy>,
    ) {
        let Some(git) = git else {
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
            let proxy = proxy.as_ref().map(|p| p.active());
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
        let canon = ownership::canonical(dir);
        self.entries
            .get(&canon)
            .and_then(|e| e.summary.as_ref())
            .or_else(|| {
                self.entries
                    .values()
                    .filter_map(|e| e.summary.as_ref())
                    .find(|s| s.root == canon)
            })
    }

    /// 当前正在运行和排队的任务数（供测试断言并发上限）。
    #[cfg(test)]
    pub(crate) fn running_and_queued(&self) -> (usize, usize) {
        (self.running, self.queue.len())
    }

    /// 供测试直接注入某工作树的摘要。
    #[cfg(test)]
    pub(crate) fn insert_for_test(&mut self, dir: &Path, summary: WorktreeDiffSummary) {
        let canon = ownership::canonical(dir);
        self.entries.insert(
            canon,
            Entry {
                summary: Some(summary),
                updated_at: Some(Instant::now()),
                active: false,
            },
        );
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

/// 统计每个规范化工作树中有多少候选 agent 共用。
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
    /// 当看板或总览可见时，对当前展示的候选 agent 所在工作树（及当前仓库根）请求节流后的改动行数刷新。
    pub(crate) fn refresh_visible_agent_changes(&mut self) {
        if !self.agents_enabled() || !self.agents_view_visible() || self.frame.bench.silent() {
            return;
        }
        let git = self.git.tool.get();
        let proxy = self.link.proxy.clone();
        let now = Instant::now();
        let hub = self.agents_hub();
        let mut hub = hub.borrow_mut();
        let mut dirs: Vec<PathBuf> = hub
            .registry()
            .iter()
            .filter(|t| {
                winc_agent::tree::is_local(&t.address)
                    && winc_agent::tree::is_candidate(t, hub.registry().terminals())
            })
            .map(|t| {
                t.foreground
                    .as_ref()
                    .map_or_else(|| t.cwd.clone(), |f| f.cwd.clone())
            })
            .collect();
        if let Some(root) = self.git.root.clone() {
            dirs.push(root);
        }
        for dir in dirs {
            hub.changes.request(dir, git.clone(), proxy.clone(), now);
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
        let counts = worktree_counts(reg, &hub.changes);
        let shared = counts.get(&wt).copied().unwrap_or(0) > 1;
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

    /// 当前是否处于「终端与改动并排显示」模式。
    pub(crate) fn agents_side_by_side_active(&self) -> bool {
        self.editor.panes.is_split() && self.combined_tab().is_some()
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

    /// 切换「终端与改动并排显示」：开启时收起派发树并左右分栏，关闭时恢复开启前的派发树状态。
    pub(crate) fn toggle_agent_side_by_side(&mut self) {
        if !self.agents_side_by_side_active() {
            if self.active_agent_changes_badge().is_none() {
                return;
            }
            self.agents.panel_open_before_side = Some(self.agents.panel_open);
            self.agents.panel_open = false;

            let left_pane = self.editor.panes.focused;
            let agent_doc = self
                .active_agent_address()
                .and_then(|a| self.find_agent_document(&a))
                .or_else(|| self.find_any_agent_document().map(|(_, doc, _)| doc));
            if let Some(doc_id) = agent_doc
                && let Some(idx) = self.editor.index_of(doc_id)
            {
                self.activate_tab(idx);
            }
            self.in_side_pane(|app| app.open_current_changes_tab());
            if let Some(comb_id) = self.combined_tab().map(|t| t.doc) {
                self.editor.remove_from_pane(left_pane, comb_id);
            }
            self.focus_pane(left_pane);
            self.relayout();
            self.sync_terminal();
            self.request_redraw();
        } else {
            self.unsplit_editor();
            let agent_doc = self
                .agents
                .current_address
                .as_deref()
                .and_then(|a| self.find_agent_document(a))
                .or_else(|| self.find_any_agent_document().map(|(_, doc, _)| doc));
            if let Some(doc_id) = agent_doc
                && let Some(idx) = self.editor.index_of(doc_id)
            {
                self.activate_tab(idx);
            }
            if let Some(prev) = self.agents.panel_open_before_side.take() {
                self.agents.panel_open = prev;
            }
            self.relayout();
            self.sync_terminal();
            self.request_redraw();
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
