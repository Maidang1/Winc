//! 会话标签（当前 agent 的终端，固定在标签栏最前）以及「会话 + 代码」并排。

use winc_editor::DocumentId;
use winc_editor::panes::{Axis, PaneId};

use crate::app::App;
use crate::app::workspace::panes::TabDrop;

/// 并排时会话所占比例的范围。
const RATIO: std::ops::RangeInclusive<f32> = 0.25..=0.75;

/// 切走后最多保持连接的会话数（取自调参）：每个会话占一个 `hc attach` 进程和一份回滚缓冲，
/// 超出时断开最久没看的。
const PARKED_SESSIONS: usize = 8;

impl App {
    /// 文档 `id` 是不是会话：agent 的终端，或已结束 agent 的最后输出。
    pub(crate) fn is_session_doc(&self, id: DocumentId) -> bool {
        self.agents_enabled()
            && (self.agent_address_for_doc(id).is_some()
                || self.agents.output_docs.contains_key(&id))
    }

    /// 返回会话 `id` 对应的 agent 地址；不是会话时为 `None`。
    pub(crate) fn session_address(&self, id: DocumentId) -> Option<String> {
        if !self.agents_enabled() {
            return None;
        }
        (self.agent_address_for_doc(id).map(str::to_owned))
            .or_else(|| self.agents.output_docs.get(&id).cloned())
    }

    /// 会话标签在前台窗格中的序号；这个窗格里没有会话时为 `None`。
    pub(crate) fn session_tab_index(&self) -> Option<usize> {
        let id = |d: &winc_editor::Document| self.is_session_doc(d.id);
        self.editor.tabs().iter().position(id)
    }

    /// 同窗格切换会话。焦点在代码时仍沿用已经打开会话的窗格。
    pub(super) fn session_pane(&self) -> PaneId {
        if self.session_tab_index().is_some() {
            return self.editor.panes.focused;
        }
        self.agents
            .session_split
            .filter(|_| self.session_split_active())
            .or_else(|| {
                self.editor
                    .panes
                    .others
                    .iter()
                    .find(|p| p.tabs.iter().any(|&id| self.is_session_doc(id)))
                    .map(|p| p.id)
            })
            .unwrap_or(self.editor.panes.focused)
    }

    /// 只收起目标窗格中 `address` 以外的会话标签：还连着的只是藏起来，切回来时直接显示原来的画面，不重新
    /// 连接；已断开的和最后输出直接关闭。
    ///
    /// 在 `address` 的标签放好以后调用，会话所在的窗格不会因为一时没有标签而去掉。
    pub(in crate::app) fn retire_other_sessions(&mut self, address: &str) {
        if self.editor.panes.is_split() {
            let default = !self.state.agents.prefer_terminal;
            for id in self
                .editor
                .active()
                .map(|d| d.id)
                .into_iter()
                .chain(self.editor.panes.others.iter().filter_map(|p| p.active))
            {
                if let Some(addr) = self.agent_address_for_doc(id).map(str::to_owned) {
                    self.agents.chat.modes.entry(addr).or_insert(default);
                }
            }
        }
        let others: Vec<DocumentId> = (self.editor.tabs().iter())
            .map(|d| d.id)
            .filter(|&id| self.session_address(id).is_some_and(|addr| addr != address))
            .collect();
        if others.is_empty() {
            return;
        }
        let (shared, exclusive): (Vec<_>, Vec<_>) = others.into_iter().partition(|&id| {
            self.editor
                .panes
                .others
                .iter()
                .any(|p| p.tabs.contains(&id))
        });
        let focused = self.editor.panes.focused;
        for id in shared {
            self.agents.chat.pane_modes.remove(&(focused, id));
            if let Some(index) = self.editor.index_of(id) {
                self.editor.close(index);
            }
        }
        let (live, gone): (Vec<_>, Vec<_>) =
            (exclusive.into_iter()).partition(|&id| self.session_attached(id));
        for id in live {
            self.park_session(id);
        }
        self.close_tabs(gone);
        self.relayout();
        self.request_redraw();
    }

    /// 会话 `id` 的终端是否还连着 agent；最后输出没有终端，返回 `false`。
    fn session_attached(&self, id: DocumentId) -> bool {
        self.editor_terminal_group(id).is_some_and(|at| {
            let tabs = self.terminal.group_tabs(at);
            !tabs.is_empty() && tabs.iter().all(|tab| tab.ended.is_none())
        })
    }

