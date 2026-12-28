//! 聊天输入框底部工具栏的模型、思考强度、授权模式与上下文用量菜单。

use winc_agent::transcript::{ChatAgent, format_tokens};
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

/// 不经宿主 API 就能在运行中的 CLI 直接切换的命令。
pub(crate) fn model_command(agent: ChatAgent) -> Option<&'static str> {
    match agent {
        ChatAgent::OpenCode => None,
        ChatAgent::Omp => Some("/switch"),
        _ => Some("/model"),
    }
}

pub(crate) fn levels(agent: ChatAgent) -> &'static [&'static str] {
    match agent {
        ChatAgent::Claude => &["low", "medium", "high", "xhigh", "max", "auto"],
        ChatAgent::Pi | ChatAgent::Omp => {
            &["off", "minimal", "low", "medium", "high", "xhigh", "max"]
        }
        ChatAgent::Codex | ChatAgent::Grok => &["low", "medium", "high", "xhigh"],
        ChatAgent::Antigravity => &["low", "medium", "high", "xhigh", "max"],
        ChatAgent::OpenCode => &[],
    }
}

pub(crate) fn compact_supported(agent: ChatAgent) -> bool {
    !matches!(agent, ChatAgent::OpenCode | ChatAgent::Grok)
}

/// 思考强度在工具栏和菜单上的短文字。
pub(crate) fn effort_label(effort: &str) -> &'static str {
    match effort.to_ascii_lowercase().as_str() {
        "off" | "none" => t!("agents-chat-effort-off"),
        "low" => t!("agents-chat-effort-low"),
        "medium" | "med" => t!("agents-chat-effort-medium"),
        "high" => t!("agents-chat-effort-high"),
        "xhigh" => t!("agents-chat-effort-xhigh"),
        "max" => t!("agents-chat-effort-max"),
        "persistent" => t!("agents-chat-effort-persistent"),
        "ultra" => t!("agents-chat-effort-ultra"),
        "minimal" => t!("agents-chat-effort-minimal"),
        "auto" => t!("agents-chat-effort-auto"),
        _ => t!("agents-chat-effort-medium"),
    }
}

/// 思考强度对应的柱状格数（`0..=3`）。
pub(crate) fn effort_bars(effort: &str) -> u8 {
    match effort.to_ascii_lowercase().as_str() {
        "off" | "none" => 0,
        "low" | "minimal" => 1,
        "medium" | "med" => 2,
        _ => 3,
    }
}

/// 授权模式的短文字。
pub(crate) fn permission_label(permission: &str) -> &'static str {
    match permission {
        "bypassPermissions" => t!("agents-chat-perm-auto"),
        "auto" => t!("agents-chat-perm-managed"),
        "never" | "dontAsk" => t!("agents-chat-perm-never"),
        "acceptEdits" | "auto-edit" => t!("agents-chat-perm-edits"),
        "plan" => t!("agents-chat-perm-plan"),
        "read-only" => t!("agents-perm-read"),
        _ => t!("agents-chat-perm-default"),
    }
}

