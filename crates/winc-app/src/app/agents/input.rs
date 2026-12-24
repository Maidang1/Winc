//! Agent 侧栏列表、派发树面板与顶栏控件的鼠标点击、拖动、滚动与键盘输入。

use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use crate::app::App;

use super::{AgentScope, AgentTarget};

/// 判定点击 vs 拖动的最大指针位移（逻辑像素）。
const CLICK_SLOP: f32 = 8.0;

impl App {
    /// 按下侧栏、顶栏、左栏或派发树面板中的第 `hit_index` 个命中目标（保存地址而非索引）。
    pub(in crate::app) fn agents_mouse_down(&mut self, hit_index: usize, pos: (f32, f32)) {
        if let Some((_, target)) = self.hits.agents.get(hit_index) {
            self.agents.pressed = Some((target.clone(), pos));
        }
    }

    /// 松开鼠标左键时执行按下时捕获的地址绑定目标。
    pub(in crate::app) fn agents_mouse_up(&mut self) {
        if self.agents.panel_resizing.take().is_some() {
            // 拖动结束时才触发一次终端尺寸变更，避免 TUI 逐帧重画。
            if let Some(root) = self.editor.root().map(std::path::Path::to_path_buf) {
                let width = self.agents.panel_width;
                self.update_state(move |s| s.agents.set_panel_width(&root, width));
            }
            self.relayout();
            self.sync_terminal();
            self.request_redraw();
            return;
        }
        let Some((target, start)) = self.agents.pressed.take() else {
            return;
        };
        let (x, y) = self.pointer.mouse;
        let dx = x - start.0;
        let dy = y - start.1;
        if dx * dx + dy * dy > CLICK_SLOP * CLICK_SLOP {
            return;
        }
        self.activate_agent_target(target);
    }

    /// 开始拖动派发树面板左侧分隔条。
    pub(in crate::app) fn agents_panel_drag_start(&mut self, x: f32) {
        self.agents.panel_resizing = Some((x, self.agents.panel_width));
    }

    /// 拖动派发树面板分隔条更新宽度（不发 PTY resize）。
    pub(in crate::app) fn agents_panel_drag_move(&mut self, x: f32) -> bool {
        let Some((start_x, start_w)) = self.agents.panel_resizing else {
            return false;
        };
        let next = (start_w + (start_x - x)).clamp(
            winc_layout::agents::PANEL_MIN_W,
            winc_layout::agents::PANEL_MAX_W,
        );
        if (next - self.agents.panel_width).abs() >= 0.5 {
            self.agents.panel_width = next;
            self.request_redraw();
        }
        true
    }

    /// 执行一个 [`AgentTarget`] 对应的操作。
    pub(crate) fn activate_agent_target(&mut self, target: AgentTarget) {
        match target {
            AgentTarget::HopNode(addr) => {
                self.hop_agent(&addr);
            }
            AgentTarget::JumpWaiting => {
                self.next_waiting_agent();
            }
            AgentTarget::ToggleExited(key) => {
                if !self.agents.exited_open.remove(&key) {
                    self.agents.exited_open.insert(key);
                }
                self.request_redraw();
            }
            AgentTarget::ChangesTab => {
                self.open_current_changes_tab();
            }
            AgentTarget::ToggleSideBySide => {
                self.toggle_agent_side_by_side();
            }
            AgentTarget::LaunchMenu => {
                self.ensure_agent_commands_probed();
                let pos = self.pointer.mouse;
                self.open_agent_launch_menu(pos);
            }
            AgentTarget::Recheck => {
                self.agents_hub().borrow_mut().recheck();
                self.request_redraw();
            }
            AgentTarget::PanelToggle | AgentTarget::PanelClose => {
                self.toggle_dispatch_tree();
            }
            AgentTarget::PanelDivider => {}
            AgentTarget::Workspace(root) => {
                let same = self.agents.slot_scope.is_none()
                    && self.editor.root().is_some_and(|cur| {
                        super::ownership::canonical(cur) == super::ownership::canonical(&root)
                    });
                if !same {
                    if self.agents_enabled()
                        && !self.new_window_held()
                        && let Some(from) = self.link.key
                    {
                        self.link
                            .shared
                            .request(crate::winc::Request::SwitchWorkspace { from, root });
                    } else {
                        self.link
                            .shared
                            .request(crate::winc::Request::NewWindow(Some(root)));
                    }
                } else {
                    self.clear_active_hc_workspace();
                    self.agents.scope = AgentScope::CurrentWorkspace;
                    self.agents.sidebar_scroll = 0.0;
                    self.show_agents_sidebar();
                }
                self.request_redraw();
            }
            AgentTarget::Overview => {
                self.show_all_workspaces_sidebar();
            }
            AgentTarget::OpenFolder => {
                let at = self.pointer.mouse;
                self.open_context_menu(
                    crate::app::input::context_menu::MenuTarget::AddWorkspace,
                    at,
                );
            }
            AgentTarget::OpenAgent { root, address } => {
                self.open_or_switch_agent(root, &address);
            }
            AgentTarget::HcMachines => {
                self.open_hc_machines_picker();
            }
            AgentTarget::Machine(name) => {
                self.select_agent_scope_machine(name);
            }
            AgentTarget::HcWorkspace(ws) => {
                self.activate_hc_workspace(ws);
            }
        }
    }

    /// 滚动侧栏 Agent 列表。
    pub(in crate::app) fn agents_scroll_sidebar(&mut self, dy: f32) {
        let max_y = (self.agents.sidebar_content_h - self.agents.sidebar_area.h).max(0.0);
        let ny = (self.agents.sidebar_scroll + dy).clamp(0.0, max_y);
        if (ny - self.agents.sidebar_scroll).abs() > f32::EPSILON {
            self.agents.sidebar_scroll = ny;
            self.request_redraw();
        }
    }