    /// 藏起会话标签 `id`，保持连接。藏着的终端不发送画面，再显示时收到最新的一帧。
    fn park_session(&mut self, id: DocumentId) {
        self.editor.detach_tab(id);
        self.tabs.marked.retain(|marked| *marked != id);
        self.drop_empty_pane();
        self.forget_closed_panes();
        let mut parked = std::mem::take(&mut self.agents.parked);
        parked.retain(|&other| other != id && self.editor.is_detached(other));
        parked.push(id);
        let extra = parked.len().saturating_sub(PARKED_SESSIONS);
        let (gone, kept): (Vec<_>, Vec<_>) = (parked.into_iter().enumerate())
            .partition(|&(i, other)| i < extra || !self.session_attached(other));
        self.agents.parked = kept.into_iter().map(|(_, id)| id).collect();
        for (_, id) in gone {
            self.discard_parked_session(id);
        }
    }

    /// 断开藏着的会话 `id` 并去掉它的标签，agent 继续运行。
    pub(super) fn discard_parked_session(&mut self, id: DocumentId) {
        if self.editor.is_detached(id) {
            self.close_editor_terminal_session(id);
            self.detach_terminal_editor_document(id);
        }
    }

    /// 重新显示藏着的会话 `id`；连接已断开或 agent 已结束（`live` 为 `false`）时去掉它，返回
    /// `false`，由调用方重新打开。
    pub(super) fn unpark_session(
        &mut self,
        id: DocumentId,
        live: bool,
        split: Option<TabDrop>,
    ) -> bool {
        self.agents.parked.retain(|&other| other != id);
        if !live || !self.session_attached(id) {
            self.discard_parked_session(id);
            return false;
        }
        let pane = match split {
            Some(TabDrop::Split { pane, .. }) => pane,
            _ => self.session_pane(),
        };
        if self.editor.panes.focused != pane {
            self.focus_pane(pane);
        }
        let Some(index) = self.editor.index_of(id) else {
            return false;
        };
        let index = self.editor.bring(index);
        if let Some(split) = split {
            self.drop_tabs(&[id], id, split, false);
            return true;
        }
        self.editor.move_document(index, 0);
        if let Some(index) = self.editor.index_of(id) {
            self.activate_tab(index);
        }
        true
    }

    /// 正在处理的终端是否属于藏着的会话：它的通知不提示，状态由 Agent 列表显示。
    pub(in crate::app) fn terminal_parked(&self) -> bool {
        (self.terminal.editor_document()).is_some_and(|id| self.editor.is_detached(id))
    }

    /// 任意窗格中打开着的会话。
    pub(crate) fn session_doc(&self) -> Option<DocumentId> {
        (self.editor.documents.iter())
            .map(|d| d.id)
            .find(|&id| self.is_session_doc(id) && !self.editor.is_detached(id))
    }

    /// 把会话标签挪到前台窗格标签栏的最前，紧跟在固定的标签之后。
    pub(in crate::app) fn keep_session_first(&mut self) {
        if let Some(at) = self.session_tab_index().filter(|&at| at > 0) {
            self.editor.move_document(at, 0);
        }
    }

    /// 「会话 + 代码」按钮只合并它拆出的两栏，不能把后来添加的会话一起收掉。
    pub(crate) fn session_split_active(&self) -> bool {
        let Some(session) = self.agents.session_split else {
            return false;
        };
        let [other] = self.editor.panes.others.as_slice() else {
            return false;
        };
        let front_session = self.session_tab_index().is_some();
        let other_session = other.tabs.iter().any(|&id| self.is_session_doc(id));
        (session == self.editor.panes.focused && front_session && !other_session)
            || (session == other.id && other_session && !front_session)
    }

    /// 是否可以并排：打开着会话，而且还没有用别的方式拆分。
    pub(crate) fn can_split_session(&self) -> bool {
        self.agents_enabled() && self.session_doc().is_some() && !self.editor.panes.is_split()
    }

    /// 并排显示会话和代码，已经并排时恢复成一个。
    pub(crate) fn toggle_session_split(&mut self) {
        if self.session_split_active() {
            self.close_session_split();
        } else {
            self.open_session_split();
        }
    }

