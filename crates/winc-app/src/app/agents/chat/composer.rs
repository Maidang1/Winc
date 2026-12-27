//! 聊天输入框的附件（图片/文件选择、剪贴板粘贴、拖放、缩略图）、`/` 命令与 `@` 文件补全、
//! 历史消息浮窗，以及基于当前会话状态的快捷建议。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use winc_agent::transcript::{ChatAgent, ChatItem};
use winc_i18n::t;
use winc_preview::image::Pixels;

use super::ChatView;
use super::cite::{ChatCite, format_cites_and_body};
use crate::app::{App, NoticeKind, UserEvent};

/// 单条消息最多附加多少个文件或图片。
pub(crate) const MAX_ATTACHMENTS: usize = 12;
/// 缩略图最长边（逻辑像素的两倍，适应 Retina 屏幕）。
const THUMB_MAX: u32 = 112;
/// `@` 文件补全和历史记录最多显示几项。
const MAX_POPUP_ITEMS: usize = 8;
/// 上下文 token 达到此值时显示「先压缩」建议。
const HIGH_CONTEXT_TOKENS: u64 = 150_000;

/// 一个待发送的附件（图片或普通文件）。
#[derive(Debug, Clone)]
pub(crate) struct ChatAttachment {
    /// 文件在本机的路径。
    pub(crate) path: PathBuf,
    /// 显示用的文件名。
    pub(crate) name: String,
    /// 是否为图片文件（在输入框上方显示缩略图）。
    pub(crate) is_image: bool,
    /// 已解码并缩放好的缩略图；非图片或尚未解码完成时为 `None`。
    pub(crate) thumb: Option<Arc<Pixels>>,
}

/// 输入框上方浮窗的种类。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum PopupKind {
    /// 未打开。
    #[default]
    None,
    /// `/` 斜杠命令补全。
    Slash,
    /// `@` 工作区文件引用补全（记录 `@query` 在输入框中的字节范围）。
    Mention { start: usize, end: usize },
}

/// 浮窗中的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PopupItem {
    /// 主标题（命令名、文件名或消息摘要）。
    pub(crate) label: String,
    /// 辅助说明（命令简介或相对目录）。
    pub(crate) detail: String,
    /// 选中后填入或发送的内容。
    pub(crate) insert: String,
    /// 是否是文件项（绘制文件图标）。
    pub(crate) is_file: bool,
}

/// 输入框上方的补全 / 历史浮窗状态。
#[derive(Debug, Clone, Default)]
pub(crate) struct ChatPopup {
    pub(crate) kind: PopupKind,
    pub(crate) items: Vec<PopupItem>,
    pub(crate) selected: usize,
}

impl ChatPopup {
    pub(crate) fn is_open(&self) -> bool {
        self.kind != PopupKind::None && !self.items.is_empty()
    }

    pub(crate) fn close(&mut self) {
        self.kind = PopupKind::None;
        self.items.clear();
        self.selected = 0;
    }

    pub(crate) fn move_selection(&mut self, down: bool) {
        if self.items.is_empty() {
            return;
        }
        let len = self.items.len();
        self.selected = if down {
            (self.selected + 1) % len
        } else {
            (self.selected + len - 1) % len
        };
    }
}

/// 输入框上方的一枚快捷建议胶囊。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChatSuggestion {
    /// 胶囊上显示的短文字。
    pub(crate) label: String,
    /// 点击后直接发送的消息或斜杠命令。
    pub(crate) prompt: String,
}

