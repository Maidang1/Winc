//! 聊天输入框底部工具栏的模型、思考强度、授权模式与上下文用量菜单。

use winc_agent::transcript::{ChatAgent, format_model_name, format_tokens};
use winc_i18n::t;

use crate::app::App;
use crate::app::input::context_menu::{MenuCommand, MenuEntry, MenuTarget};

/// 工具栏授权胶囊的配色倾向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PermTone {
    /// 完全授权 / 跳过确认（琥珀色警示）。
    Warn,
    /// 计划模式（强调色）。
    Plan,
    /// 默认 / 自动编辑（中性色）。
    Neutral,
}

/// 菜单里的一个模型或思考强度选项。
#[derive(Debug, Clone)]
pub(crate) struct Choice {
    pub(crate) label: String,
    pub(crate) value: String,
    pub(crate) command: String,
}

/// 返回该 agent 的模型预设选项（把当前模型放在第一位并标出）。
pub(crate) fn model_choices(agent: ChatAgent, current: Option<&str>) -> Vec<Choice> {
    let presets: &[(&str, &str)] = match agent {
        ChatAgent::Claude => &[
            ("opus", "Opus"),
            ("sonnet", "Sonnet"),
            ("haiku", "Haiku"),
            ("default", "Default"),
        ],
        _ => &[],
    };
    let mut out = Vec::new();
    if let Some(cur) = current.filter(|s| !s.trim().is_empty()) {
        out.push(Choice {
            label: format!("● {}", format_model_name(cur)),
            value: cur.to_owned(),
            command: format!("/model {cur}"),
        });
    }
    for &(value, label) in presets {
        let same = current.is_some_and(|c| {
            c.eq_ignore_ascii_case(value) || c.to_ascii_lowercase().contains(value)
        });
        if same && !out.is_empty() {
            continue;
        }
        out.push(Choice {
            label: label.to_owned(),
            value: value.to_owned(),
            command: format!("/model {value}"),
        });
    }
    out
}

/// 返回该 agent 的思考强度选项。
pub(crate) fn effort_choices(agent: ChatAgent) -> Vec<Choice> {
    let (prefix, levels): (&str, &[&str]) = match agent {
        ChatAgent::Claude => ("/effort", &["low", "medium", "high", "max"]),
        ChatAgent::Pi | ChatAgent::Omp => ("/thinking", &["off", "low", "medium", "high", "xhigh"]),
        ChatAgent::Codex | ChatAgent::Antigravity => {
            ("/effort", &["low", "medium", "high", "xhigh"])
        }
        _ => return Vec::new(),
    };
    levels
        .iter()
        .map(|&value| Choice {
            label: effort_label(value).to_owned(),
            value: value.to_owned(),
            command: format!("{prefix} {value}"),
        })
        .collect()
}

/// 思考强度在工具栏和菜单上的短文字。
pub(crate) fn effort_label(effort: &str) -> &'static str {
    match effort.to_ascii_lowercase().as_str() {
        "off" | "none" => t!("agents-chat-effort-off"),
        "low" => t!("agents-chat-effort-low"),
        "medium" | "med" => t!("agents-chat-effort-medium"),
        "high" => t!("agents-chat-effort-high"),
        "xhigh" | "max" => t!("agents-chat-effort-max"),
        _ => t!("agents-chat-effort-medium"),
    }
}

/// 思考强度对应的柱状格数（`0..=3`）。
pub(crate) fn effort_bars(effort: &str) -> u8 {
    match effort.to_ascii_lowercase().as_str() {
        "off" | "none" => 0,
        "low" => 1,
        "medium" | "med" => 2,
        _ => 3,
    }
}

/// 授权模式的短文字。
pub(crate) fn permission_label(permission: &str) -> &'static str {
    match permission {
        "bypassPermissions" | "auto" | "never" => t!("agents-chat-perm-auto"),
        "acceptEdits" | "auto-edit" => t!("agents-chat-perm-edits"),
        "plan" => t!("agents-chat-perm-plan"),
        _ => t!("agents-chat-perm-default"),
    }
}

/// 授权模式对应的配色倾向。
pub(crate) fn permission_tone(permission: &str) -> PermTone {
    match permission {
        "bypassPermissions" | "auto" | "never" => PermTone::Warn,
        "plan" => PermTone::Plan,
        _ => PermTone::Neutral,
    }
}

