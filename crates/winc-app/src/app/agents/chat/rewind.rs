//! 会话回退作业（Git shadow checkpoint + 分 Agent 非破坏性 Fork + 重启恢复）与编辑重发状态机。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use winc_agent::checkpoint::{
    Checkpoint, CheckpointDiff, RestoreResult, checkpoint_window, match_checkpoint,
};
use winc_agent::rewind::{
    ForkedSession, RewindMode, RewindPoint, agy_highlight_matches, build_resume_argv, fork_claude,
    fork_codex, fork_pi, is_direct_agent_terminal, parse_agy_rewind_highlight,
    supports_conversation_rewind, supports_file_fork,
};
use winc_agent::transcript::{ChatAgent, ChatItem, Found, Front, Places, Transcript};
use winc_agent::{RequestId, RpcRequest, RpcResponse, RunParams, State};
use winc_i18n::t;

use super::cite::ChatCite;
use super::composer::ChatAttachment;
use super::{ChatProcess, ChatView};
use crate::app::{App, Focus, NoticeKind, UserEvent};
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// 回退弹窗的完整状态。
#[derive(Debug, Clone)]
pub(crate) struct RewindDialog {
    /// 目标终端地址。
    pub(crate) address: String,
    /// 目标终端运行的 agent 类型。
    pub(crate) agent: ChatAgent,
    /// 工作目录（用于查询与恢复 Git shadow checkpoint）。
    pub(crate) cwd: Option<PathBuf>,
    /// 原会话文件路径（用于 Claude/Codex/pi/omp 非破坏性分叉）。
    pub(crate) session_path: Option<PathBuf>,
    session_id: Option<String>,
    process: Option<ChatProcess>,
    /// 可回退的用户消息列表（按对话时间先后排列）。
    pub(crate) points: Vec<RewindPoint>,
    /// 当前选中的节点下标。
    pub(crate) selected: usize,
    /// 当前选择的回退模式。
    pub(crate) mode: RewindMode,
    /// 正在后台加载快照列表。
    pub(crate) loading_checkpoints: bool,
    /// 递增序号，丢弃过期的异步加载/预览结果。
    pub(crate) load_seq: u64,
    /// 当前选中节点的 diff 预览结果。
    pub(crate) preview: Option<CheckpointDiff>,
    /// 正在后台计算 diff 预览。
    pub(crate) preview_loading: bool,
    /// 预览失败说明。
    pub(crate) preview_error: Option<String>,
    /// 当前预览请求序号。
    pub(crate) preview_seq: u64,
    /// 正在执行回退作业。
    pub(crate) running: bool,
    /// 弹窗内显示的错误或阻塞说明。
    pub(crate) error: Option<String>,
}

/// 用户点击历史用户消息「编辑」后暂存的草稿与目标信息。
#[derive(Debug, Clone)]
pub(crate) struct EditRewindState {
    message_id: Option<String>,
    session_id: Option<String>,
    pub(crate) row_index: usize,
    pub(crate) original_text: String,
    pub(crate) saved_text: String,
    pub(crate) saved_cites: Vec<ChatCite>,
    pub(crate) saved_attachments: Vec<ChatAttachment>,
}

mod transaction;
pub(super) use transaction::ActiveRewindJob;

impl RewindDialog {
    /// 返回当前选中的节点。
    pub(crate) fn current_point(&self) -> Option<&RewindPoint> {
        self.points.get(self.selected)
    }

    pub(crate) fn can_confirm(&self) -> bool {
        !self.running
            && !self.loading_checkpoints
            && self.current_point().is_some_and(|p| {
                p.modes.contains(&self.mode)
                    && (self.mode == RewindMode::Conversation
                        || p.checkpoint_tree.is_none()
                        || (!self.preview_loading
                            && self.preview.is_some()
                            && self.preview_error.is_none()))
            })
    }

    /// 切换模式时若当前模式不可用，自动落到第一个可用模式。
    pub(crate) fn settle_mode(&mut self) {
        if let Some(point) = self.points.get(self.selected)
            && !point.modes.is_empty()
            && !point.modes.contains(&self.mode)
        {
            self.mode = point.modes[0];
        }
    }
}

