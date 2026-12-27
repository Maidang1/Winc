//! 侧栏外壳、列表与标签栏上 Agent 控件的点击、滚动与键盘输入。

use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use winc_i18n::t;

use crate::app::App;
use crate::app::input::context_menu::{MenuCommand, MenuEntry, MenuTarget};

use super::{AgentScope, AgentTarget};

/// 判定点击 vs 拖动的最大指针位移（逻辑像素）。
const CLICK_SLOP: f32 = 8.0;

impl App {
    /// 按下侧栏、标签栏或路径行中的第 `hit_index` 个命中目标（保存地址而非索引）。
    pub(in crate::app) fn agents_mouse_down(&mut self, hit_index: usize, pos: (f32, f32)) {
        if let Some((_, target)) = self.hits.agents.get(hit_index) {
            if let AgentTarget::Board(super::board::BoardPart::CardOpen(card_id)) = target {
                self.agents.board.drag_card_id = Some(card_id.clone());
                self.pointer.drag = crate::app::Drag::BoardCard {
                    start: pos,
                    moving: false,
                };
                self.agents.board.drag_cursor = pos;
                return;
            }
            self.agents.pressed = Some((target.clone(), pos));
        }
    }

    /// 松开鼠标左键时执行按下时捕获的地址绑定目标。
    pub(in crate::app) fn agents_mouse_up(&mut self) {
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

    /// 执行一个 [`AgentTarget`] 对应的操作。
    pub(crate) fn activate_agent_target(&mut self, target: AgentTarget) {
        match target {
            AgentTarget::WaitingList => {
                let at = self.pointer.mouse;
                self.open_context_menu(MenuTarget::AgentsWaiting, at);
            }
            AgentTarget::ToggleFold {
                address,
                created_ms,
                fold,
            } => self.fold_agent(address, created_ms, fold),
            AgentTarget::Command => {
                self.run_action(winc_keymap::Action::QuickOpen);
            }
            AgentTarget::ShowList(view) => self.show_list(view),
            AgentTarget::BackToList => self.back_to_list(),
            AgentTarget::ChangedOnly => self.toggle_changed_only(),
            AgentTarget::OpenChanged(path) => {
                self.open_path(&path);
            }
            AgentTarget::MoreSpaces => {
                let at = self.pointer.mouse;
                self.open_context_menu(MenuTarget::AgentSpaces, at);
            }
            AgentTarget::Settings => {
                self.run_action(winc_keymap::Action::Settings);
            }
            AgentTarget::SessionMenu(address) => {
                let at = self.pointer.mouse;
                self.open_context_menu(MenuTarget::AgentNode(address), at);
            }
            AgentTarget::SessionView { address, chat } => self.choose_agent_view(&address, chat),
            AgentTarget::OpenBoards => self.open_agent_boards(),
            AgentTarget::OpenHistory => self.open_agent_history(""),
            AgentTarget::OpenUnread(address, created) => {
                let term = self.agents_hub().borrow().registry().get(&address).cloned();
                if let Some(term) = term
                    && term.created_ms == created
                    && !self.agent_snoozed(&term)
                    && self.agent_facts(&term).weight == winc_layout::agents::list::Weight::Fresh
                {
                    self.finish_agent_group(false);
                    self.agents.query.set_text("");
                    self.show_agents_sidebar();
                    self.go_to_agent(&term);
                }
            }
            AgentTarget::OpenBoardCard { board_id, card_id } => {
                self.open_board_card(board_id, card_id);
            }
            AgentTarget::Board(part) => self.press_board(part),
            AgentTarget::Chat { address, part } => self.press_chat(&address, part),
            AgentTarget::ToggleExited(key) => {
                if !self.agents.exited_open.remove(&key) {
                    self.agents.exited_open.insert(key);
                }
                self.request_redraw();
            }
            AgentTarget::ChangesTab => {
                self.open_current_changes_tab();
            }
            AgentTarget::ToggleSplit => self.toggle_session_split(),
            AgentTarget::LaunchMenu => {
                self.ensure_agent_commands_probed();
                let pos = self.pointer.mouse;
                self.open_agent_launch_menu(pos);
            }
            AgentTarget::LaunchCommand { command, .. } => {
                if command.is_empty() {
                    self.ensure_agent_commands_probed();
                    let pos = self.pointer.mouse;
                    self.open_agent_launch_menu(pos);
                } else {
                    self.launch_agent(&command);
                }
            }
            AgentTarget::Recheck => {
                self.agents_hub().borrow_mut().recheck();
                self.request_redraw();
            }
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
                self.open_context_menu(MenuTarget::AddWorkspace, at);
            }
            AgentTarget::OpenAgent { root, address } => {
                self.hold_tall_row(&address);
                self.open_or_switch_agent(root, &address);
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

    /// 点开还没看过的主任务后它会标为已看、收成一行：鼠标还在列表里时保持原来的行高，下面的行不
    /// 跳动。
    fn hold_tall_row(&mut self, address: &str) {
        let held = {
            let hub = self.agents_hub();
            let hub = hub.borrow();
            (hub.registry().get(address))
                .filter(|t| self.agent_facts(t).weight.tall())
                .map(|t| (t.address.clone(), t.created_ms))
        };
        self.agents.held.extend(held);
    }

    /// 处理侧栏 Agent 筛选输入框的按键：`Escape` 先清空再失焦，`Enter` 失焦或打开首个匹配项。
    pub(in crate::app) fn on_key_agent_query(&mut self, event: &KeyEvent, base: &str, cmd: bool) {
        if self.agents.group_edit.is_some() {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) => self.finish_agent_group(false),
                Key::Named(NamedKey::Enter) => self.finish_agent_group(true),
                _ => self.on_key_field(event, base, cmd),
            }
            return;
        }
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
                            if self
                                .agents
                                .sidebar_area
                                .contains(rect.x + 2.0, rect.y + 2.0) =>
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
        self.open_context_menu(MenuTarget::AgentLaunch, at);
    }

    /// 查找 `(x, y)` 处右键命中的 agent 目标（侧栏里的 agent、底栏圆点或路径行）。
    pub(in crate::app) fn agent_context_target(&self, x: f32, y: f32) -> Option<MenuTarget> {
        let sidebar = self.agents.sidebar_area;
        let footer = self.layout.shell.footer;
        self.hits.agents.iter().rev().find_map(|(rect, target)| {
            if !rect.contains(x, y) {
                return None;
            }
            match target {
                AgentTarget::OpenAgent { address, .. } if sidebar.contains(x, y) => {
                    Some(MenuTarget::AgentNode(address.clone()))
                }
                AgentTarget::SessionMenu(a) => Some(MenuTarget::AgentNode(a.clone())),
                AgentTarget::Chat {
                    address,
                    part: super::chat::ChatPart::ContextMenu,
                } => Some(MenuTarget::ChatContext(address.clone())),
                AgentTarget::Workspace(root) if footer.contains(x, y) => {
                    Some(MenuTarget::AgentWorkspace(root.clone()))
                }
                AgentTarget::HcWorkspace(ws) if footer.contains(x, y) => {
                    Some(MenuTarget::AgentHcWorkspace(ws.clone()))
                }
                AgentTarget::Machine(name) if footer.contains(x, y) => {
                    Some(MenuTarget::AgentMachine(name.clone()))
                }
                _ => None,
            }
        })
    }

    /// 构造 agent 节点右键菜单项。
    pub(in crate::app) fn agent_node_menu_entries(&self, addr: &str) -> Vec<MenuEntry> {
        let term = self.agents_hub().borrow().registry().get(addr).cloned();
        let live = term.as_ref().is_some_and(|t| t.live);
        let local = winc_agent::tree::is_local(addr);
        let chat = self
            .find_agent_document(addr)
            .and_then(|id| self.chat_address(id))
            .is_some();
        let mut entries = if chat {
            vec![
                MenuEntry::Item(MenuCommand::ChatOpenTerminal, live),
                MenuEntry::Item(
                    MenuCommand::ChatCompact,
                    live && !self.chat_busy(addr)
                        && self
                            .chat_agent(addr)
                            .is_some_and(super::chat::controls::compact_supported),
                ),
                MenuEntry::Item(MenuCommand::ChatShowRewind, live),
                MenuEntry::Separator,
            ]
        } else {
            vec![MenuEntry::Item(MenuCommand::AgentOpen, true)]
        };
        if let Some(term) = term {
            let entry = self.state.agents.session_entry(addr, term.created_ms);
            let pin = if entry.is_some_and(|e| e.pinned) {
                MenuCommand::AgentUnpin
            } else {
                MenuCommand::AgentPin
            };
            let snooze = if self.agent_snoozed(&term) {
                MenuCommand::AgentWake
            } else {
                MenuCommand::AgentSnooze
            };
            entries.push(MenuEntry::Item(pin, true));
            entries.push(MenuEntry::Item(MenuCommand::AgentSetGroup, true));
            if entry.is_some_and(|e| !e.group.is_empty()) {
                entries.push(MenuEntry::Item(MenuCommand::AgentClearGroup, true));
            }
            entries.push(MenuEntry::Item(snooze, true));
            entries.push(MenuEntry::Item(
                MenuCommand::AgentNextUnread,
                self.unread_target().is_some(),
            ));
            entries.push(MenuEntry::Separator);
        }
        entries.extend([
            MenuEntry::Item(MenuCommand::AgentChanges, local),
            MenuEntry::Item(MenuCommand::AgentCopyAddress, true),
            MenuEntry::Separator,
            MenuEntry::Item(MenuCommand::AgentInterrupt, live),
            MenuEntry::Item(MenuCommand::AgentKill, live),
        ]);
        self.extend_chat_actions(addr, &mut entries);
        entries
    }

    /// 操作会话偏好，不向终端或模型发送指令。
    pub(in crate::app) fn run_agent_list_command(&mut self, addr: &str, command: MenuCommand) {
        if command == MenuCommand::AgentNextUnread {
            if let Some((_, target)) = self.unread_target() {
                self.activate_agent_target(target);
            }
            return;
        }
        let Some(created) = self
            .agents_hub()
            .borrow()
            .registry()
            .get(addr)
            .map(|t| t.created_ms)
        else {
            return;
        };
        if command == MenuCommand::AgentSetGroup {
            self.finish_agent_group(false);
            self.show_agents_sidebar();
            let previous = self.agents.query.text().to_owned();
            self.agents.group_edit = Some((addr.into(), created, previous));
            let group = self
                .state
                .agents
                .session_entry(addr, created)
                .map_or("", |e| e.group.as_str());
            self.agents.query.set_text(group);
            self.agents.query.select_all();
            self.set_focus(crate::app::Focus::AgentQuery);
            self.request_redraw();
            return;
        }
        let wake = super::board::now_ms().saturating_add(3_600_000);
        let address = addr.to_owned();
        self.update_state(move |s| {
            s.agents
                .update_session_entry(&address, created, |entry| match command {
                    MenuCommand::AgentPin => entry.pinned = true,
                    MenuCommand::AgentUnpin => entry.pinned = false,
                    MenuCommand::AgentClearGroup => entry.group.clear(),
                    MenuCommand::AgentSnooze => entry.wake_ms = wake,
                    MenuCommand::AgentWake => entry.wake_ms = 0,
                    _ => {}
                });
        });
        self.agents.reveal = Some(addr.to_owned());
        self.request_redraw();
    }

    /// 结束分组名编辑，恢复原筛选。编辑期间地址被复用时丢弃本次输入。
    pub(crate) fn finish_agent_group(&mut self, save: bool) {
        let Some((addr, created, previous)) = self.agents.group_edit.take() else {
            return;
        };
        let group = self.agents.query.text().trim().to_owned();
        self.agents.query.set_text(&previous);
        if self.focus == crate::app::Focus::AgentQuery {
            self.set_focus(crate::app::Focus::Editor);
        }
        if save
            && self
                .agents_hub()
                .borrow()
                .registry()
                .get(&addr)
                .is_some_and(|t| t.created_ms == created)
        {
            self.agents.reveal = Some(addr.clone());
            self.update_state(move |s| {
                s.agents
                    .update_session_entry(&addr, created, |entry| entry.group = group);
            });
        }
        self.request_redraw();
    }

    /// 构造「启动 agent」菜单项。
    pub(in crate::app) fn agent_launch_menu_entries(&self) -> Vec<MenuEntry> {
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

    /// 「等你处理」菜单：每个 agent 一项，等待最久的在前。
    pub(in crate::app) fn waiting_menu_entries(&self) -> Vec<MenuEntry> {
        (0..self.waiting_agents().len())
            .map(|i| MenuEntry::Item(MenuCommand::AgentWaiting(i), true))
            .collect()
    }

    /// 「等你处理」菜单第 `index` 项的文字：任务名和卡在哪里。
    pub(in crate::app) fn waiting_menu_label(&self, index: usize) -> String {
        let waiting = self.waiting_agents();
        let Some(term) = waiting.get(index) else {
            return String::new();
        };
        let name =
            winc_agent::describe::job(term).unwrap_or_else(|| winc_agent::describe::name(term));
        let why = (term.status.as_ref())
            .and_then(|s| s.msg.clone())
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| crate::view::agents::state_word(term.state()).to_owned());
        let why = why.lines().next().unwrap_or_default().to_owned();
        format!("{name} — {why}")
    }

    /// 打开「等你处理」菜单第 `index` 项的 agent。
    pub(in crate::app) fn open_waiting_agent(&mut self, index: usize) {
        if let Some(term) = self.waiting_agents().get(index).cloned() {
            self.agents.waiting_cursor =
                Some((super::list::waiting_since(&term), term.address.clone()));
            self.go_to_agent(&term);
        }
    }

    /// 底栏「⋯」菜单：全部工作区，现在的一个打勾由文字前的圆点表示。
    pub(in crate::app) fn space_menu_entries(&self) -> Vec<MenuEntry> {
        let mut out: Vec<MenuEntry> = (0..self.agent_spaces().len())
            .map(|i| MenuEntry::Item(MenuCommand::AgentSpace(i), true))
            .collect();
        out.push(MenuEntry::Separator);
        out.push(MenuEntry::Item(MenuCommand::ManageHcMachines, true));
        out
    }

    /// 底栏「⋯」菜单第 `index` 项的文字。
    pub(in crate::app) fn space_menu_label(&self, index: usize) -> String {
        let spaces = self.agent_spaces();
        let Some(space) = spaces.get(index) else {
            return String::new();
        };
        let mark = if space.current { "● " } else { "" };
        match space.waiting {
            0 => format!("{mark}{}", space.name),
            n => format!(
                "{mark}{} · {}",
                space.name,
                t!("agents-status-waiting", count = n)
            ),
        }
    }

    /// 切到底栏「⋯」菜单第 `index` 项的工作区。
    pub(in crate::app) fn open_space(&mut self, index: usize) {
        if let Some(space) = self.agent_spaces().get(index) {
            self.activate_agent_target(space.target());
        }
    }
}