    /// 会话在左，右边是最近的文件；没有打开文件时是改动。
    fn open_session_split(&mut self) {
        if !self.can_split_session() {
            return;
        }
        let Some(session) = self.session_doc() else {
            return;
        };
        let others: Vec<DocumentId> = (self.editor.tabs().iter())
            .map(|d| d.id)
            .filter(|&id| id != session)
            .collect();
        let current = self.editor.active().map(|d| d.id);
        let shown = current
            .filter(|id| *id != session)
            .or_else(|| self.recent_tab_among(&others));
        if shown.is_none() && self.active_agent_changes_badge().is_none() {
            return;
        }
        if let Some(index) = self.editor.index_of(session) {
            self.activate_tab(index);
        }
        let left = self.editor.panes.focused;
        self.split_editor(Axis::Row);
        if !self.editor.panes.is_split() {
            return;
        }
        let right = self.editor.panes.focused;
        for &id in &others {
            self.editor.adopt_tab(id, left);
            self.editor.remove_from_pane(left, id);
        }
        match shown.and_then(|id| self.editor.index_of(id)) {
            Some(index) => self.activate_tab(index),
            None => self.open_current_changes_tab(),
        }
        // 拆分时会话也复制到了右边；右边有了别的标签以后去掉。
        let copied = self.editor.tabs().iter().position(|d| d.id == session);
        if let Some(index) = copied
            && self.editor.tab_count() > 1
        {
            self.editor.close(index);
        } else if copied.is_some() {
            // 改动没能打开，右边只有会话：不拆。
            self.unsplit_editor();
            return;
        }
        self.agents.session_split = Some(left);
        let ratio = self.agents.split_ratio.clamp(*RATIO.start(), *RATIO.end());
        if let Some(share) = self.editor.panes.tree.share_mut(0) {
            *share = ratio;
        }
        // 从会话开始并排时焦点留在会话，从文件开始时留在文件。
        if current == Some(session) {
            self.focus_pane(left);
        } else {
            self.focus_pane(right);
        }
        self.relayout();
        self.sync_terminal();
        self.request_redraw();
    }

    /// 恢复成一个窗格，标签都回到同一条标签栏，当前标签不变。没有并排时什么也不做。
    pub(crate) fn close_session_split(&mut self) {
        if !self.session_split_active() {
            self.agents.session_split = None;
            return;
        }
        self.remember_split_ratio();
        self.agents.session_split = None;
        self.unsplit_editor();
        self.keep_session_first();
        self.relayout();
        self.sync_terminal();
        self.request_redraw();
    }

    /// 记下拖动后的并排比例，下次并排时沿用。
    pub(crate) fn remember_split_ratio(&mut self) {
        if !self.session_split_active() {
            return;
        }
        let Some(share) = self.editor.panes.tree.share_mut(0).map(|s| *s) else {
            return;
        };
        if (share - self.agents.split_ratio).abs() < 0.001 {
            return;
        }
        self.agents.split_ratio = share;
        if let Some(root) = self.editor.root().map(std::path::Path::to_path_buf) {
            self.update_state(move |s| s.agents.set_split_ratio(&root, share));
        }
    }

    /// `⌘W` 收起并排会话，最后一个会话切到最近的其他标签。agent 仍在运行。
    ///
    /// 当前标签不是会话时返回 `false`。
    pub(in crate::app) fn leave_session_tab(&mut self) -> bool {
        let Some(session) =
            (self.editor.active().map(|d| d.id)).filter(|&id| self.is_session_doc(id))
        else {
            return false;
        };
        // 同一会话并排显示对话与终端时，关闭当前一侧只撤掉当前窗格里的这份视图，保留同一 PTY。
        if self
            .editor
            .panes
            .others
            .iter()
            .any(|p| p.tabs.contains(&session))
        {
            if let Some(index) = self.editor.index_of(session) {
                let pane = self.editor.panes.focused;
                self.agents.chat.pane_modes.remove(&(pane, session));
                self.editor.close(index);
                self.drop_empty_pane();
                self.forget_closed_panes();
                self.set_focus(crate::app::Focus::Editor);
                self.activate_editor_terminal();
                self.settle_focus();
                self.relayout();
                self.sync_terminal();
                self.request_redraw();
            }
            return true;
        }
        // 多会话时只撤下当前会话。最后一个会话沿用切回最近文件的行为。
        if self
            .editor
            .panes
            .others
            .iter()
            .any(|p| p.tabs.iter().any(|&id| self.is_session_doc(id)))
        {
            if self.session_attached(session) {
                self.park_session(session);
                self.set_focus(crate::app::Focus::Editor);
                self.activate_editor_terminal();
                self.relayout();
                self.sync_terminal();
            } else {
                self.close_tabs(vec![session]);
            }
            self.agents.current_address = self.visible_agent_address();
            self.request_redraw();
            return true;
        }
        let others: Vec<DocumentId> = (self.editor.tabs().iter())
            .map(|d| d.id)
            .filter(|&id| id != session)
            .collect();
        if let Some(index) =
            (self.recent_tab_among(&others)).and_then(|id| self.editor.index_of(id))
        {
            self.activate_tab(index);
            self.request_redraw();
        }
        true
    }

    /// 返回 `among` 中最近用过的标签；都没有用过时返回最后一个。
    fn recent_tab_among(&self, among: &[DocumentId]) -> Option<DocumentId> {
        (self.tab_switch.recent().iter())
            .find(|id| among.contains(id))
            .or(among.last())
            .copied()
    }
}