    /// 滚动派发树右侧面板。
    pub(in crate::app) fn agents_scroll_panel(&mut self, dy: f32) {
        let max_y = (self.agents.panel_content_h - self.agents.panel_area.h).max(0.0);
        let ny = (self.agents.panel_scroll + dy).clamp(0.0, max_y);
        if (ny - self.agents.panel_scroll).abs() > f32::EPSILON {
            self.agents.panel_scroll = ny;
            self.request_redraw();
        }
    }

    /// 处理侧栏 Agent 筛选输入框的按键：`Escape` 先清空再失焦，`Enter` 失焦或打开首个匹配项。
    pub(in crate::app) fn on_key_agent_query(&mut self, event: &KeyEvent, base: &str, cmd: bool) {
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                if !self.agents.query.text().is_empty() {
                    self.edit_field(|f| {
                        f.set_text("");
                        true
                    });
                } else {
                    self.set_focus(super::super::Focus::Editor);
                    self.request_redraw();
                }
            }
            Key::Named(NamedKey::Enter) => {
                let first = self
                    .hits
                    .agents
                    .iter()
                    .find_map(|(rect, target)| match target {
                        AgentTarget::OpenAgent { root, address }
                            if self.agents.sidebar_area.contains(rect.x + 2.0, rect.y + 2.0) =>
                        {
                            Some((root.clone(), address.clone()))
                        }
                        _ => None,
                    });
                if let Some((root, address)) = first {
                    self.open_or_switch_agent(root, &address);
                }
            }
            _ => self.on_key_field(event, base, cmd),
        }
    }

    /// 打开指定位置上的「启动 agent」菜单（由右键菜单系统复用）。
    pub(in crate::app) fn open_agent_launch_menu(&mut self, at: (f32, f32)) {
        use crate::app::input::context_menu::MenuTarget;
        self.open_context_menu(MenuTarget::AgentLaunch, at);
    }

    /// 查找 `(x, y)` 处右键命中的 agent 目标（侧栏节点、派发树节点或工作区栏项）。
    pub(in crate::app) fn agent_context_target(
        &self,
        x: f32,
        y: f32,
    ) -> Option<crate::app::input::context_menu::MenuTarget> {
        use crate::app::input::context_menu::MenuTarget;
        let sidebar = self.agents.sidebar_area;
        let panel = self.agents.panel_area;
        let rail = self.layout.rail;
        self.hits.agents.iter().rev().find_map(|(rect, target)| {
            if !rect.contains(x, y) {
                return None;
            }
            match target {
                AgentTarget::OpenAgent { address, .. } if sidebar.contains(x, y) => {
                    Some(MenuTarget::AgentNode(address.clone()))
                }
                AgentTarget::HopNode(a) if rect.intersect(panel).contains(x, y) => {
                    Some(MenuTarget::AgentNode(a.clone()))
                }
                AgentTarget::Workspace(root) if rect.intersect(rail).contains(x, y) => {
                    Some(MenuTarget::AgentWorkspace(root.clone()))
                }
                AgentTarget::HcWorkspace(ws) if rect.intersect(rail).contains(x, y) => {
                    Some(MenuTarget::AgentHcWorkspace(ws.clone()))
                }
                AgentTarget::Machine(name) if rect.intersect(rail).contains(x, y) => {
                    Some(MenuTarget::AgentMachine(name.clone()))
                }
                _ => None,
            }
        })
    }

    /// 构造 agent 节点右键菜单项。
    pub(in crate::app) fn agent_node_menu_entries(
        &self,
        addr: &str,
    ) -> Vec<crate::app::input::context_menu::MenuEntry> {
        use crate::app::input::context_menu::{MenuCommand, MenuEntry};
        let live = self
            .agents_hub()
            .borrow()
            .registry()
            .get(addr)
            .is_some_and(|t| t.live);
        let local = winc_agent::tree::is_local(addr);
        vec![
            MenuEntry::Item(MenuCommand::AgentOpen, true),
            MenuEntry::Item(MenuCommand::AgentChanges, local),
            MenuEntry::Item(MenuCommand::AgentCopyAddress, true),
            MenuEntry::Separator,
            MenuEntry::Item(MenuCommand::AgentInterrupt, live),
            MenuEntry::Item(MenuCommand::AgentKill, live),
        ]
    }

    /// 构造「启动 agent」菜单项。
    pub(in crate::app) fn agent_launch_menu_entries(
        &self,
    ) -> Vec<crate::app::input::context_menu::MenuEntry> {
        use crate::app::input::context_menu::{MenuCommand, MenuEntry};
        if self.agents.active_remote.is_some() {
            return vec![
                MenuEntry::Item(MenuCommand::HcWorkspaceNewTerminal, true),
                MenuEntry::Item(MenuCommand::HcWorkspaceLaunchClaude, true),
                MenuEntry::Item(MenuCommand::HcWorkspaceLaunchCodex, true),
                MenuEntry::Item(MenuCommand::HcWorkspaceRunCustom, true),
            ];
        }
        if matches!(self.agents.scope, AgentScope::Machine(_)) {
            return vec![
                MenuEntry::Item(MenuCommand::HcMachineNewTerminal, true),
                MenuEntry::Item(MenuCommand::HcMachineLaunchClaude, true),
                MenuEntry::Item(MenuCommand::HcMachineLaunchCodex, true),
                MenuEntry::Item(MenuCommand::HcMachineRunCustom, true),
            ];
        }
        let commands = self.available_agent_commands();
        (0..commands.len())
            .map(|i| MenuEntry::Item(MenuCommand::AgentLaunch(i), true))
            .collect()
    }
}
