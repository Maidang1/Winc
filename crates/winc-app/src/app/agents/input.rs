//! 看板与派发树面板的鼠标点击、拖动、滚动与键盘导航。

use winc_agent::{Forest, TreeOptions};
use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use crate::app::App;

use super::AgentTarget;

/// 判定点击 vs 拖动的最大指针位移（逻辑像素）。
const CLICK_SLOP: f32 = 8.0;

impl App {
    /// 按下看板或派发树面板中的第 `hit_index` 个命中目标（保存地址而非索引）。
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
            AgentTarget::Node(addr) => {
                self.agents.focused_address = Some(addr.clone());
                self.open_agent(&addr);
            }
            AgentTarget::HopNode(addr) => {
                self.hop_agent(&addr);
            }
            AgentTarget::Changes(addr) => {
                self.open_agent_changes(&addr);
            }
            AgentTarget::WorktreeChanges(path) => {
                self.open_worktree_changes(&path);
            }
            AgentTarget::Filter(filter) => {
                self.agents.filter = filter;
                self.request_redraw();
            }
            AgentTarget::LaunchMenu => {
                self.ensure_agent_commands_probed();
                let pos = self.pointer.mouse;
                self.open_agent_launch_menu(pos);
            }
            AgentTarget::Launch(cmd) => {
                self.launch_agent(&cmd);
            }
            AgentTarget::ShowSeen => {
                self.agents.show_seen = !self.agents.show_seen;
                self.request_redraw();
            }
            AgentTarget::Recheck => {
                self.agents_hub().borrow_mut().recheck();
                self.request_redraw();
            }
            AgentTarget::PanelToggle | AgentTarget::PanelClose => {
                self.toggle_dispatch_tree();
            }
            AgentTarget::PanelDivider => {}
            AgentTarget::QueryField => {
                self.agents.query_open = true;
                self.request_redraw();
            }
            AgentTarget::Workspace(root) => {
                self.agents.overview = false;
                let had_remote = self.agents.active_remote.is_some();
                self.clear_active_hc_workspace();
                let same = self
                    .editor
                    .root()
                    .is_some_and(|cur| super::ownership::canonical(cur) == super::ownership::canonical(&root));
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
                } else if had_remote {
                    self.show_agents_board();
                }
                self.request_redraw();
            }
            AgentTarget::Overview => {
                self.toggle_agents_overview();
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
            AgentTarget::HcMachineAdd => {
                self.open_hc_machine_add_dialog(None);
            }
            AgentTarget::Machine(name) => {
                self.open_hc_machine_detail_picker(name);
            }
            AgentTarget::MachineNewTerminal(name) => {
                self.launch_on_hc_machine(&name, "", None);
            }
            AgentTarget::MachineLogin(name) => {
                self.login_hc_machine(&name);
            }
            AgentTarget::HcWorkspace(ws) => {
                self.activate_hc_workspace(ws);
            }
            AgentTarget::HcWorkspaceNewTerminal(ws) => {
                self.launch_on_hc_machine(&ws.machine, "", Some(ws.path));
            }
        }
    }

    /// 滚动看板或总览区域。
    pub(in crate::app) fn agents_scroll_board(&mut self, dx: f32, dy: f32) {
        if self.agents.overview && self.agents_enabled() {
            let max_y = (self.agents.overview_content_h - self.agents.overview_area.h).max(0.0);
            let ny = (self.agents.overview_scroll + dy).clamp(0.0, max_y);
            if (ny - self.agents.overview_scroll).abs() > f32::EPSILON {
                self.agents.overview_scroll = ny;
                self.request_redraw();
            }
            return;
        }
        let max_x = (self.agents.content.0 - self.agents.board_area.w).max(0.0);
        let max_y = (self.agents.content.1 - self.agents.board_area.h).max(0.0);
        let nx = (self.agents.scroll.0 + dx).clamp(0.0, max_x);
        let ny = (self.agents.scroll.1 + dy).clamp(0.0, max_y);
        if (nx - self.agents.scroll.0).abs() > f32::EPSILON
            || (ny - self.agents.scroll.1).abs() > f32::EPSILON
        {
            self.agents.scroll = (nx, ny);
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

    /// 构建当前看板可见的森林（已打开目录时按当前工作区过滤，再应用筛选文字与已看过规则）。
    pub(crate) fn agents_board_forest(&self) -> Forest {
        let cur_root = self.editor.root().map(super::ownership::canonical);
        let candidates: Vec<winc_agent::Terminal> = {
            let hub = self.agents_hub();
            let hub = hub.borrow();
            let reg = hub.registry();
            reg.iter()
                .filter(|t| winc_agent::tree::is_candidate(t, reg.terminals()))
                .cloned()
                .collect()
        };
        let owned: Vec<winc_agent::Terminal> = if let Some(ref hc_ws) = self.agents.active_remote {
            let hub = self.agents_hub();
            let hub = hub.borrow();
            let reg = hub.registry();
            let saved = &self.state.agents.hc_workspaces;
            candidates
                .into_iter()
                .filter(|t| {
                    let (root_addr, _, cwd) = super::ownership::root_info(t, reg);
                    if let Some(owner) =
                        super::ownership::resolve_hc_workspace_owner(&root_addr, &cwd, saved)
                    {
                        return owner == *hc_ws;
                    }
                    winc_agent::machine_of(&root_addr) == Some(hc_ws.machine.as_str())
                        && super::ownership::posix_path_inside(&cwd.to_string_lossy(), &hc_ws.path)
                })
                .collect()
        } else if let Some(ref cur) = cur_root {
            let ws_pairs = self.agents_rail_workspaces_canon();
            candidates
                .into_iter()
                .filter(|t| {
                    self.agent_owner_in(t, &ws_pairs)
                        .is_some_and(|owner| super::ownership::canonical(&owner) == *cur)
                })
                .collect()
        } else {
            candidates
        };

        let hub = self.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        let open_addr = self
            .editor
            .active()
            .filter(|d| d.terminal)
            .and_then(|d| self.agent_address_for_doc(d.id));
        let opts = TreeOptions {
            show_seen: self.agents.show_seen,
            open_address: open_addr,
            seen: &self.agents.seen,
        };
        let query = self.agents.query.text().trim().to_ascii_lowercase();
        let iter = owned.iter().filter(|t| {
            if query.is_empty() {
                return true;
            }
            let name = winc_agent::describe::name(t).to_ascii_lowercase();
            let task = winc_agent::describe::task(t).to_ascii_lowercase();
            let addr = t.address.to_ascii_lowercase();
            name.contains(&query) || task.contains(&query) || addr.contains(&query)
        });
        winc_agent::tree::build_subset(iter, reg, &opts)
    }

    /// 处理看板激活时的按键（方向键在父子和同级间移动，回车打开，`/` 筛选）。
    pub(in crate::app) fn agents_on_key(&mut self, event: &KeyEvent) -> bool {
        if !self.editor.active().is_some_and(|d| d.agents) {
            return false;
        }
        if self.agents.query_open {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    self.agents.query_open = false;
                    self.agents.query.set_text("");
                    self.request_redraw();
                    return true;
                }
                Key::Named(NamedKey::Enter) => {
                    self.agents.query_open = false;
                    self.request_redraw();
                    return true;
                }
                Key::Named(NamedKey::Backspace) => {
                    self.agents.query.delete(crate::field::Unit::Char, false);
                    self.request_redraw();
                    return true;
                }
                Key::Character(text)
                    if !self.pointer.modifiers.control_key()
                        && !self.pointer.modifiers.super_key() =>
                {
                    self.agents.query.insert(text.as_str());
                    self.request_redraw();
                    return true;
                }
                _ => {}
            }
            return false;
        }

        match &event.logical_key {
            Key::Character(c) if c.as_str() == "/" => {
                self.agents.query_open = true;
                self.request_redraw();
                true
            }
            Key::Named(NamedKey::Escape) => {
                if !self.agents.query.text().is_empty() || self.agents.focused_address.is_some() {
                    self.agents.query.set_text("");
                    self.agents.focused_address = None;
                    self.request_redraw();
                    true
                } else {
                    false
                }
            }
            Key::Named(NamedKey::Enter) => {
                if let Some(addr) = self.agents.focused_address.clone() {
                    self.open_agent(&addr);
                    return true;
                }
                if let Some(first) = self.available_agent_commands().into_iter().next()
                    && self.agents_board_forest().roots.is_empty()
                {
                    self.launch_agent(&first.command);
                    return true;
                }
                false
            }
            Key::Named(
                dir @ (NamedKey::ArrowRight
                | NamedKey::ArrowLeft
                | NamedKey::ArrowDown
                | NamedKey::ArrowUp),
            ) => {
                let forest = self.agents_board_forest();
                if let Some(next) = move_focus(&forest, self.agents.focused_address.as_deref(), *dir)
                {
                    self.agents.focused_address = Some(next);
                    self.request_redraw();
                }
                true
            }
            _ => false,
        }
    }

    /// 打开指定位置上的「启动 agent」菜单（由右键菜单系统复用）。
    pub(in crate::app) fn open_agent_launch_menu(&mut self, at: (f32, f32)) {
        use crate::app::input::context_menu::MenuTarget;
        self.open_context_menu(MenuTarget::AgentLaunch, at);
    }

    /// 查找 `(x, y)` 处右键命中的 agent 目标（节点或工作区栏项）。
    pub(in crate::app) fn agent_context_target(
        &self,
        x: f32,
        y: f32,
    ) -> Option<crate::app::input::context_menu::MenuTarget> {
        use crate::app::input::context_menu::MenuTarget;
        let area = self.agents.board_area;
        let panel = self.agents.panel_area;
        let rail = self.layout.rail;
        let overview = self.agents.overview;
        self.hits.agents.iter().rev().find_map(|(rect, target)| {
            if !rect.contains(x, y) {
                return None;
            }
            match target {
                AgentTarget::Node(a) if overview || rect.intersect(area).contains(x, y) => {
                    Some(MenuTarget::AgentNode(a.clone()))
                }
                AgentTarget::OpenAgent { address, .. } if overview => {
                    Some(MenuTarget::AgentNode(address.clone()))
                }
                AgentTarget::HopNode(a) if rect.intersect(panel).contains(x, y) => {
                    Some(MenuTarget::AgentNode(a.clone()))
                }
                AgentTarget::Workspace(root) if rect.intersect(rail).contains(x, y) => {
                    Some(MenuTarget::AgentWorkspace(root.clone()))
                }
                AgentTarget::HcWorkspace(ws)
                    if overview || rect.intersect(rail).contains(x, y) =>
                {
                    Some(MenuTarget::AgentHcWorkspace(ws.clone()))
                }
                AgentTarget::Machine(name)
                    if overview || rect.intersect(rail).contains(x, y) =>
                {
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
        let commands = self.available_agent_commands();
        (0..commands.len())
            .map(|i| MenuEntry::Item(MenuCommand::AgentLaunch(i), true))
            .collect()
    }
}

#[cfg(test)]
pub(super) fn move_focus_for_test(
    forest: &Forest,
    current: Option<&str>,
    key: NamedKey,
) -> Option<String> {
    move_focus(forest, current, key)
}

fn move_focus(forest: &Forest, current: Option<&str>, key: NamedKey) -> Option<String> {
    if forest.roots.is_empty() {
        return None;
    }
    let Some(addr) = current else {
        return Some(forest.nodes[forest.roots[0]].address.clone());
    };
    let Some(idx) = forest.nodes.iter().position(|n| n.address == addr) else {
        return Some(forest.nodes[forest.roots[0]].address.clone());
    };
    match key {
        NamedKey::ArrowRight => forest.nodes[idx]
            .children
            .first()
            .map(|&c| forest.nodes[c].address.clone()),
        NamedKey::ArrowLeft => forest
            .nodes
            .iter()
            .find(|n| n.children.contains(&idx))
            .map(|p| p.address.clone()),
        NamedKey::ArrowDown | NamedKey::ArrowUp => {
            let siblings = forest
                .nodes
                .iter()
                .find(|n| n.children.contains(&idx))
                .map_or(forest.roots.as_slice(), |p| p.children.as_slice());
            let pos = siblings.iter().position(|&s| s == idx)?;
            let next_pos = if key == NamedKey::ArrowDown {
                (pos + 1).min(siblings.len() - 1)
            } else {
                pos.saturating_sub(1)
            };
            Some(forest.nodes[siblings[next_pos]].address.clone())
        }
        _ => None,
    }
}