/// 只列 CLI 接受的命令名，参数由用户在草稿里填写。
fn slash_names(agent: ChatAgent) -> impl Iterator<Item = &'static str> {
    match agent {
        ChatAgent::Claude => {
            "compact clear context cost init review security-review pr-comments add-dir model
            effort plan status permissions help goal loop"
        }
        ChatAgent::Codex => {
            "model permissions review new resume fork init compact diff mention status mcp quit
            skills goal"
        }
        ChatAgent::Pi => {
            "model thinking new resume compact tree fork clone session name settings scoped-models
            export copy reload hotkeys quit"
        }
        ChatAgent::Omp => {
            "model switch new clear compact handoff resume retry plan goal btw queue fast context
            usage todo rename export restart effort loop guided-goal plan-review vibe ultrafast
            slow skillful extended-context computer advisor force schedule pause tan cleanse omfg
            ratchet commit prewalk modelpreset sampling fresh shake delete branch fork tree pin
            unpin move wt add-dir remove-dir dirs session jobs tools memory secrets mcp ssh skills
            plugins marketplace reload-plugins extensions agents hub git local copy open dump
            share collab join leave trace stats security live record browser forget-approvals
            debug settings setup login logout hotkeys changelog quit"
        }
        ChatAgent::Antigravity => {
            "add-dir agents artifact btw changelog clear codesearch config context copy credits
            diff effort exit feedback fork help hooks keybindings logout mcp model open
            permissions plugin projects record remote-control rename resume skills statusline
            tasks thinking title usage voice goal compact schedule browser plan grill-me teamwork
            learn boost"
        }
        ChatAgent::Grok => "model effort",
        ChatAgent::OpenCode => "",
    }
    .split_ascii_whitespace()
    .chain(["rewind"])
}

fn description(name: &str) -> &'static str {
    match name {
        "model" | "switch" => t!("agents-cmd-model"),
        "permissions" => t!("agents-cmd-approvals"),
        "rewind" => t!("agents-chat-rewind"),
        "compact" => t!("agents-cmd-compact"),
        "clear" => t!("agents-cmd-clear"),
        "new" => t!("agents-cmd-new"),
        "effort" => t!("agents-cmd-effort"),
        "thinking" => t!("agents-cmd-thinking"),
        "plan" => t!("agents-cmd-plan"),
        "review" => t!("agents-cmd-review"),
        "cost" => t!("agents-cmd-cost"),
        "status" => t!("agents-cmd-status"),
        "help" => t!("agents-cmd-help"),
        "resume" => t!("agents-cmd-resume"),
        "fork" => t!("agents-cmd-fork"),
        "skills" => t!("agents-cmd-skills"),
        "diff" => t!("agents-cmd-diff"),
        "goal" => t!("agents-cmd-goal"),
        "loop" => t!("agents-cmd-loop"),
        "schedule" => t!("agents-cmd-schedule"),
        "teamwork" => t!("agents-cmd-teamwork"),
        "boost" => t!("agents-cmd-boost"),
        "learn" => t!("agents-cmd-learn"),
        "grill-me" => t!("agents-cmd-grill"),
        _ => "",
    }
}

pub(super) fn terminal_command(agent: ChatAgent, command: &str) -> bool {
    Some(command) == super::controls::model_command(agent)
        || match agent {
            ChatAgent::Codex => matches!(
                command,
                "/permissions"
                    | "/resume"
                    | "/fork"
                    | "/diff"
                    | "/skills"
                    | "/review"
                    | "/status"
                    | "/mcp"
                    | "/mention"
            ),
            ChatAgent::Claude => {
                matches!(command, "/permissions" | "/status" | "/context" | "/help")
            }
            ChatAgent::Pi | ChatAgent::Omp => matches!(
                command,
                "/resume" | "/tree" | "/settings" | "/model" | "/scoped-models" | "/hotkeys"
            ),
            ChatAgent::Antigravity => matches!(
                command,
                "/resume" | "/config" | "/permissions" | "/projects" | "/skills" | "/mcp" | "/help"
            ),
            _ => false,
        }
}