/// 授权模式对应的配色倾向。
pub(crate) fn permission_tone(permission: &str) -> PermTone {
    match permission {
        "bypassPermissions" | "never" | "dontAsk" => PermTone::Warn,
        "plan" | "read-only" => PermTone::Plan,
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

    /// 授权模式菜单项。
    pub(in crate::app) fn chat_permission_menu_entries(&self, address: &str) -> Vec<MenuEntry> {
        let agent = self.chat_agent(address).unwrap_or(ChatAgent::Claude);
        match agent {
            ChatAgent::Claude => vec![
                MenuEntry::Item(MenuCommand::ChatCyclePermission, true),
                MenuEntry::Item(MenuCommand::ChatPlanMode, true),
                MenuEntry::Item(MenuCommand::ChatClaudeRules, true),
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
    pub(in crate::app) fn chat_context_menu_entries(&self, address: &str) -> Vec<MenuEntry> {
        if !self.chat_agent(address).is_some_and(compact_supported) {
            return vec![
                MenuEntry::Item(MenuCommand::ChatContextInfo, false),
                MenuEntry::Item(MenuCommand::ChatOpenTerminal, true),
            ];
        }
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
        let Some(agent) = self.chat_agent(address) else {
            return;
        };
        if command != MenuCommand::ChatOpenTerminal && self.chat_busy(address) {
            return;
        }
        match command {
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
            MenuCommand::ChatClaudeRules => {
                if self.send_chat_command(address, "/permissions") {
                    self.set_agent_chat(address, false);
                }
            }
            MenuCommand::ChatApprovals => {
                self.open_agent_command(address, "/permissions");
            }
            MenuCommand::ChatCompact => {
                self.send_chat_command(address, "/compact");
            }
            MenuCommand::ChatClearSession if compact_supported(agent) => {
                self.send_chat_command(address, clear_command(agent));
            }
            MenuCommand::ChatOpenTerminal => self.open_chat_terminal_beside(address),
            _ => {}
        }
        self.request_redraw();
    }
}

impl App {
    pub(in crate::app) fn open_chat_message_menu(&mut self, x: f32, y: f32) -> bool {
        if !self.over_chat(x, y) || self.agents.chat.rewind_dialog.is_some() {
            return false;
        }
        let Some((_, address)) = self.shown_chat() else {
            return false;
        };
        let Some(view) = self.shown_chat_view() else {
            return false;
        };
        if !view.list.contains(x, y) || view.picker.is_some() || view.permissions.dialog.is_some() {
            return false;
        }
        let Some(row) = view.painted_rows.iter().rev().find(|row| {
            row.clip.contains(x, y)
                && view
                    .layout_for_row(row.row_key, row.is_body_layout)
                    .is_some_and(|layout| {
                        layout.point_over_text(x - row.origin.0, y - row.origin.1)
                    })
        }) else {
            return false;
        };
        let key = row.row_key;
        self.open_context_menu(MenuTarget::ChatMessage(address, key), (x, y));
        true
    }

    fn message_target(&self, address: &str, key: usize) -> Option<(usize, bool, bool)> {
        let view = self.agents.chat.views.get(address)?;
        let i = view
            .rows
            .iter()
            .position(|r| std::sync::Arc::as_ptr(&r.item) as usize == key)?;
        let user = match &*view.rows[i].item {
            super::ChatItem::User(_) => true,
            super::ChatItem::Assistant(_) => false,
            _ => return None,
        };
        let selected = view.selection.as_ref().is_some_and(|s| s.row_key == key)
            && view.selected_message_text().is_some();
        Some((i, user, selected))
    }

    // 回填上一条用户请求，用户可检查并修改后发送。不要把附件、已有草稿或隐藏的任务上下文拼进去。
    fn retry_prompt(&self, address: &str, i: usize) -> Option<&str> {
        let view = self.agents.chat.views.get(address)?;
        if !view.field.text().is_empty()
            || !view.attachments.is_empty()
            || !view.cites.is_empty()
            || view.saving_images != 0
            || view.editing_rewind.is_some()
            || view.media.annotating()
        {
            return None;
        }
        view.rows
            .get(..i)?
            .iter()
            .rev()
            .find_map(|r| match r.item.as_ref() {
                super::ChatItem::User(raw) => Some(winc_agent::board::split_board_context(raw).0),
                _ => None,
            })
            .filter(|s| !s.trim().is_empty())
    }

    pub(in crate::app) fn chat_message_entries(&self, address: &str, key: usize) -> Vec<MenuEntry> {
        use MenuCommand::*;
        let Some((i, user, selected)) = self.message_target(address, key) else {
            return vec![];
        };
        let mut items = vec![];
        if selected {
            items.extend([
                MenuEntry::Item(ChatCopySelection, true),
                MenuEntry::Item(ChatQuote, true),
                MenuEntry::Separator,
            ]);
        }
        items.extend([
            MenuEntry::Item(ChatCopyMessage, true),
            MenuEntry::Item(ChatCopyPlain, true),
            MenuEntry::Item(ChatReply, true),
        ]);
        if !user && self.retry_prompt(address, i).is_some() {
            items.push(MenuEntry::Item(ChatRetry, true));
        }
        if self.can_branch_chat(address, i) {
            items.push(MenuEntry::Item(ChatBranch, true));
        }
        if cfg!(target_os = "macos") {
            items.push(MenuEntry::Item(ChatSpeak, true));
        }
        if user && winc_agent::tree::is_local(address) {
            items.extend([
                MenuEntry::Separator,
                MenuEntry::Item(ChatEdit, true),
                MenuEntry::Item(ChatRewind, true),
            ]);
        }
        items
    }

    pub(in crate::app) fn run_chat_message_menu(
        &mut self,
        address: &str,
        key: usize,
        cmd: MenuCommand,
    ) {
        use super::ChatPart;
        let Some((i, user, selected)) = self.message_target(address, key) else {
            return;
        };
        if self.shown_chat().is_none_or(|(_, a)| a != address) {
            return;
        }
        let part = match cmd {
            MenuCommand::ChatCopySelection if selected => ChatPart::CopySelection,
            MenuCommand::ChatQuote if selected => ChatPart::QuoteSelection,
            MenuCommand::ChatCopyPlain => {
                if let Some(layout) = self.agents.chat.views[address].layout_for_row(key, false) {
                    self.set_clipboard(layout.plain_text().to_owned(), false);
                }
                return;
            }
            MenuCommand::ChatRetry if !user => {
                if let Some(prompt) = self.retry_prompt(address, i).map(str::to_owned)
                    && let Some(view) = self.agents.chat.views.get_mut(address)
                {
                    view.field.set_text(&prompt);
                    view.field.set_caret(prompt.len(), false);
                    view.popup.close();
                    self.set_focus(crate::app::Focus::AgentChat);
                    self.reset_blink();
                    self.request_redraw();
                }
                return;
            }
            MenuCommand::ChatSpeak => ChatPart::Media(super::media::MediaPart::Speak(i)),
            MenuCommand::ChatCopyMessage => ChatPart::Copy(i),
            MenuCommand::ChatReply => ChatPart::Reply(i),
            MenuCommand::ChatBranch => {
                self.branch_chat(address, i);
                return;
            }
            MenuCommand::ChatEdit if user => ChatPart::EditResend(i),
            MenuCommand::ChatRewind if user => ChatPart::OpenRewind(Some(i)),
            _ => return,
        };
        self.press_chat(address, part);
    }
}

impl App {
    pub(in crate::app) fn extend_chat_actions(&self, addr: &str, entries: &mut Vec<MenuEntry>) {
        use MenuCommand::*;
        let visible = self
            .find_agent_document(addr)
            .and_then(|id| self.chat_address(id))
            .is_some();
        entries.push(MenuEntry::Separator);
        if visible {
            entries.push(MenuEntry::Item(AgentTimeline, true));
        }
        entries.push(MenuEntry::Item(AgentSplit, self.can_split_agent(addr)));
        if winc_agent::tree::is_local(addr) {
            entries.push(MenuEntry::Item(AgentArchive, true));
        }
        entries.push(MenuEntry::Item(AgentHistory, true));
    }
}