/// 该 agent 用于「开始新对话」的命令。
pub(crate) fn clear_command(agent: ChatAgent) -> &'static str {
    match agent {
        ChatAgent::Codex | ChatAgent::Pi | ChatAgent::Omp | ChatAgent::OpenCode => "/new",
        _ => "/clear",
    }
}

/// 上下文使用百分比（已知窗口上限时）。
pub(crate) fn context_percent(tokens: u64, window: Option<u64>) -> Option<u32> {
    let window = window.filter(|&w| w > 0)?;
    Some(
        ((tokens as f64 / window as f64) * 100.0)
            .round()
            .clamp(0.0, 999.0) as u32,
    )
}

impl App {
    /// 打开聊天工具栏上的弹出菜单，优先在工具栏上方展开。
    pub(super) fn open_chat_toolbar_menu(
        &mut self,
        address: &str,
        target: MenuTarget,
        fallback_x: f32,
    ) {
        let Some(view) = self.agents.chat.views.get_mut(address) else {
            return;
        };
        view.popup.close();
        let top = view.composer_rect.bottom() - 40.0;
        let x = view.composer_rect.x.max(fallback_x - 24.0);
        self.overlays.menu_above = (view.composer_rect.h > 0.0).then_some(top - 4.0);
        self.open_context_menu(target, (x, top));
    }

    /// 模型菜单项。
    pub(in crate::app) fn chat_model_menu_entries(&self, address: &str) -> Vec<MenuEntry> {
        let agent = self.chat_agent(address).unwrap_or(ChatAgent::Claude);
        let current = self.effective_chat_model(address);
        let choices = model_choices(agent, current);
        let mut out: Vec<MenuEntry> = (0..choices.len())
            .map(|i| MenuEntry::Item(MenuCommand::ChatSelectModel(i), true))
            .collect();
        if !out.is_empty() {
            out.push(MenuEntry::Separator);
        }
        out.push(MenuEntry::Item(MenuCommand::ChatCustomModel, true));
        out
    }

    /// 模型菜单第 `index` 项的文字。
    pub(in crate::app) fn chat_model_menu_label(&self, index: usize) -> String {
        let Some(MenuTarget::ChatModel(address)) =
            self.overlays.context_menu.as_ref().map(|m| &m.target)
        else {
            return String::new();
        };
        let agent = self.chat_agent(address).unwrap_or(ChatAgent::Claude);
        let current = self.effective_chat_model(address);
        model_choices(agent, current)
            .get(index)
            .map(|c| c.label.clone())
            .unwrap_or_default()
    }

    /// 思考强度菜单项。
    pub(in crate::app) fn chat_effort_menu_entries(&self, address: &str) -> Vec<MenuEntry> {
        let agent = self.chat_agent(address).unwrap_or(ChatAgent::Claude);
        let choices = effort_choices(agent);
        (0..choices.len())
            .map(|i| MenuEntry::Item(MenuCommand::ChatSelectEffort(i), true))
            .collect()
    }

    /// 思考强度菜单第 `index` 项的文字。
    pub(in crate::app) fn chat_effort_menu_label(&self, index: usize) -> String {
        let Some(MenuTarget::ChatEffort(address)) =
            self.overlays.context_menu.as_ref().map(|m| &m.target)
        else {
            return String::new();
        };
        let agent = self.chat_agent(address).unwrap_or(ChatAgent::Claude);
        let current = self.effective_chat_effort(address);
        effort_choices(agent)
            .get(index)
            .map(|c| {
                if current == Some(c.value.as_str()) {
                    format!("● {}", c.label)
                } else {
                    c.label.clone()
                }
            })
            .unwrap_or_default()
    }

    /// 授权模式菜单项。
    pub(in crate::app) fn chat_permission_menu_entries(&self, address: &str) -> Vec<MenuEntry> {
        let agent = self.chat_agent(address).unwrap_or(ChatAgent::Claude);
        match agent {
            ChatAgent::Claude => vec![
                MenuEntry::Item(MenuCommand::ChatCyclePermission, true),
                MenuEntry::Item(MenuCommand::ChatPlanMode, true),
                MenuEntry::Separator,
                MenuEntry::Item(MenuCommand::ChatOpenTerminal, true),
            ],
            ChatAgent::Codex => vec![
                MenuEntry::Item(MenuCommand::ChatApprovals, true),
                MenuEntry::Separator,
                MenuEntry::Item(MenuCommand::ChatOpenTerminal, true),
            ],
            _ => vec![MenuEntry::Item(MenuCommand::ChatOpenTerminal, true)],
        }
    }