pub(super) fn commands(
    agent: ChatAgent,
    custom: &super::commands::Commands,
) -> Vec<super::picker::Entry> {
    use super::picker::{Action, Entry, Kind};
    let presets: &[&str] = if agent == ChatAgent::Claude {
        &["loop 10m", "loop 30m", "loop 1h"]
    } else {
        &[]
    };
    let mut rows: Vec<Entry> = slash_names(agent)
        .chain(presets.iter().copied())
        .map(|name| {
            let title = format!("/{name}");
            let action = match name {
                "rewind" => Action::Rewind,
                "model" | "switch" => Action::Menu(Kind::Model),
                "thinking" if agent == ChatAgent::Pi => Action::Menu(Kind::Effort),
                "effort" => Action::Menu(Kind::Effort),
                _ => Action::Prefix(format!("{title} ")),
            };
            Entry {
                title,
                detail: description(name.split_ascii_whitespace().next().unwrap_or(name))
                    .to_owned(),
                checked: false,
                id: String::new(),
                action,
            }
        })
        .collect();
    for (name, detail) in custom {
        if slash_names(agent).any(|n| n == name) {
            continue;
        }
        rows.push(Entry {
            title: format!("/{name}"),
            id: String::new(),
            detail: detail.clone(),
            checked: false,
            action: Action::Prefix(format!("/{name} ")),
        });
    }
    rows
}

/// 从文件解码并生成适配 [`THUMB_MAX`] 的缩略图。
fn decode_thumb(path: &Path) -> Option<Arc<Pixels>> {
    let bytes = winc_backend::fs::read(path).ok()?;
    let pixels = winc_preview::image::decode_bytes(&bytes).ok()?;
    Some(fit_thumb(pixels))
}

fn fit_thumb(pixels: Pixels) -> Arc<Pixels> {
    let (w, h) = (pixels.width, pixels.height);
    if w == 0 || h == 0 || (w <= THUMB_MAX && h <= THUMB_MAX) {
        return Arc::new(pixels);
    }
    let scale = (THUMB_MAX as f32 / w.max(h) as f32).min(1.0);
    let nw = (w as f32 * scale).round().max(1.0) as u32;
    let nh = (h as f32 * scale).round().max(1.0) as u32;
    Arc::new(winc_preview::image::resize(&pixels, nw, nh))
}

/// 只在输入换行时延续 Markdown 列表。正文为空时移除标记，保留下一行。
pub(super) fn newline(field: &mut super::TextField) -> bool {
    let (start, end) = field.selection();
    let text = field.text();
    let line = text[..start].rsplit('\n').next().unwrap_or_default();
    let Some((prefix, body)) = list_item(line) else {
        return field.insert("\n");
    };
    let tail = text[end..].split('\n').next().unwrap_or_default();
    if start == end && body.trim().is_empty() && tail.trim().is_empty() {
        let range = start - line.len()..end + tail.len();
        field.set_caret(range.start, false);
        field.set_caret(range.end, true);
        return field.delete(crate::field::Unit::Char, false);
    }
    field.insert(&format!("\n{prefix}"))
}

fn list_item(line: &str) -> Option<(String, &str)> {
    let item = line.trim_start_matches([' ', '\t']);
    let indent = &line[..line.len() - item.len()];
    let (marker, rest) = item.split_once([' ', '\t'])?;
    let body = rest.trim_start_matches([' ', '\t']);
    if matches!(marker, "-" | "+" | "*") {
        if matches!(body.get(..3), Some("[ ]" | "[x]" | "[X]"))
            && let Some(task) = body[3..].strip_prefix([' ', '\t'])
        {
            return Some((format!("{indent}{marker} [ ] "), task));
        }
        return Some((format!("{indent}{marker} "), body));
    }
    let digits = marker.strip_suffix(['.', ')'])?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let next = digits.parse::<u64>().ok()?.checked_add(1)?;
    let punctuation = &marker[digits.len()..];
    Some((format!("{indent}{next}{punctuation} "), body))
}

