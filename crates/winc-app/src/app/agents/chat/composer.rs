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
    /// `🕒` 历史消息选择。
    History,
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
    /// 在命令浮窗里按 `Enter` 时是否直接发送（带参数的命令如 `/model ` 为 `false`）。
    pub(crate) auto_submit: bool,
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

/// 一条斜杠命令定义。
struct SlashSpec {
    command: &'static str,
    desc: &'static str,
    auto_submit: bool,
}

fn slash_specs(agent: ChatAgent) -> Vec<SlashSpec> {
    let mut specs = Vec::new();
    let mut push = |command, desc, auto_submit| {
        specs.push(SlashSpec {
            command,
            desc,
            auto_submit,
        });
    };
    push("/compact", t!("agents-cmd-compact"), true);
    match agent {
        ChatAgent::Codex | ChatAgent::Pi | ChatAgent::Omp | ChatAgent::OpenCode => {
            push("/new", t!("agents-cmd-new"), true);
        }
        _ => {
            push("/clear", t!("agents-cmd-clear"), true);
        }
    }
    push("/model ", t!("agents-cmd-model"), false);
    match agent {
        ChatAgent::Pi | ChatAgent::Omp => push("/thinking ", t!("agents-cmd-thinking"), false),
        ChatAgent::Codex => push("/model --reasoning=", t!("agents-cmd-effort"), false),
        ChatAgent::Claude | ChatAgent::Antigravity => {
            push("/effort ", t!("agents-cmd-effort"), false);
        }
        _ => {}
    }
    match agent {
        ChatAgent::Claude => {
            push("/plan", t!("agents-cmd-plan"), true);
            push("/review", t!("agents-cmd-review"), true);
            push("/cost", t!("agents-cmd-cost"), true);
            push("/status", t!("agents-cmd-status"), true);
        }
        ChatAgent::Codex => {
            push("/permissions", t!("agents-cmd-approvals"), true);
            push("/resume", t!("agents-cmd-resume"), true);
            push("/fork", t!("agents-cmd-fork"), true);
            push("/diff", t!("agents-cmd-diff"), true);
            push("/skills", t!("agents-cmd-skills"), true);
            push("/review", t!("agents-cmd-review"), true);
            push("/status", t!("agents-cmd-status"), true);
        }
        ChatAgent::Antigravity => {
            push("/goal ", t!("agents-cmd-goal"), false);
            push("/plan", t!("agents-cmd-plan"), true);
            push("/grill-me ", t!("agents-cmd-grill"), false);
            push("/schedule ", t!("agents-cmd-schedule"), false);
            push("/teamwork ", t!("agents-cmd-teamwork"), false);
            push("/boost ", t!("agents-cmd-boost"), false);
            push("/learn", t!("agents-cmd-learn"), true);
        }
        _ => {}
    }
    if agent != ChatAgent::Codex {
        push("/help", t!("agents-cmd-help"), true);
    }
    specs
}

pub(super) fn codex_terminal_command(command: &str) -> bool {
    matches!(
        command,
        "/model"
            | "/permissions"
            | "/resume"
            | "/fork"
            | "/diff"
            | "/skills"
            | "/review"
            | "/status"
    )
}