    /// 上下文用量菜单项。
    pub(in crate::app) fn chat_context_menu_entries(&self, _address: &str) -> Vec<MenuEntry> {
        vec![
            MenuEntry::Item(MenuCommand::ChatContextInfo, false),
            MenuEntry::Separator,
            MenuEntry::Item(MenuCommand::ChatCompact, true),
            MenuEntry::Item(MenuCommand::ChatClearSession, true),
            MenuEntry::Separator,
            MenuEntry::Item(MenuCommand::ChatOpenTerminal, true),
        ]
    }

    /// 上下文菜单第一行（只读说明）。
    pub(in crate::app) fn chat_context_menu_label(&self) -> String {
        let Some(MenuTarget::ChatContext(address)) =
            self.overlays.context_menu.as_ref().map(|m| &m.target)
        else {
            return t!("agents-chat-context-empty").to_owned();
        };
        let meta = self.agents.chat.views.get(address).map(|v| &v.meta);
        match meta.and_then(|m| m.context_tokens) {
            Some(tokens) => {
                let count = format_tokens(tokens);
                if let Some(window) = meta.and_then(|m| m.context_window)
                    && let Some(percent) = context_percent(tokens, Some(window))
                {
                    t!(
                        "agents-chat-context-tokens-window",
                        count = count,
                        window = format_tokens(window),
                        percent = percent
                    )
                } else {
                    t!("agents-chat-context-tokens", count = count)
                }
            }
            None => t!("agents-chat-context-empty").to_owned(),
        }
    }

    /// 「开始新对话」菜单项文字。
    pub(in crate::app) fn chat_clear_menu_label(&self) -> String {
        let address = self
            .overlays
            .context_menu
            .as_ref()
            .and_then(|m| match &m.target {
                MenuTarget::ChatContext(addr) => Some(addr.as_str()),
                _ => None,
            });
        let agent = address
            .and_then(|addr| self.chat_agent(addr))
            .unwrap_or(ChatAgent::Claude);
        t!("agents-chat-clear-action", cmd = clear_command(agent))
    }

    /// 执行聊天工具栏菜单中的命令。
    pub(in crate::app) fn run_chat_menu_command(&mut self, address: &str, command: MenuCommand) {
        let agent = self.chat_agent(address).unwrap_or(ChatAgent::Claude);
        match command {
            MenuCommand::ChatSelectModel(index) => {
                let current = self.effective_chat_model(address);
                if let Some(choice) = model_choices(agent, current).into_iter().nth(index) {
                    self.send_chat_command(address, &choice.command);
                }
            }
            MenuCommand::ChatCustomModel => {
                if let Some(view) = self.agents.chat.views.get_mut(address) {
                    view.field.set_text("/model ");
                    view.field.set_caret(7, false);
                }
                self.settle_focus();
                self.reset_blink();
            }
            MenuCommand::ChatSelectEffort(index) => {
                if let Some(choice) = effort_choices(agent).into_iter().nth(index) {
                    self.send_chat_command(address, &choice.command);
                }
            }
            MenuCommand::ChatCyclePermission => {
                self.send_chat_action(
                    address,
                    winc_agent::RpcRequest::Keys {
                        terminal: address.to_owned(),
                        keys: vec!["shift+tab".to_owned()],
                    },
                );
            }
            MenuCommand::ChatPlanMode => {
                self.send_chat_command(address, "/plan");
            }
            MenuCommand::ChatApprovals => {
                self.send_chat_command(address, "/approvals");
            }
            MenuCommand::ChatCompact => {
                self.send_chat_command(address, "/compact");
            }
            MenuCommand::ChatClearSession => {
                self.send_chat_command(address, clear_command(agent));
            }
            MenuCommand::ChatOpenTerminal => self.set_agent_chat(address, false),
            _ => {}
        }
        self.request_redraw();
    }

    // terminal.send 只能确认文字已发出，实际生效的配置以 agent 写入的元数据为准。
    fn effective_chat_model(&self, address: &str) -> Option<&str> {
        self.agents.chat.views.get(address)?.meta.model.as_deref()
    }

    fn effective_chat_effort(&self, address: &str) -> Option<&str> {
        self.agents.chat.views.get(address)?.meta.effort.as_deref()
    }
}