/// 根据 agent 类型和是否命中代码快照计算可用模式列表（顺序：Both / Conversation / Code）。
fn available_modes(agent: ChatAgent, has_code: bool, has_any_code: bool) -> Vec<RewindMode> {
    let conv = supports_conversation_rewind(agent);
    let mut modes = Vec::new();
    if agent == ChatAgent::Antigravity {
        modes.push(RewindMode::Both);
        if has_any_code {
            modes.push(RewindMode::Conversation);
        }
        if has_code {
            modes.push(RewindMode::Code);
        }
    } else {
        if conv && has_code {
            modes.push(RewindMode::Both);
        }
        if conv {
            modes.push(RewindMode::Conversation);
        }
        if has_code {
            modes.push(RewindMode::Code);
        }
    }
    modes
}

/// 将 argv 拼成安全的 POSIX shell 命令行（仅用于 Case B shell 终端）。
fn shell_join_argv(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| crate::app::terminal::editor::shell_quote(std::path::Path::new(arg)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 清理失败或取消时在本机写出的分叉会话文件。
#[allow(clippy::disallowed_methods, reason = "会话分叉与回退仅限本机")]
fn remove_local_fork(path: &std::path::Path) {
    let _ = std::fs::remove_file(path);
}

impl App {
    /// 打开回退弹窗；`focus_row` 为用户气泡行号，工具栏打开时为 `None`（默认选中最后一条用户消息）。
    pub(crate) fn open_chat_rewind(&mut self, address: &str, focus_row: Option<usize>) {
        if !winc_agent::tree::is_local(address) {
            return;
        }
        if self.agents.chat.active_job.is_some() {
            return;
        }
        let Some(agent) = self.chat_agent(address) else {
            return;
        };
        let cwd = self.chat_cwd(address);
        let (points, session_path, session_id, process, selected) = {
            let Some(view) = self.agents.chat.views.get(address) else {
                return;
            };
            let mut points = Vec::new();
            let mut selected = None;
            for (row_index, row) in view.rows.iter().enumerate() {
                let ChatItem::User(text) = &*row.item else {
                    continue;
                };
                if focus_row == Some(row_index) {
                    selected = Some(points.len());
                }
                let id = row
                    .meta
                    .id
                    .clone()
                    .unwrap_or_else(|| format!("row-{row_index}"));
                let modes = available_modes(agent, false, false);
                points.push(RewindPoint {
                    row_index,
                    id,
                    text: text.clone(),
                    timestamp_ms: row.meta.timestamp_ms,
                    byte_offset: row.meta.byte_offset,
                    activity_before_ms: row.meta.activity_before_ms,
                    activity_after_ms: row.meta.activity_after_ms,
                    checkpoint_tree: None,
                    modes,
                });
            }
            let selected = selected.unwrap_or_else(|| points.len().saturating_sub(1));
            (
                points,
                view.session_path(),
                view.session_id.clone(),
                view.target,
                selected,
            )
        };

        let store = self.agents_hub().borrow().checkpoints();
        let loading_checkpoints = store.is_some() && cwd.is_some() && !points.is_empty();
        let load_seq = self.agents.chat.next_rewind_seq;
        self.agents.chat.next_rewind_seq += 1;
        let initial_mode = points
            .get(selected)
            .and_then(|p| p.modes.first().copied())
            .unwrap_or(RewindMode::Conversation);

        let error = if points.is_empty() {
            Some(t!("agents-chat-rewind-none").to_owned())
        } else if !supports_conversation_rewind(agent) && !loading_checkpoints {
            Some(t!("agents-chat-rewind-unsupported").to_owned())
        } else {
            None
        };

        self.agents.chat.rewind_dialog = Some(RewindDialog {
            address: address.to_owned(),
            agent,
            cwd: cwd.clone(),
            session_path,
            session_id,
            process,
            points,
            selected,
            mode: initial_mode,
            loading_checkpoints,
            load_seq,
            preview: None,
            preview_loading: false,
            preview_error: None,
            preview_seq: load_seq,
            running: false,
            error,
        });

        if loading_checkpoints
            && let Some(store) = store
            && let Some(cwd) = cwd
            && let Some(proxy) = self.link.proxy.clone()
        {
            let addr = address.to_owned();
            winc_editor::background::spawn_blocking(move || {
                let checkpoints = store.list(&cwd).unwrap_or_default();
                let _ = proxy.send_event(UserEvent::ChatRewindLoaded {
                    address: addr,
                    seq: load_seq,
                    checkpoints,
                });
            });
        }
        self.request_redraw();
    }

    /// 接收后台读取的代码快照列表并更新各节点可用模式与默认预览。
    pub(crate) fn chat_rewind_loaded(
        &mut self,
        address: &str,
        seq: u64,
        checkpoints: Vec<Checkpoint>,
    ) {
        let should_preview = {
            let Some(dialog) = self.agents.chat.rewind_dialog.as_mut() else {
                return;
            };
            if dialog.address != address || dialog.load_seq != seq {
                return;
            }
            dialog.loading_checkpoints = false;
            let exact: Vec<_> = checkpoints
                .iter()
                .filter(|c| c.session.is_some() && c.session == dialog.session_id)
                .cloned()
                .collect();
            let terminal = dialog
                .process
                .map(|p| format!("terminal/{address}/{}", p.created_ms));
            let fallback: Vec<_> = checkpoints
                .into_iter()
                .filter(|c| c.session.is_some() && c.session == terminal)
                .collect();
            let has_any = !exact.is_empty() || !fallback.is_empty();
            for point in &mut dialog.points {
                let (after, before) = checkpoint_window(
                    point.timestamp_ms,
                    point.activity_before_ms,
                    point.activity_after_ms,
                );
                let matched = match_checkpoint(&exact, after, before)
                    .or_else(|| match_checkpoint(&fallback, after, before));
                point.checkpoint_tree = matched.map(|c| c.tree.clone());
                point.modes =
                    available_modes(dialog.agent, point.checkpoint_tree.is_some(), has_any);
            }
            if let Some(point) = dialog.points.get(dialog.selected)
                && point.modes.contains(&RewindMode::Both)
            {
                dialog.mode = RewindMode::Both;
            } else {
                dialog.settle_mode();
            }
            dialog
                .current_point()
                .and_then(|p| p.checkpoint_tree.clone())
        };
        if let Some(tree) = should_preview {
            self.request_rewind_preview(tree);
        }
        self.request_redraw();
    }

    /// 在回退弹窗中切换选中节点并刷新 diff 预览。
    pub(crate) fn select_rewind_point(&mut self, index: usize) {
        let tree = {
            let Some(dialog) = self.agents.chat.rewind_dialog.as_mut() else {
                return;
            };
            if dialog.running || index >= dialog.points.len() {
                return;
            }
            dialog.selected = index;
            dialog.preview_seq = self.agents.chat.next_rewind_seq;
            self.agents.chat.next_rewind_seq += 1;
            dialog.preview_loading = false;
            dialog.error = None;
            dialog.preview = None;
            dialog.preview_error = None;
            dialog.settle_mode();
            dialog
                .current_point()
                .and_then(|p| p.checkpoint_tree.clone())
        };
        if let Some(tree) = tree {
            self.request_rewind_preview(tree);
        }
        self.request_redraw();
    }

    /// 在回退弹窗中切换回退模式。
    pub(crate) fn select_rewind_mode(&mut self, mode: RewindMode) {
        if let Some(dialog) = self.agents.chat.rewind_dialog.as_mut()
            && !dialog.running
            && dialog
                .current_point()
                .is_some_and(|p| p.modes.contains(&mode))
        {
            dialog.mode = mode;
            dialog.error = None;
            self.request_redraw();
        }
    }

    /// 关闭回退弹窗（执行中时不关闭）。
    pub(crate) fn close_rewind_dialog(&mut self) {
        if self
            .agents
            .chat
            .rewind_dialog
            .as_ref()
            .is_some_and(|d| d.running)
        {
            return;
        }
        self.agents.chat.rewind_dialog = None;
        self.request_redraw();
    }

    fn request_rewind_preview(&mut self, tree: String) {
        let Some(store) = self.agents_hub().borrow().checkpoints() else {
            return;
        };
        let Some(dialog) = self.agents.chat.rewind_dialog.as_mut() else {
            return;
        };
        let Some(cwd) = dialog.cwd.clone() else {
            return;
        };
        let Some(proxy) = self.link.proxy.clone() else {
            return;
        };
        dialog.preview_seq = self.agents.chat.next_rewind_seq;
        self.agents.chat.next_rewind_seq += 1;
        let seq = dialog.preview_seq;
        let address = dialog.address.clone();
        dialog.preview_loading = true;
        dialog.preview_error = None;
        winc_editor::background::spawn_blocking(move || {
            let result = store.preview_changes(&cwd, &tree);
            let _ = proxy.send_event(UserEvent::ChatRewindPreview {
                address,
                seq,
                result,
            });
        });
    }

    /// 接收后台计算的 diff 预览结果。
    pub(crate) fn chat_rewind_preview(
        &mut self,
        address: &str,
        seq: u64,
        result: Result<Option<CheckpointDiff>, String>,
    ) {
        let Some(dialog) = self.agents.chat.rewind_dialog.as_mut() else {
            return;
        };
        if dialog.address != address || dialog.preview_seq != seq {
            return;
        }
        dialog.preview_loading = false;
        match result {
            Ok(Some(diff)) => dialog.preview = Some(diff),
            Ok(None) => {
                dialog.preview_error = Some(t!("agents-chat-rewind-no-checkpoint").to_owned())
            }
            Err(err) => dialog.preview_error = Some(err),
        }
        self.request_redraw();
    }

    pub(crate) fn confirm_chat_rewind(&mut self) {
        let Some(dialog) = self
            .agents
            .chat
            .rewind_dialog
            .as_ref()
            .filter(|d| d.can_confirm())
        else {
            return;
        };
        let Some(point) = dialog.current_point().cloned() else {
            return;
        };
        let address = dialog.address.clone();
        if self.chat_process(&address) != dialog.process
            || self.chat_cwd(&address) != dialog.cwd
            || self.agents.chat.views.get(&address).is_none_or(|v| {
                v.session_id != dialog.session_id || v.session_path != dialog.session_path
            })
        {
            self.rewind_error(t!("agents-chat-no-session").to_owned());
            return;
        }
        self.begin_rewind(address, point, dialog.mode, false);
    }

    fn notify_rewind_done(&mut self, mode: RewindMode, files: Option<usize>) {
        let msg = match mode {
            RewindMode::Both => t!("agents-chat-rewind-done-both").to_owned(),
            RewindMode::Conversation => t!("agents-chat-rewind-done-chat").to_owned(),
            RewindMode::Code => t!("agents-chat-rewind-done-code", count = files.unwrap_or(0)),
        };
        self.notify(NoticeKind::Info, msg);
    }

    /// 点击用户消息的「编辑」按钮，将历史消息加载回输入框进入编辑重发模式。
    pub(crate) fn start_chat_edit(&mut self, address: &str, row_index: usize) {
        if self.agents.chat.active_job.is_some() {
            return;
        }
        let Some(agent) = self.chat_agent(address) else {
            return;
        };
        if !supports_conversation_rewind(agent) {
            self.notify(NoticeKind::Warning, t!("agents-chat-rewind-unsupported"));
            return;
        }
        let working = self
            .agents_hub()
            .borrow()
            .registry()
            .get(address)
            .is_some_and(|t| t.state() == State::Working);
        if working {
            let name = self.chat_agent_label(address);
            self.notify(
                NoticeKind::Warning,
                t!("agents-chat-rewind-busy-agent", name = name),
            );
            return;
        }
        let Some(view) = self.agents.chat.views.get_mut(address) else {
            return;
        };
        let Some(row) = view.rows.get(row_index) else {
            return;
        };
        let ChatItem::User(original_text) = &*row.item else {
            return;
        };
        let original_text = original_text.clone();
        if view.editing_rewind.is_none() {
            view.editing_rewind = Some(EditRewindState {
                message_id: row.meta.id.clone(),
                session_id: view.session_id.clone(),
                row_index,
                original_text: original_text.clone(),
                saved_text: view.field.text().to_owned(),
                saved_cites: std::mem::take(&mut view.cites),
                saved_attachments: std::mem::take(&mut view.attachments),
            });
        } else if let Some(edit) = view.editing_rewind.as_mut() {
            edit.message_id = row.meta.id.clone();
            edit.session_id = view.session_id.clone();
            edit.row_index = row_index;
            edit.original_text = original_text.clone();
        }
        view.active_cite_note = None;
        view.selection = None;
        view.field.set_text(&original_text);
        view.field.set_caret(original_text.len(), false);
        self.set_focus(Focus::AgentChat);
        self.reset_blink();
        self.request_redraw();
    }

    /// 取消编辑重发模式并恢复原草稿。
    pub(crate) fn cancel_chat_edit(&mut self, address: &str) {
        if self
            .agents
            .chat
            .active_job
            .as_ref()
            .is_some_and(|job| job.owns(address))
        {
            return;
        }
        if let Some(view) = self.agents.chat.views.get_mut(address)
            && let Some(edit) = view.editing_rewind.take()
        {
            view.field.set_text(&edit.saved_text);
            view.field.set_caret(edit.saved_text.len(), false);
            view.cites = edit.saved_cites;
            view.attachments = edit.saved_attachments;
            view.active_cite_note = None;
            self.request_redraw();
        }
    }

    /// 发送前保留完整草稿，直到新会话确认接收消息。
    pub(crate) fn submit_chat_edit(&mut self, address: &str) {
        let Some(view) = self.agents.chat.views.get(address) else {
            return;
        };
        let Some(edit) = &view.editing_rewind else {
            return;
        };
        if edit.session_id != view.session_id {
            self.rewind_error(t!("agents-chat-no-session").to_owned());
            return;
        }
        let point = RewindPoint {
            row_index: edit.row_index,
            id: edit
                .message_id
                .clone()
                .unwrap_or_else(|| format!("row-{}", edit.row_index)),
            text: edit.original_text.clone(),
            timestamp_ms: None,
            byte_offset: None,
            activity_before_ms: None,
            activity_after_ms: None,
            checkpoint_tree: None,
            modes: vec![RewindMode::Conversation],
        };
        self.begin_rewind(address.to_owned(), point, RewindMode::Conversation, true);
    }
}

/// 将 `RewindMode` 映射为显示文案。
pub(crate) fn mode_label(mode: RewindMode) -> &'static str {
    match mode {
        RewindMode::Both => t!("agents-chat-rewind-mode-both"),
        RewindMode::Conversation => t!("agents-chat-rewind-mode-chat"),
        RewindMode::Code => t!("agents-chat-rewind-mode-code"),
    }
}

/// 回退弹窗的按键处理：返回是否已接管。
pub(super) fn handle_dialog_key(app: &mut App, key: &winit::keyboard::Key) -> bool {
    use winit::keyboard::{Key, NamedKey};
    let Some(dialog) = app.agents.chat.rewind_dialog.as_ref() else {
        return false;
    };
    let selected = dialog.selected;
    let count = dialog.points.len();
    let mode = dialog.mode;
    let modes = dialog
        .current_point()
        .map(|p| p.modes.clone())
        .unwrap_or_default();
    match key {
        Key::Named(NamedKey::Escape) => {
            app.close_rewind_dialog();
            true
        }
        Key::Named(NamedKey::ArrowUp) if count > 0 => {
            app.select_rewind_point(selected.saturating_sub(1));
            true
        }
        Key::Named(NamedKey::ArrowDown) if count > 0 => {
            app.select_rewind_point((selected + 1).min(count - 1));
            true
        }
        Key::Named(NamedKey::Tab) if modes.len() > 1 => {
            let pos = modes.iter().position(|&m| m == mode).unwrap_or(0);
            app.select_rewind_mode(modes[(pos + 1) % modes.len()]);
            true
        }
        Key::Named(NamedKey::Enter) => {
            app.confirm_chat_rewind();
            true
        }
        _ => true,
    }
}

/// 弹窗中的消息单行摘要。
pub(crate) fn point_preview_label(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let chars: String = line.chars().take(52).collect();
    if line.chars().count() > 52 {
        format!("{chars}…")
    } else {
        chars
    }
}

/// 生成代码变更摘要。
pub(crate) fn format_diff_summary(diff: &CheckpointDiff) -> String {
    if diff.files == 0 {
        return t!("agents-chat-rewind-no-changes").to_owned();
    }
    let paths = diff.paths.join(", ");
    t!(
        "agents-chat-rewind-changes",
        count = diff.files,
        add = diff.insertions,
        del = diff.deletions,
        paths = paths
    )
}
