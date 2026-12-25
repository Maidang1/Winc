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

    /// 收集打开着的、不是 `target_address` 的会话标签（agent 终端和最后输出）。
    fn other_agent_documents(&self, target_address: &str) -> Vec<winc_editor::DocumentId> {
        (self.editor.documents.iter())
            .map(|doc| doc.id)
            .filter(|&id| (self.session_address(id)).is_some_and(|addr| addr != target_address))
            .collect()
    }

    /// 在会话标签里打开指定地址的 agent：会话标签只有一个，换 agent 时关闭上一个（只是断开连接，
    /// agent 继续运行）。已结束的读取最后输出，以只读标签显示。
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

        let others = self.other_agent_documents(address);

        if let Some(doc_id) = self.find_agent_document(address) {
            self.focus_editor_terminal_document(doc_id);
            if !others.is_empty() {
                self.close_tabs(others);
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
            if !others.is_empty() {
                self.close_tabs(others);
            }
            self.refresh_visible_agent_changes();
            self.request_redraw();
            return;
        }

        // 会话标签放在会话所在的窗格（并排时的左边），排在标签栏最前。
        let first = self.editor.panes.tree.panes().first().copied();
        let target_pane = match self.agents.session_split.filter(|_| self.session_split_active()) {
            Some(pane) => pane,
            None => first.unwrap_or(self.editor.panes.focused),
        };
        let drop = TabDrop::Into {
            pane: target_pane,
            at: Some(0),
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
            if !others.is_empty() {
                self.close_tabs(others);
            }
            self.keep_session_first();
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
        if !others.is_empty() {
            if self.find_agent_document(address).is_some() || !self.editor.panes.is_split() {
                self.close_tabs(others);
            } else {
                self.agents.pending_close_after_open.extend(others);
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

    /// 通过 `hc` 的 `terminal.run` 启动新 agent（固定 `no_parent: true`），返回地址后直接打开。
    pub(crate) fn launch_agent(&mut self, command: &str) {
        self.launch_agent_with_task(command, None);
    }

    /// 启动新 agent，并把 `task` 作为开场的任务交给它；`task` 整段是一个参数，不按空格和引号拆开。
    ///
    /// 正在看远端工作区或机器时在远端启动。
    pub(crate) fn launch_agent_with_task(&mut self, command: &str, task: Option<&str>) {
        if !self.agents_enabled() {
            return;
        }
        if let Some(ws) = self.agents.active_remote.clone() {
            self.run_agent(command, task, Some(ws.machine), Some(PathBuf::from(ws.path)));
            return;
        }
        if let super::AgentScope::Machine(machine) = self.agents.scope.clone() {
            self.run_agent(command, task, Some(machine), None);
            return;
        }
        let cwd = (self.editor.workspace.as_ref())
            .map(|w| w.root.clone())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        self.run_agent(command, task, None, Some(cwd));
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
        let cwd = cwd
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        self.run_agent(command, None, Some(machine.to_owned()), cwd);
    }

    /// 发送 `terminal.run`；`machine` 为 `None` 时在本机。`command` 为空表示默认 shell，只用于远端。
    fn run_agent(
        &mut self,
        command: &str,
        task: Option<&str>,
        machine: Option<String>,
        cwd: Option<PathBuf>,
    ) {
        self.ensure_agents_connected();
        let command = command.trim();
        let argv = match launch_argv(command, task) {
            Ok(argv) => argv,
            Err(error) => {
                self.notify(
                    NoticeKind::Error,
                    t!("agents-launch-failed", name = command, error = error),
                );
                return;
            }
        };
        if argv.is_empty() && machine.is_none() {
            return;
        }
        let label = match &machine {
            Some(machine) if command.is_empty() => machine.clone(),
            Some(machine) => format!("{machine}: {command}"),
            None => command.to_owned(),
        };
        let size = self.expected_agent_terminal_size();
        let req = RpcRequest::Run(RunParams {
            argv,
            cwd,
            on: machine,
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

/// 返回启动命令的参数：`command` 按命令行拆开，`task` 整段作为最后一个参数。
///
/// 任务以 `-` 开头时前面加 `--`，不会被当成选项。
fn launch_argv(command: &str, task: Option<&str>) -> Result<Vec<String>, String> {
    if command.is_empty() {
        return Ok(Vec::new());
    }
    let mut argv = winc_config::split_tool_command(command, None)?;
    let Some(first) = argv.first() else {
        return Ok(argv);
    };
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
    if base == "codex" && !argv.iter().any(|a| a == "--no-daemon") {
        argv.insert(1, "--no-daemon".to_owned());
    }
    if let Some(task) = task.map(str::trim).filter(|t| !t.is_empty()) {
        if task.starts_with('-') {
            argv.push("--".to_owned());
        }
        argv.push(task.to_owned());
    }
    Ok(argv)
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

#[cfg(test)]
mod tests {
    use super::launch_argv;

    #[test]
    fn task_stays_one_argument() {
        let argv = launch_argv("claude --model opus", Some("修好 \"登录\" 的 bug")).unwrap();
        assert_eq!(argv, ["claude", "--model", "opus", "修好 \"登录\" 的 bug"]);
        let argv = launch_argv("codex", Some("-v 是什么")).unwrap();
        assert_eq!(argv, ["codex", "--no-daemon", "--", "-v 是什么"]);
        assert!(launch_argv("", None).unwrap().is_empty());
    }
}