/// 在光标前寻找 `@<query>` 片段，返回 `(start_byte, end_byte, query)`。
fn active_mention(text: &str, caret: usize) -> Option<(usize, usize, &str)> {
    let caret = caret.min(text.len());
    let before = text.get(..caret)?;
    let at = before.rfind(['@', '$'])?;
    if at > 0 {
        let prev = before[..at].chars().next_back()?;
        if !prev.is_whitespace() {
            return None;
        }
    }
    let query = &before[at + 1..];
    if query.chars().any(char::is_whitespace) {
        return None;
    }
    Some((at, caret, query))
}

/// 只读取本机技能目录名和子代理文件名，不解析或执行其中的指令。
pub(super) fn mention_names(
    agent: ChatAgent,
    cwd: Option<&Path>,
    session: Option<&Path>,
) -> Vec<String> {
    let Some(home) = std::env::home_dir() else {
        return vec![];
    };
    let mut dirs = Vec::new();
    match agent {
        ChatAgent::Claude => {
            let config = session
                .and_then(|p| p.ancestors().find(|a| a.ends_with("projects")))
                .and_then(Path::parent)
                .map(Path::to_owned)
                .unwrap_or_else(|| home.join(".claude"));
            dirs.push(config.join("agents"));
            if let Some(cwd) = cwd {
                dirs.push(cwd.join(".claude/agents"));
            }
        }
        ChatAgent::Codex => {
            let config = session
                .and_then(|p| p.ancestors().find(|a| a.ends_with("sessions")))
                .and_then(Path::parent)
                .map(Path::to_owned)
                .unwrap_or_else(|| home.join(".codex"));
            dirs.extend([config.join("skills"), home.join(".agents/skills")]);
            if let Some(cwd) = cwd {
                dirs.extend([cwd.join(".agents/skills"), cwd.join(".codex/skills")]);
            }
        }
        _ => return vec![],
    }
    let mut names = Vec::new();
    for dir in dirs {
        let Ok(entries) = winc_backend::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten().take(2048) {
            let path = entry.path();
            let name = if agent == ChatAgent::Claude {
                if path.extension().is_none_or(|e| e != "md") {
                    continue;
                }
                path.file_stem()
            } else {
                if !winc_backend::fs::is_file(path.join("SKILL.md")) {
                    continue;
                }
                path.file_name()
            };
            if let Some(s) = name.and_then(|n| n.to_str())
                && !s.starts_with('.')
                && s.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                names.push(s.to_owned());
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

fn agent_mentions(agent: ChatAgent, names: &[String], sigil: u8, query: &str) -> Vec<PopupItem> {
    let (prefix, q) = match (agent, sigil) {
        (ChatAgent::Claude, b'@') => ("@agent-", query.strip_prefix("agent-").unwrap_or(query)),
        (ChatAgent::Codex, b'$') => ("$", query),
        _ => return vec![],
    };
    let q = q.to_lowercase();
    names
        .iter()
        .filter(|s| s.to_lowercase().contains(&q))
        .map(|s| PopupItem {
            label: format!("{prefix}{s}"),
            insert: format!("{prefix}{s} "),
            detail: agent.label().to_owned(),
            is_file: false,
        })
        .collect()
}

/// 拼装发给终端的消息：图片和工作区外的文件写本机路径，工作区内的普通文件写 `@相对路径`，
/// 引用卡片以 Markdown `> ` blockquote 拼装在正文之前。
pub(super) fn format_outgoing_payload(
    text: &str,
    cites: &[ChatCite],
    attachments: &[ChatAttachment],
    cwd: Option<&Path>,
) -> String {
    let mut tokens: Vec<String> = Vec::with_capacity(attachments.len());
    for att in attachments {
        if !att.is_image
            && let Some(root) = cwd
            && let Ok(rel) = att.path.strip_prefix(root)
            && !rel.as_os_str().is_empty()
        {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if rel_str.chars().any(char::is_whitespace) {
                tokens.push(format!("@\"{rel_str}\""));
            } else {
                tokens.push(format!("@{rel_str}"));
            }
        } else {
            tokens.push(crate::app::terminal::editor::path_text(&att.path));
        }
    }
    let body = format_cites_and_body(cites, text);
    match (tokens.is_empty(), body.is_empty()) {
        (true, _) => body,
        (false, true) => tokens.join(" "),
        (false, false) => format!("{}\n{body}", tokens.join(" ")),
    }
}

/// 返回用户消息的简短预览，用于历史浮窗。
pub(crate) fn one_line_preview(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let chars: String = line.chars().take(72).collect();
    if line.chars().count() > 72 {
        format!("{chars}…")
    } else {
        chars
    }
}

/// 从 `ChatView` 收集最近发过的用户消息（最新在前，去重）。
pub(super) fn recent_prompts(view: &ChatView, limit: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let out_texts = view.outgoing.iter().rev().map(|o| o.text.as_str());
    let row_texts = view.rows.iter().rev().filter_map(|row| match &*row.item {
        ChatItem::User(text) => Some(text.as_str()),
        _ => None,
    });
    for raw in out_texts.chain(row_texts) {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('[') && trimmed.ends_with(']') {
            continue;
        }
        if seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

impl App {
    /// 把选中的、拖入的或粘贴的文件路径附加到指定聊天输入框。
    pub(crate) fn attach_chat_paths(&mut self, address: &str, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let mut to_decode = Vec::new();
        let mut hit_limit = false;
        {
            let view = self
                .agents
                .chat
                .views
                .entry(address.to_owned())
                .or_default();
            for path in paths {
                if view.attachments.iter().any(|a| a.path == path) {
                    continue;
                }
                if view.attachments.len() + view.saving_images >= MAX_ATTACHMENTS {
                    hit_limit = true;
                    break;
                }
                let name = path.file_name().map_or_else(
                    || path.to_string_lossy().into_owned(),
                    |n| n.to_string_lossy().into_owned(),
                );
                let is_image = winc_preview::image::is_image(&path);
                if is_image {
                    to_decode.push(path.clone());
                }
                view.attachments.push(ChatAttachment {
                    path,
                    name,
                    is_image,
                    thumb: None,
                });
            }
        }
        if hit_limit {
            self.notify(
                NoticeKind::Warning,
                t!("agents-chat-attachments-limit", count = MAX_ATTACHMENTS),
            );
        }
        for path in to_decode {
            self.spawn_chat_thumb(address.to_owned(), path);
        }
        self.request_redraw();
    }

    fn spawn_chat_thumb(&mut self, address: String, path: PathBuf) {
        match self.link.proxy.clone() {
            Some(proxy) => {
                winc_editor::background::spawn_blocking(move || {
                    if let Some(thumb) = decode_thumb(&path) {
                        let _ = proxy.send_event(UserEvent::ChatThumbReady(address, path, thumb));
                    }
                });
            }
            None => {
                if let Some(thumb) = decode_thumb(&path) {
                    self.chat_thumb_ready(&address, path, thumb);
                }
            }
        }
    }

    /// 后台解码好的附件缩略图到达。
    pub(crate) fn chat_thumb_ready(&mut self, address: &str, path: PathBuf, thumb: Arc<Pixels>) {
        if let Some(view) = self.agents.chat.views.get_mut(address)
            && let Some(att) = view.attachments.iter_mut().find(|a| a.path == path)
        {
            att.thumb = Some(thumb);
            self.request_redraw();
        }
    }

    /// 处理聊天输入框里的 `⌘V` 粘贴：有剪贴板文件或图片时附加为附件，返回是否已接管。
    pub(in crate::app) fn paste_chat_attachments(&mut self) -> bool {
        if self
            .shown_chat_view()
            .is_some_and(|v| v.picker.is_some() || v.find.is_some())
        {
            return false;
        }
        let Some((_, address)) = self.shown_chat() else {
            return false;
        };
        let files = self.clipboard.files();
        if !files.is_empty() {
            self.attach_chat_paths(&address, files);
            return true;
        }
        #[cfg(any(target_os = "macos", windows))]
        let has_image = self.clipboard.has_image();
        #[cfg(any(target_os = "macos", windows))]
        if !has_image {
            return false;
        }
        let Some(image) = self.clipboard.image() else {
            return false;
        };
        let Some(view) = self.agents.chat.views.get_mut(&address) else {
            return false;
        };
        if view.attachments.len() + view.saving_images >= MAX_ATTACHMENTS {
            self.notify(
                NoticeKind::Warning,
                t!("agents-chat-attachments-limit", count = MAX_ATTACHMENTS),
            );
            return true;
        }
        view.saving_images += 1;
        let token = view.composer_token.clone();
        self.request_redraw();
        let task = move || {
            let dir = crate::app::terminal::local_paste::paste_dir();
            let path =
                crate::app::terminal::local_paste::save(&dir, image).map_err(|e| e.to_string())?;
            let thumb = decode_thumb(&path);
            Ok((path, thumb))
        };
        match self.link.proxy.clone() {
            Some(proxy) => {
                winc_editor::background::spawn_blocking(move || {
                    let _ = proxy.send_event(UserEvent::ChatImageSaved(address, token, task()));
                });
            }
            None => {
                let result = task();
                self.chat_image_saved(&address, result);
            }
        }
        true
    }

    /// 粘贴到聊天输入框的图片已存为 PNG 文件。
    pub(crate) fn chat_image_saved(
        &mut self,
        address: &str,
        result: Result<(PathBuf, Option<Arc<Pixels>>), String>,
    ) {
        let Some(view) = self.agents.chat.views.get_mut(address) else {
            return;
        };
        view.saving_images = view.saving_images.saturating_sub(1);
        let (path, thumb) = match result {
            Ok(pair) => pair,
            Err(error) => {
                self.notify(
                    NoticeKind::Error,
                    t!("agents-chat-attach-failed", error = error),
                );
                return;
            }
        };
        let name = path.file_name().map_or_else(
            || "paste.png".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        view.attachments.push(ChatAttachment {
            path,
            name,
            is_image: true,
            thumb,
        });
        self.request_redraw();
    }

    /// 根据输入框当前内容和光标位置刷新 `/` 命令或 `@` 文件补全浮窗。
    pub(crate) fn refresh_chat_popup(&mut self) {
        if let Some(v) = self.shown_chat_view_mut()
            && let Some(f) = &mut v.find
        {
            f.hits.clear();
            v.update_find();
            return;
        }
        if self
            .shown_chat_view()
            .is_some_and(|v| v.active_cite_note.is_some() && v.picker.is_none())
        {
            return;
        }
        if let Some(p) = self.shown_chat_view_mut().and_then(|v| v.picker.as_mut()) {
            p.filter();
            return;
        }
        let Some((_, address)) = self.shown_chat() else {
            return;
        };
        let agent = self.chat_agent(&address).unwrap_or(ChatAgent::Claude);
        let (text, caret) = {
            let Some(view) = self.agents.chat.views.get(&address) else {
                return;
            };
            (view.field.text().to_owned(), view.field.caret())
        };
        if text.starts_with('/') && !text.chars().any(char::is_whitespace) {
            let query = text.to_ascii_lowercase();
            if query == "/" && !self.agents.chat.views[&address].popup.is_open() {
                self.load_chat_catalog(&address, true);
            }
            let items = self.slash_items(agent, &query);
            if let Some(view) = self.agents.chat.views.get_mut(&address) {
                if items.is_empty() {
                    view.popup.close();
                } else {
                    view.popup.kind = PopupKind::Slash;
                    view.popup.selected = 0;
                    view.popup.items = items;
                }
            }
            return;
        }
        if winc_agent::tree::is_local(&address)
            && let Some((start, end, query)) = active_mention(&text, caret)
        {
            let query = query.to_owned();
            let sigil = text.as_bytes()[start];
            let names = &self.agents.chat.views[&address].catalog.mentions;
            let mut items = agent_mentions(agent, names, sigil, &query);
            if sigil == b'@' {
                items.extend(self.mention_items(&query));
            } else if items.is_empty() {
                self.agents
                    .chat
                    .views
                    .get_mut(&address)
                    .unwrap()
                    .popup
                    .close();
                return;
            }
            if let Some(view) = self.agents.chat.views.get_mut(&address) {
                view.popup.kind = PopupKind::Mention { start, end };
                view.popup.selected = 0;
                view.popup.items = items;
            }
            return;
        }
        if let Some(view) = self.agents.chat.views.get_mut(&address) {
            view.popup.close();
        }
    }

    fn slash_items(&self, agent: ChatAgent, query: &str) -> Vec<PopupItem> {
        let q = query.trim_start_matches('/');
        let custom = self
            .shown_chat_view()
            .into_iter()
            .flat_map(|v| &v.catalog.commands)
            .filter(|(name, _)| !slash_names(agent).any(|n| n == name.as_str()))
            .map(|(name, detail)| (name.as_str(), detail.as_str()));
        let mut hits: Vec<_> = slash_names(agent)
            .map(|name| (name, description(name)))
            .chain(custom)
            .filter_map(|(name, desc)| {
                let lower = name.to_lowercase();
                let rank = if lower.starts_with(q) {
                    0
                } else if lower.contains(q) {
                    1
                } else if desc.to_lowercase().contains(q) {
                    2
                } else {
                    return None;
                };
                Some((
                    rank,
                    PopupItem {
                        label: format!("/{name}"),
                        detail: desc.to_owned(),
                        insert: format!("/{name} "),
                        is_file: false,
                    },
                ))
            })
            .collect();
        hits.sort_by_key(|(rank, _)| *rank);
        hits.into_iter().map(|(_, item)| item).collect()
    }

    fn mention_items(&mut self, query: &str) -> Vec<PopupItem> {
        self.prepare_index();
        let hits = self.overlays.picker.index.search(query);
        hits.into_iter()
            .take(MAX_POPUP_ITEMS)
            .filter_map(|idx| {
                let file = self.overlays.picker.index.file(idx)?;
                let rel = file.path.to_owned();
                let name = file.name.to_owned();
                let dir = rel
                    .rsplit_once('/')
                    .map_or_else(String::new, |(d, _)| d.to_owned());
                let insert = if rel.chars().any(char::is_whitespace) {
                    format!("@\"{rel}\" ")
                } else {
                    format!("@{rel} ")
                };
                Some(PopupItem {
                    label: name,
                    detail: dir,
                    insert,
                    is_file: true,
                })
            })
            .collect()
    }

    /// 接受补全或历史浮窗的第 `index` 项。
    pub(super) fn accept_chat_popup_item(&mut self, address: &str, index: usize) {
        let (kind, item) = {
            let Some(view) = self.agents.chat.views.get(address) else {
                return;
            };
            let Some(item) = view.popup.items.get(index).cloned() else {
                return;
            };
            (view.popup.kind.clone(), item)
        };
        match kind {
            PopupKind::Slash => {
                if let Some(view) = self.agents.chat.views.get_mut(address) {
                    view.popup.close();
                    view.field.select_all();
                    view.field.insert(&item.insert);
                }
            }
            PopupKind::Mention { start, end } => {
                if let Some(view) = self.agents.chat.views.get_mut(address) {
                    view.popup.close();
                    // 光标移动和异步恢复草稿都可能让上次补全的字节范围失效。
                    let current = active_mention(view.field.text(), view.field.caret());
                    if current.is_some_and(|(a, b, _)| (a, b) == (start, end)) {
                        let mut text = view.field.text().to_owned();
                        text.replace_range(start..end, &item.insert);
                        view.field.set_text(&text);
                        view.field.set_caret(start + item.insert.len(), false);
                    }
                }
            }
            PopupKind::None => {}
        }
        self.settle_focus();
        self.reset_blink();
        self.request_redraw();
    }

    /// 根据指定视图状态生成最多 3 条快捷建议（不调用外部云端模型）。
    pub(crate) fn chat_suggestions_for(
        &self,
        address: &str,
        view: &ChatView,
    ) -> Vec<ChatSuggestion> {
        if !view.suggestions_open || view.rows.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<ChatSuggestion> = Vec::new();
        let compact = self
            .chat_agent(address)
            .is_some_and(super::controls::compact_supported);
        let mut push = |label: &str, prompt: &str| {
            if !compact && prompt == "/compact" {
                return;
            }
            if out.len() < 3 && !out.iter().any(|s| s.prompt == prompt) {
                out.push(ChatSuggestion {
                    label: label.to_owned(),
                    prompt: prompt.to_owned(),
                });
            }
        };
        if matches!(view.rows.last().map(|r| &*r.item), Some(ChatItem::Error(_))) {
            let text = t!("agents-suggest-fix-error");
            push(text, text);
        }
        if let Some(ChatItem::Assistant(text)) = view.rows.last().map(|row| &*row.item) {
            for suggestion in super::media::reply_suggestions(text) {
                push(&suggestion.label, &suggestion.prompt);
            }
        }
        if view
            .meta
            .context_tokens
            .is_some_and(|n| n >= HIGH_CONTEXT_TOKENS)
        {
            push(t!("agents-suggest-compact"), "/compact");
        }
        if self.active_agent_changes_badge().is_some() {
            let review = t!("agents-suggest-review");
            push(review, review);
            let test = t!("agents-suggest-test");
            push(test, test);
        }
        let cont = t!("agents-suggest-continue");
        push(cont, cont);
        let summary = t!("agents-suggest-summary");
        push(summary, summary);
        push(t!("agents-suggest-compact"), "/compact");
        out
    }

    /// 根据当前会话状态生成最多 3 条快捷建议（不调用外部云端模型）。
    pub(crate) fn chat_suggestions(&self, address: &str) -> Vec<ChatSuggestion> {
        let Some(view) = self.agents.chat.views.get(address) else {
            return Vec::new();
        };
        self.chat_suggestions_for(address, view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_markers_continue_and_exit_at_the_caret() {
        let mut field = crate::field::TextField::multiline();
        for (input, expected) in [
            ("  9) 中文", "  9) 中文\n  10) "),
            ("* [x] 完成", "* [x] 完成\n* [ ] "),
            ("+ [ ] 任务", "+ [ ] 任务\n+ [ ] "),
            ("- 项目", "- 项目\n- "),
            ("1. a\n2. ", "1. a\n"),
            ("- [ ] ", ""),
            ("a. 文本", "a. 文本\n"),
        ] {
            field.set_text(input);
            field.set_caret(input.len(), false);
            assert!(newline(&mut field));
            assert_eq!(field.text(), expected);
            assert_eq!(field.caret(), expected.len());
        }
        field.set_text("3. 甲丙乙");
        field.set_caret("3. 甲".len(), false);
        field.set_caret("3. 甲丙".len(), true);
        assert!(newline(&mut field));
        assert_eq!(field.text(), "3. 甲\n4. 乙");
        assert_eq!(field.caret(), "3. 甲\n4. ".len());
    }

    #[test]
    fn mentions_preserve_prefix_and_are_agent_specific() {
        let names = vec!["review".to_owned()];
        let text = "看看 $rev";
        let (start, _, q) = active_mention(text, text.len()).unwrap();
        assert_eq!(&text[..start], "看看 ");
        assert_eq!(
            agent_mentions(ChatAgent::Codex, &names, b'$', q)[0].insert,
            "$review "
        );
        assert_eq!(
            agent_mentions(ChatAgent::Claude, &names, b'@', "agent-re")[0].insert,
            "@agent-review "
        );
        assert!(agent_mentions(ChatAgent::Pi, &names, b'$', q).is_empty());
    }
}
