//! Agent 的打开、切换、启动、中断、结束与读取最后输出。

use std::path::PathBuf;

use winc_agent::{RpcRequest, RpcResponse, RunParams, State};
use winc_i18n::t;

use crate::app::workspace::panes::TabDrop;
use crate::app::{AlertButton, App, NoticeKind, UserEvent};

/// 启动菜单中的一条可用命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentLaunchItem {
    /// 菜单显示的简称。
    pub(crate) label: String,
    /// 完整命令行。
    pub(crate) command: String,
    /// 内置图标标识。
    pub(crate) icon: Option<&'static str>,
}

const KNOWN_LAUNCH: &[(&str, &str, Option<&str>)] = &[
    ("claude", "claude-code", Some("claude")),
    ("codex", "codex", Some("codex")),
    ("antigravity", "antigravity", Some("antigravity")),
    ("agy", "antigravity", Some("antigravity")),
];

impl App {
    /// 在后台探测登录 shell `PATH` 中可用的 agent 命令，并合并 `agents.commands` 自定义命令。
    pub(crate) fn ensure_agent_commands_probed(&mut self) {
        if self.agents.launch_probed {
            return;
        }
        let Some(proxy) = self.link.proxy.clone() else {
            return;
        };
        self.agents.launch_probed = true;
        let shell = self.format.formatter.shell().clone();
        let custom = self.config.agents_commands.clone();
        let _ = std::thread::Builder::new()
            .name("winc-agents-probe".into())
            .spawn(move || {
                let mut items = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for &(bin, label, icon) in KNOWN_LAUNCH {
                    if shell.find(bin).is_some() && seen.insert(label.to_owned()) {
                        items.push(AgentLaunchItem {
                            label: label.to_owned(),
                            command: bin.to_owned(),
                            icon,
                        });
                    }
                }
                for cmd in custom {
                    let trimmed = cmd.trim();
                    if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                        let first = trimmed.split_whitespace().next().unwrap_or(trimmed);
                        let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
                        let icon = match base {
                            "claude" | "claude-code" => Some("claude"),
                            "codex" => Some("codex"),
                            "antigravity" | "agy" => Some("antigravity"),
                            _ => None,
                        };
                        items.push(AgentLaunchItem {
                            label: trimmed.to_owned(),
                            command: trimmed.to_owned(),
                            icon,
                        });
                    }
                }
                let _ = proxy.send_event(UserEvent::AgentCommandsProbed(items));
            });
    }

    /// 接收后台探测到的启动命令列表。
    pub(crate) fn agent_commands_probed(&mut self, items: Vec<AgentLaunchItem>) {
        self.agents.launch_commands = items;
        if self.agents_view_visible() {
            self.request_redraw();
        }
    }

    /// 返回当前可用于启动菜单和空态按钮的命令列表（尚未探测完时仅含自定义项）。
    pub(crate) fn available_agent_commands(&self) -> Vec<AgentLaunchItem> {
        if !self.agents.launch_commands.is_empty() {
            return self.agents.launch_commands.clone();
        }
        self.config
            .agents_commands
            .iter()
            .filter_map(|cmd| {
                let trimmed = cmd.trim();
                (!trimmed.is_empty()).then(|| AgentLaunchItem {
                    label: trimmed.to_owned(),
                    command: trimmed.to_owned(),
                    icon: None,
                })
            })
            .collect()
    }

    /// 查找已退出 agent `address` 当前打开的只读输出文档标识。
    fn find_agent_output_document(&self, address: &str) -> Option<winc_editor::DocumentId> {
        self.agents
            .output_docs
            .iter()
            .find(|(doc_id, addr)| {
                addr.as_str() == address && self.editor.document(**doc_id).is_some()
            })
            .map(|(doc_id, _)| *doc_id)
    }

    /// 收集当前所有打开的、但不属于 `target_address` 所在主 agent 树的终端与只读输出标签。
    fn other_root_agent_documents(&self, target_address: &str) -> Vec<winc_editor::DocumentId> {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        let target_root = winc_agent::tree::root_address(reg, target_address);
        let mut out = Vec::new();
        for doc in &self.editor.documents {
            let addr = self
                .agent_address_for_doc(doc.id)
                .or_else(|| self.agents.output_docs.get(&doc.id).map(String::as_str));
            if let Some(addr) = addr
                && winc_agent::tree::root_address(reg, addr) != target_root
            {
                out.push(doc.id);
            }
        }
        out
    }

    /// 打开或切到指定地址的 agent：同一主树内各自独立标签；切换主 agent 时关闭其他主树的标签。
    /// 已结束的读取最后输出以独立只读标签显示。
    pub(crate) fn open_agent(&mut self, address: &str) {
        if !self.agents_enabled() {
            return;
        }
        self.agents.current_address = Some(address.to_owned());
        self.agents.pending_close_after_open.clear();
        self.agents
            .output_docs
            .retain(|id, _| self.editor.document(*id).is_some());
        let info = {
            let hub = self.agents_hub();
            let hub = hub.borrow();
            hub.registry().get(address).map(|term| {
                (
                    term.created_ms,
                    term.turn,
                    term.state(),
                    term.live,
                    winc_agent::describe::job(term)
                        .unwrap_or_else(|| winc_agent::describe::name(term)),
                )
            })
        };
        if let Some((created_ms, turn, state, _, _)) = &info
            && matches!(state, State::Done | State::Exited)
        {
            self.agents
                .seen
                .insert((address.to_owned(), *created_ms), *turn);
            let addr_owned = address.to_owned();
            let (created_ms, turn) = (*created_ms, *turn);
            self.update_state(move |s| s.agents.mark_seen(&addr_owned, created_ms, turn));
        }

        let other_roots = self.other_root_agent_documents(address);

        if let Some(doc_id) = self.find_agent_document(address) {
            self.focus_editor_terminal_document(doc_id);
            if !other_roots.is_empty() {
                self.close_tabs(other_roots);
            }
            self.refresh_visible_agent_changes();
            self.request_redraw();
            return;
        }

        if let Some(doc_id) = self.find_agent_output_document(address) {
            if let Some(idx) = self.editor.index_of(doc_id) {
                if idx < self.editor.tab_count() {
                    self.activate_tab(idx);
                } else if let Some(pane) = self
                    .editor
                    .panes
                    .others
                    .iter()
                    .find(|p| p.tabs.contains(&doc_id))
                    .map(|p| p.id)
                {
                    self.focus_pane(pane);
                    if let Some(new_idx) = self.editor.index_of(doc_id) {
                        self.activate_tab(new_idx);
                    }
                }
            }
            if !other_roots.is_empty() {
                self.close_tabs(other_roots);
            }
            self.refresh_visible_agent_changes();
            self.request_redraw();
            return;
        }

        // 新 agent 标签在主（左侧）窗格末尾打开，避免挤进并排右侧的改动窗格或覆盖同树已有终端标签。
        let target_pane = if self.editor.panes.is_split() {
            self.editor
                .panes
                .tree
                .panes()
                .first()
                .copied()
                .unwrap_or(self.editor.panes.focused)
        } else {
            self.editor.panes.focused
        };
        let drop = TabDrop::Into {
            pane: target_pane,
            at: None,
        };

        if let Some((_, _, _, false, title)) = info {
            if self.editor.panes.focused != target_pane {
                self.focus_pane(target_pane);
            }
            let doc_id = self
                .editor
                .show_output_at(None, &title, t!("agents-loading-output"));
            self.agents.output_docs.insert(doc_id, address.to_owned());
            if let Some(idx) = self.editor.index_of(doc_id) {
                self.activate_tab(idx);
            }
            if !other_roots.is_empty() {
                self.close_tabs(other_roots);
            }
            if let Some(req_id) = self.agents_hub().borrow_mut().request(
                self.link.key,
                RpcRequest::Read {
                    terminal: address.to_owned(),
                    lines: Some(500),
                },
            ) {
                self.agents.pending_reads.insert(req_id, (doc_id, title));
            }
            self.request_redraw();
            return;
        }

        self.open_agent_at(address, drop);
        if !other_roots.is_empty() {
            if self.find_agent_document(address).is_some() || !self.editor.panes.is_split() {
                self.close_tabs(other_roots);
            } else {
                self.agents.pending_close_after_open.extend(other_roots);
            }
        }
        self.refresh_visible_agent_changes();
    }

    /// 在指定标签放置位置打开或切到 agent `address`。
    pub(crate) fn open_agent_at(&mut self, address: &str, drop: TabDrop) {
        if !self.agents_enabled() {
            return;
        }
        if let Some(doc_id) = self.find_agent_document(address) {
            self.focus_editor_terminal_document(doc_id);
            self.request_redraw();
            return;
        }
        self.new_editor_agent_terminal(address.to_owned(), drop);
    }

    /// 从派发树面板打开或切到指定 agent（每个终端使用独立标签，不相互覆盖）。
    pub(crate) fn hop_agent(&mut self, address: &str) {
        self.open_agent(address);
    }

    /// 通过 `hc` 的 `terminal.run` 启动新 agent（固定 `no_parent: true`），返回地址后直接打开。
    pub(crate) fn launch_agent(&mut self, command: &str) {
        if !self.agents_enabled() {
            return;
        }
        if let Some(ws) = self.agents.active_remote.clone() {
            self.launch_on_hc_machine(&ws.machine, command, Some(ws.path));
            return;
        }
        if let super::AgentScope::Machine(machine) = self.agents.scope.clone() {
            self.launch_on_hc_machine(&machine, command, None);
            return;
        }
        self.ensure_agents_connected();
        let mut argv = match winc_config::split_tool_command(command, None) {
            Ok(argv) => argv,
            Err(error) => {
                self.notify(
                    NoticeKind::Error,
                    t!("agents-launch-failed", name = command, error = error),
                );
                return;
            }
        };
        if argv.is_empty() {
            return;
        }
        let base = argv[0].rsplit(['/', '\\']).next().unwrap_or(&argv[0]);
        if base == "codex" && !argv.iter().any(|a| a == "--no-daemon") {
            argv.insert(1, "--no-daemon".to_owned());
        }
        let cwd = self
            .editor
            .workspace
            .as_ref()
            .map(|w| w.root.clone())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let size = self.expected_agent_terminal_size(false);
        let req = RpcRequest::Run(RunParams {
            argv,
            cwd: Some(cwd),
            on: None,
            size: Some((size.cols, size.rows)),
            name: None,
        });
        if let Some(req_id) = self.agents_hub().borrow_mut().request(self.link.key, req) {
            self.agents
                .pending_launches
                .insert(req_id, command.to_owned());
        }
    }

    /// 在指定 HC 远端机器上启动持久 shell 或 agent（`command` 为空表示默认 shell）。
    pub(crate) fn launch_on_hc_machine(
        &mut self,
        machine: &str,
        command: &str,
        cwd: Option<String>,
    ) {
        if !self.agents_enabled() {
            return;
        }
        self.ensure_agents_connected();
        let trimmed = command.trim();
        let mut argv = if trimmed.is_empty() {
            Vec::new()
        } else {
            match winc_config::split_tool_command(trimmed, None) {
                Ok(argv) => argv,
                Err(error) => {
                    self.notify(
                        NoticeKind::Error,
                        t!("agents-launch-failed", name = trimmed, error = error),
                    );
                    return;
                }
            }
        };
        if let Some(first) = argv.first() {
            let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
            if base == "codex" && !argv.iter().any(|a| a == "--no-daemon") {
                argv.insert(1, "--no-daemon".to_owned());
            }
        }
        let cwd = cwd
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let size = self.expected_agent_terminal_size(false);
        let label = if trimmed.is_empty() {
            machine.to_owned()
        } else {
            format!("{machine}: {trimmed}")
        };
        let req = RpcRequest::Run(RunParams {
            argv,
            cwd,
            on: Some(machine.to_owned()),
            size: Some((size.cols, size.rows)),
            name: None,
        });
        if let Some(req_id) = self.agents_hub().borrow_mut().request(self.link.key, req) {
            self.agents.pending_launches.insert(req_id, label);
        }
    }

    /// 发送中断请求（`terminal.interrupt`）。
    pub(crate) fn interrupt_agent(&mut self, address: &str) {
        let name = self.agent_display_name(address);
        if let Some(req_id) = self.agents_hub().borrow_mut().request(
            self.link.key,
            RpcRequest::Interrupt {
                terminal: address.to_owned(),
            },
        ) {
            self.agents.pending_actions.insert(req_id, (false, name));
        }
    }

    /// 请求结束 agent 前弹出确认框，并注明会一并结束的存活子 agent 数量。
    pub(crate) fn ask_kill_agent(&mut self, address: &str) {
        let (name, children) = {
            let hub = self.agents_hub();
            let hub = hub.borrow();
            let reg = hub.registry();
            let name = reg
                .get(address)
                .map_or_else(|| address.to_owned(), winc_agent::describe::name);
            let children = count_live_descendants(reg, address);
            (name, children)
        };
        let title = t!("agents-kill-title", name = name);
        let detail = if children > 0 {
            t!("agents-kill-desc-children", count = children)
        } else {
            t!("agents-kill-desc").to_owned()
        };
        let buttons = vec![
            AlertButton::new(t!("agents-kill-confirm")),
            AlertButton::cancel(t!("common-cancel")),
        ];
        self.agents.pending_kill = Some(address.to_owned());
        let done = |i, _| Some(UserEvent::AgentKillConfirmed(i == 0));
        if !self.show_alert(&title, &detail, buttons, None, done) {
            self.agents.pending_kill = None;
        }
    }

    /// 处理结束确认框的结果。
    pub(crate) fn kill_agent_confirmed(&mut self, confirmed: bool) {
        let Some(address) = self.agents.pending_kill.take() else {
            return;
        };
        if !confirmed {
            return;
        }
        let name = self.agent_display_name(&address);
        if let Some(req_id) = self.agents_hub().borrow_mut().request(
            self.link.key,
            RpcRequest::Kill { terminal: address },
        ) {
            self.agents.pending_actions.insert(req_id, (true, name));
        }
    }

    /// 处理共享 [`Hub`] 投递给本窗口的 RPC 应答。
    pub(crate) fn receive_agents_responses(&mut self) {
        let replies = self.agents_hub().borrow_mut().take_responses(self.link.key);
        for (id, result) in replies {
            if self.receive_machine_response(id, &result) {
                continue;
            }
            if let Some(cmd) = self.agents.pending_launches.remove(&id) {
                match result {
                    Ok(RpcResponse::Run(term)) => {
                        self.open_agent(&term.address);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        self.notify(
                            NoticeKind::Error,
                            t!("agents-launch-failed", name = cmd, error = error),
                        );
                    }
                }
                continue;
            }
            if let Some((doc_id, title)) = self.agents.pending_reads.remove(&id) {
                let text = match result {
                    Ok(RpcResponse::Read(out)) if !out.text.trim().is_empty() => out.text,
                    Ok(RpcResponse::Read(_)) => t!("agents-no-output").to_owned(),
                    Ok(_) => t!("agents-no-output").to_owned(),
                    Err(error) => t!("agents-read-failed", error = error),
                };
                if self.editor.document(doc_id).is_some() {
                    let doc_id = self.editor.show_output_at(Some(doc_id), &title, &text);
                    if self.editor.active == self.editor.index_of(doc_id) {
                        self.request_redraw();
                    }
                }
                continue;
            }
            if let Some((is_kill, name)) = self.agents.pending_actions.remove(&id)
                && let Err(error) = result
            {
                let msg = if is_kill {
                    t!("agents-kill-failed", name = name, error = error)
                } else {
                    t!("agents-interrupt-failed", name = name, error = error)
                };
                self.notify(NoticeKind::Error, msg);
            }
        }
    }

    fn agent_display_name(&self, address: &str) -> String {
        self.agents_hub()
            .borrow()
            .registry()
            .get(address)
            .map_or_else(|| address.to_owned(), winc_agent::describe::name)
    }
}

/// 统计 `address` 在注册表中的存活子孙数量（带防环保护）。
pub(crate) fn count_live_descendants(reg: &winc_agent::Registry, address: &str) -> usize {
    let mut visited = std::collections::HashSet::new();
    let mut stack = vec![address.to_owned()];
    let mut count = 0;
    visited.insert(address.to_owned());
    while let Some(cur) = stack.pop() {
        for term in reg.iter() {
            if term.parent.as_deref() == Some(cur.as_str()) && visited.insert(term.address.clone())
            {
                if term.live {
                    count += 1;
                }
                stack.push(term.address.clone());
            }
        }
    }
    count
}
