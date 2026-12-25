//! 侧栏两个列表（Agent、文件）的切换、折叠和定位，以及「等你处理」的汇总。

use std::path::PathBuf;

use winc_agent::{State, Terminal};
use winc_editor::git::Change;
use winc_layout::SidebarView;
use winc_layout::agents::list::{Facts, Weight};

use crate::app::App;

/// 返回 `term` 从什么时候开始处于现在的状态（Unix 毫秒）；没有上报过状态时为创建时间。
pub(crate) fn waiting_since(term: &Terminal) -> u64 {
    term.status_ms.unwrap_or(term.created_ms)
}

/// 返回 `term` 在列表中的轻重；`seen` 表示这一轮的结果已经看过。
pub(crate) fn weight(term: &Terminal, seen: bool) -> Weight {
    match term.state() {
        State::Blocked(_) | State::Error => Weight::Need,
        State::Working => Weight::Running,
        State::Done if !seen => Weight::Fresh,
        State::Exited => Weight::Exited,
        _ => Weight::Quiet,
    }
}

impl App {
    /// 返回等用户处理的 agent，等待最久的在前。
    pub(crate) fn waiting_agents(&self) -> Vec<Terminal> {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        let mut out: Vec<Terminal> = (reg.iter())
            .filter(|t| {
                winc_agent::tree::is_candidate(t, reg.terminals()) && t.state().needs_attention()
            })
            .cloned()
            .collect();
        out.sort_by_key(|t| (waiting_since(t), t.address.clone()));
        out
    }

    /// 返回还在运行的 agent 数量（含等用户处理的）。
    pub(crate) fn agents_live_count(&self) -> usize {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        (reg.iter())
            .filter(|t| t.live && winc_agent::tree::is_candidate(t, reg.terminals()))
            .count()
    }

    /// 返回 `term` 在列表中的轻重和创建时间。
    pub(crate) fn agent_facts(&self, term: &Terminal) -> Facts {
        let key = (term.address.clone(), term.created_ms);
        let seen = (self.agents.seen.get(&key)).is_some_and(|&turn| turn >= term.turn);
        Facts {
            weight: weight(term, seen),
            created_ms: term.created_ms,
        }
    }

    /// 打开 `term`（在别的工作区时切过去），侧栏切到 Agent 列表并滚动到它所在的行。
    pub(crate) fn go_to_agent(&mut self, term: &Terminal) {
        self.reveal_agent(&term.address);
        let root = match term.machine() {
            Some(_) => None,
            None => self.agent_owner(term),
        };
        self.open_or_switch_agent(root, &term.address);
    }

    /// 侧栏切到 Agent 列表，下一次绘制时滚动到 `address` 所在的行；侧栏收起时保持收起。
    pub(crate) fn reveal_agent(&mut self, address: &str) {
        if !self.agents_enabled() {
            return;
        }
        self.agents.reveal = Some(address.to_owned());
        self.show_list(SidebarView::Agents);
    }

    /// 切到 Agent 或文件列表，并记住这个工作区停在哪一个。
    pub(crate) fn show_list(&mut self, view: SidebarView) {
        if !matches!(view, SidebarView::Agents | SidebarView::Files) {
            return;
        }
        self.set_sidebar_view(view);
        self.agents.list_view = view;
        if let Some(root) = self.editor.root().map(std::path::Path::to_path_buf) {
            let files = view == SidebarView::Files;
            if self.state.agents.sidebar_files.get(&root).copied() != Some(files) {
                self.update_state(move |s| s.agents.set_sidebar_files(&root, files));
            }
        }
        self.request_redraw();
    }

    /// 从搜索、提交等临时页面返回之前的列表。
    pub(crate) fn back_to_list(&mut self) {
        self.show_list(self.agents.list_view);
    }

    /// 侧栏是否停在临时页面（搜索、提交、插件页面）。
    pub(crate) fn sidebar_on_page(&self) -> bool {
        self.workbench_shown()
            && !matches!(
                self.panels.sidebar.view,
                SidebarView::Agents | SidebarView::Files
            )
    }

    /// 侧栏是否正显示只有改动的文件列表。
    pub(crate) fn changed_list_shown(&self) -> bool {
        self.workbench_shown()
            && self.panels.sidebar.visible
            && self.panels.sidebar.view == SidebarView::Files
            && self.agents.changed_only
    }

