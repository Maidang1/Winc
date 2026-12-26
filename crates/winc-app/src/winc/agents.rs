//! 跨窗口的 Agent 事件分发：取出共享 [`crate::app::agents::Hub`] 的事件并唤醒需要重绘的窗口。

use std::path::PathBuf;

use winit::event_loop::ActiveEventLoop;

use super::Winc;

impl Winc {
    /// 处理 `UserEvent::Agents`：更新注册表，投递 RPC 应答，刷新待恢复/待打开的 agent，
    /// 并在内容变化时请求相关窗口重绘。
    pub(super) fn handle_agents_event(&mut self) {
        let (changed, diff_stale) = {
            let mut hub = self.shared.agents.borrow_mut();
            (hub.drain(), hub.take_diff_stale())
        };
        for slot in &mut self.windows {
            slot.app.receive_agents_responses();
            slot.app.receive_chat();
            slot.app.flush_pending_agent_restore();
            slot.app.flush_pending_agent_open();
            if changed {
                slot.app.sync_terminal_editor_titles();
                if diff_stale {
                    slot.app.refresh_visible_agent_changes();
                }
                if slot.app.overlays.picker.open && slot.app.overlays.picker.hc_machines().is_some()
                {
                    slot.app.hc_machines_picker_refresh();
                    slot.app.request_redraw();
                }
            }
        }
        if changed {
            self.redraw_agents_windows();
        }
    }

    /// 处理 [`crate::winc::Request::OpenAgent`]：启用 Agent 模块时优先在同一窗口内切换工作区或远端槽位，
    /// 否则聚焦已有窗口或新开窗口。
    pub(super) fn handle_open_agent(
        &mut self,
        event_loop: &ActiveEventLoop,
        root: Option<PathBuf>,
        remote_scope: Option<crate::app::agents::AgentScope>,
        address: String,
    ) {
        if let Some(root) = root {
            if let Some(from) = self.active_editor_key()
                && self
                    .windows
                    .iter()
                    .find(|s| s.key == from)
                    .is_some_and(|s| s.app.agents_enabled())
                && let Some(key) = self.switch_workspace_in(from, root.clone())
            {
                if let Some(app) = self.by_key(key) {
                    app.reveal_agent(&address);
                    app.open_agent(&address);
                }
                return;
            }
            if let Some(key) = self.shared.window_with(&root, None) {
                self.ensure_shown(key);
                if let Some(app) = self.by_key(key) {
                    app.raise();
                    app.reveal_agent(&address);
                    app.open_agent(&address);
                }
                return;
            }
            if let Some(key) = self.new_window(event_loop, Some(root), None, true)
                && let Some(app) = self.by_key(key)
            {
                app.agents.pending_open = Some(address);
                app.flush_pending_agent_open();
            }
            return;
        }
        if let Some(scope) = remote_scope
            && let Some(from) = self.active_editor_key()
            && self
                .windows
                .iter()
                .find(|s| s.key == from)
                .is_some_and(|s| s.app.agents_enabled())
            && let Some(key) = self.switch_remote_scope_in(from, scope)
        {
            if let Some(app) = self.by_key(key) {
                app.reveal_agent(&address);
                app.open_agent(&address);
            }
            return;
        }
        if let Some(key) = self.active_editor_key()
            && let Some(app) = self.by_key(key)
        {
            app.raise();
            app.reveal_agent(&address);
            app.open_agent(&address);
        }
    }

    /// 请求所有启用了 Agent 模块且需要刷新的窗口重绘。
    pub(super) fn redraw_agents_windows(&mut self) {
        for slot in &mut self.windows {
            if slot.app.agents_enabled()
                && slot.app.agents_view_visible()
                && !slot.app.presence().is_parked()
            {
                slot.app.request_redraw();
            }
        }
    }
}