pub(super) fn codex_commands() -> Vec<super::picker::Entry> {
    use super::picker::{Action, Entry, Kind};
    slash_specs(ChatAgent::Codex)
        .into_iter()
        .map(|spec| {
            let command = spec.command.trim();
            let action = match command {
                "/model" => Action::Menu(Kind::Model),
                "/model --reasoning=" => Action::Menu(Kind::Effort),
                cmd if codex_terminal_command(cmd) => Action::Terminal(command),
                _ => Action::Command(command.to_owned()),
            };
            Entry {
                title: command.to_owned(),
                id: String::new(),
                detail: spec.desc.to_owned(),
                checked: false,
                action,
            }
        })
        .collect()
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

/// 在光标前寻找 `@<query>` 片段，返回 `(start_byte, end_byte, query)`。
fn active_mention(text: &str, caret: usize) -> Option<(usize, usize, &str)> {
    let caret = caret.min(text.len());
    let before = text.get(..caret)?;
    let at = before.rfind('@')?;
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
pub(super) fn one_line_preview(text: &str) -> String {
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
        if self.shown_chat_view().is_some_and(|v| v.picker.is_some()) {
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
                    let _ = proxy.send_event(UserEvent::ChatImageSaved(address, task()));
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
            let items = self.slash_items(agent, &query);
            if let Some(view) = self.agents.chat.views.get_mut(&address) {
                if items.is_empty() {
                    view.popup.close();
                } else {
                    view.popup.kind = PopupKind::Slash;
                    view.popup.selected = view.popup.selected.min(items.len() - 1);
                    view.popup.items = items;
                }
            }
            return;
        }
        if let Some((start, end, query)) = active_mention(&text, caret) {
            let query = query.to_owned();
            let items = self.mention_items(&query);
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
        slash_specs(agent)
            .into_iter()
            .filter(|spec| {
                query.is_empty()
                    || query == "/"
                    || spec.command.to_ascii_lowercase().contains(query)
                    || spec
                        .desc
                        .to_ascii_lowercase()
                        .contains(query.trim_start_matches('/'))
            })
            .take(MAX_POPUP_ITEMS)
            .map(|spec| PopupItem {
                label: spec.command.trim_end().to_owned(),
                detail: spec.desc.to_owned(),
                insert: spec.command.to_owned(),
                auto_submit: spec.auto_submit,
                is_file: false,
            })
            .collect()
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
                    auto_submit: false,
                    is_file: true,
                })
            })
            .collect()
    }

    /// 点击 `◎` 打开/关闭 `/` 命令浮窗。
    pub(super) fn toggle_chat_commands_popup(&mut self, address: &str) {
        let agent = self.chat_agent(address).unwrap_or(ChatAgent::Claude);
        let open_now = self
            .agents
            .chat
            .views
            .get(address)
            .is_some_and(|v| v.popup.kind == PopupKind::Slash);
        if open_now {
            if let Some(view) = self.agents.chat.views.get_mut(address) {
                view.popup.close();
            }
            return;
        }
        let items = self.slash_items(agent, "");
        let view = self
            .agents
            .chat
            .views
            .entry(address.to_owned())
            .or_default();
        view.popup.kind = PopupKind::Slash;
        view.popup.selected = 0;
        view.popup.items = items;
    }

    /// 点击 `🕒` 打开/关闭历史消息浮窗。
    pub(super) fn toggle_chat_history_popup(&mut self, address: &str) {
        let view = self
            .agents
            .chat
            .views
            .entry(address.to_owned())
            .or_default();
        if view.popup.kind == PopupKind::History {
            view.popup.close();
            return;
        }
        let items: Vec<PopupItem> = recent_prompts(view, MAX_POPUP_ITEMS)
            .into_iter()
            .map(|prompt| PopupItem {
                label: one_line_preview(&prompt),
                detail: String::new(),
                insert: prompt,
                auto_submit: false,
                is_file: false,
            })
            .collect();
        if items.is_empty() {
            view.note = Some(t!("agents-chat-history-empty").to_owned());
            view.popup.close();
            return;
        }
        view.popup.kind = PopupKind::History;
        view.popup.selected = 0;
        view.popup.items = items;
    }

    /// 接受补全或历史浮窗的第 `index` 项。
    pub(super) fn accept_chat_popup_item(
        &mut self,
        address: &str,
        index: usize,
        allow_submit: bool,
    ) {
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
                let submit = allow_submit && item.auto_submit;
                let terminal = self.chat_agent(address) == Some(ChatAgent::Codex)
                    && codex_terminal_command(&item.insert);
                let sent = submit
                    && if terminal {
                        self.open_codex_command(address, &item.insert)
                    } else {
                        self.send_chat_command(address, &item.insert)
                    };
                if let Some(view) = self.agents.chat.views.get_mut(address) {
                    view.popup.close();
                    if !submit {
                        view.field.set_text(&item.insert);
                        view.field.set_caret(item.insert.len(), false);
                    } else if sent && view.field.text().trim_start().starts_with('/') {
                        view.field.set_text("");
                    }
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
            PopupKind::History => {
                if let Some(view) = self.agents.chat.views.get_mut(address) {
                    view.field.set_text(&item.insert);
                    view.field.set_caret(item.insert.len(), false);
                    view.popup.close();
                }
            }
            PopupKind::None => {}
        }
        self.settle_focus();
        self.reset_blink();
        self.request_redraw();
    }

    /// 根据指定视图状态生成最多 3 条快捷建议（不调用外部云端模型）。
    pub(crate) fn chat_suggestions_for(&self, view: &ChatView) -> Vec<ChatSuggestion> {
        if !view.suggestions_open || view.rows.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<ChatSuggestion> = Vec::new();
        let mut push = |label: &str, prompt: &str| {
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
        self.chat_suggestions_for(view)
    }
}