    /// 侧栏是否正显示由 `agents.sidebar_area` 记录位置的列表：Agent，或只有改动的文件。
    pub(crate) fn agents_list_shown(&self) -> bool {
        self.agents_enabled()
            && self.panels.sidebar.visible
            && (self.panels.sidebar.view == SidebarView::Agents || self.changed_list_shown())
    }

    /// 切换「只看改动的文件」。
    pub(crate) fn toggle_changed_only(&mut self) {
        self.agents.changed_only = !self.agents.changed_only;
        self.relayout();
        self.request_redraw();
    }

    /// 返回工作区里有改动的文件（不含整个未跟踪的目录）和改动类型。
    pub(crate) fn changed_files(&self) -> Vec<(PathBuf, Change)> {
        let Some(status) = &self.git.status else {
            return Vec::new();
        };
        (status.entries.iter())
            .filter(|e| !e.is_dir && !e.is_submodule)
            .filter_map(|e| Some((e.path.clone(), e.unstaged.or(e.staged)?)))
            .collect()
    }

    /// 让 `sidebar_scroll` 对应现在显示的列表：两个列表各自保留滚动位置。
    pub(crate) fn sync_list_scroll(&mut self) {
        let changed = self.changed_list_shown();
        if self.agents.scroll_is_changed != changed {
            self.agents.scroll_is_changed = changed;
            std::mem::swap(
                &mut self.agents.sidebar_scroll,
                &mut self.agents.other_scroll,
            );
        }
    }

    /// 折叠或展开任务 `address` 的子 agent。
    pub(crate) fn fold_agent(&mut self, address: String, created_ms: u64, fold: bool) {
        self.agents.fold.insert((address, created_ms), fold);
        self.request_redraw();
    }

    /// 展开或折叠当前会话所在的主任务。
    pub(crate) fn toggle_dispatch_tree(&mut self) {
        let Some(address) = (self.visible_agent_address()).or(self.agents.current_address.clone())
        else {
            return;
        };
        let root = {
            let hub = self.agents_hub();
            let hub = hub.borrow();
            let reg = hub.registry();
            let root = winc_agent::tree::root_address(reg, &address);
            reg.get(root).map(|t| (t.address.clone(), t.created_ms))
        };
        let Some(key) = root else { return };
        let fold = self.agents.fold.get(&key) == Some(&false);
        self.agents.fold.insert(key, fold);
        self.reveal_agent(&address);
    }

    /// 鼠标离开列表后，不再保持点开之前的行高。
    pub(crate) fn release_held_rows(&mut self) {
        let (x, y) = self.pointer.mouse;
        if !self.agents.held.is_empty() && !self.agents.sidebar_area.contains(x, y) {
            self.agents.held.clear();
            self.request_redraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::snapshot;

    #[test]
    fn list_choice_is_remembered_and_pages_return_to_it() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.panels.sidebar.visible = true;
        app.show_list(SidebarView::Files);
        assert_eq!(app.agents.list_view, SidebarView::Files);
        app.set_sidebar_view(SidebarView::Search);
        assert!(app.sidebar_on_page());
        app.back_to_list();
        assert_eq!(app.panels.sidebar.view, SidebarView::Files);
    }

    #[test]
    fn showing_files_stays_on_files_and_only_the_shortcut_toggles() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.panels.sidebar.visible = true;
        app.show_list(SidebarView::Files);
        app.agents.changed_only = true;

        // 定位当前文件等操作在文件列表里再次调用时，不能切到 Agent。
        app.show_files();
        assert_eq!(app.panels.sidebar.view, SidebarView::Files);
        assert!(!app.agents.changed_only);

        app.agents.changed_only = true;
        app.toggle_files();
        assert_eq!(app.panels.sidebar.view, SidebarView::Agents);
        app.toggle_files();
        assert_eq!(app.panels.sidebar.view, SidebarView::Files);
        assert!(app.agents.changed_only);
    }

    #[test]
    fn two_lists_keep_their_own_scroll() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.panels.sidebar.visible = true;
        app.panels.sidebar.view = SidebarView::Agents;
        app.agents.sidebar_scroll = 120.0;
        app.panels.sidebar.view = SidebarView::Files;
        app.agents.changed_only = true;
        app.sync_list_scroll();
        assert_eq!(app.agents.sidebar_scroll, 0.0);
        app.panels.sidebar.view = SidebarView::Agents;
        app.sync_list_scroll();
        assert_eq!(app.agents.sidebar_scroll, 120.0);
    }
}
