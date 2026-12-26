//! 会话的聊天视图：读取 agent 自己的会话文件，把同一个终端显示成对话，并把消息发回终端。
//!
//! agent 一直在 `hc` 的终端里运行，这里只换一种显示方式，切换不影响它。只支持本机的会话，支持的
//! agent 见 [`ChatAgent`]。读取和解析在后台线程进行，见 [`winc_agent::transcript`]。

pub(crate) mod composer;
pub(crate) mod controls;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use cpui_render::Rect;
use winc_agent::transcript::{
    ChatAgent, ChatItem, Found, Front, Places, ToolState, Transcript, TranscriptMeta,
};
use winc_agent::{RequestId, RpcRequest, State, Terminal};
use winc_editor::DocumentId;
use winc_i18n::t;
use winc_preview::markdown::Markdown;
use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use self::composer::{ChatAttachment, ChatPopup, format_outgoing_payload};
use crate::app::input::context_menu::MenuTarget;
use crate::app::{App, Focus, UserEvent};
use crate::field::TextField;

/// agent 运行时，或刚发出消息时，检查会话文件的间隔。
const POLL_BUSY: Duration = Duration::from_millis(600);
/// agent 空闲时检查会话文件的间隔。
const POLL_IDLE: Duration = Duration::from_secs(2);
/// 最多显示的项数，更早的不显示。
const MAX_ROWS: usize = 600;
/// 消息送达后仍没有出现在会话文件里时，最多再显示多久。
const SENT_KEEP: Duration = Duration::from_secs(30);
/// 隔多久重新确定一次会话：`/new`、`/resume` 之后会换。
const LOCATE: Duration = Duration::from_secs(3);
/// 复制之后对勾显示多久。
const COPIED_KEEP: Duration = Duration::from_millis(1500);

/// 对话中的一行。
#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub(crate) item: Arc<ChatItem>,
    /// 解析好的回复；其他项为 `None`。
    pub(crate) doc: Option<Arc<Markdown>>,
}

/// 聊天视图中的按钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ChatPart {
    /// 复制第几行的回复。
    Copy(usize),
    /// 复制第几行回复中的第几个代码块。
    CopyCode(usize, usize),
    /// 展开或收起一组工具调用、一条很长的消息。
    Fold(usize),
    /// 发送。
    Send,
    /// 停止 agent 当前的工作。
    Stop,
    /// 回到最新的内容。
    Latest,
    /// 展开或收起输入框高度。
    Expand,
    /// 打开文件选择器附加图片或文件。
    Attach,
    /// 移除第几个待发送附件。
    RemoveAttachment(usize),
    /// 翻到附件条指定位置。
    ShowAttachment(usize),
    /// 打开或关闭 `/` 命令浮窗。
    Commands,
    /// 打开或关闭历史消息浮窗。
    History,
    /// 打开模型菜单。
    ModelMenu,
    /// 打开思考强度菜单。
    EffortMenu,
    /// 打开授权模式菜单。
    PermissionMenu,
    /// 打开上下文用量菜单。
    ContextMenu,
    /// 显示或隐藏快捷建议胶囊。
    QuickActions,
    /// 点击第几个快捷建议胶囊。
    Suggestion(usize),
    /// 点击浮窗里的第几项。
    PopupItem(usize),
}

/// 列表中的一块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Block {
    /// 一条消息或说明。
    Row(usize),
    /// 连续的工具调用。
    Tools {
        range: Range<usize>,
        /// 展开状态的键：前一条消息的地址，工具调用增加或完成时不变。
        key: usize,
    },
}

/// 把各行分块，连续的工具调用合成一块。
pub(crate) fn blocks(rows: &[Row]) -> Vec<Block> {
    let mut out = Vec::new();
    let mut key = 0;
    for (index, row) in rows.iter().enumerate() {
        if matches!(&*row.item, ChatItem::Tool { .. }) {
            if let Some(Block::Tools { range, .. }) = out.last_mut() {
                range.end = index + 1;
            } else {
                out.push(Block::Tools {
                    range: index..index + 1,
                    // 与消息本身的展开状态区分开；地址总是偶数。
                    key: key + 1,
                });
            }
        } else {
            key = Arc::as_ptr(&row.item) as usize;
            out.push(Block::Row(index));
        }
    }
    out
}

/// 第 `at` 块是不是一轮中最后的回复；`working` 为真时最后一轮还没有结束。
pub(crate) fn last_of_turn(rows: &[Row], blocks: &[Block], at: usize, working: bool) -> bool {
    match blocks.get(at + 1) {
        None => !working,
        Some(Block::Row(next)) => !matches!(
            &*rows[*next].item,
            ChatItem::Assistant(_) | ChatItem::Thinking(_)
        ),
        Some(Block::Tools { .. }) => false,
    }
}

/// 工具的种类，决定显示的说法和图标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolKind {
    Read,
    Edit,
    Run,
    Search,
    Web,
    Agent,
    Plan,
    Other,
}

impl ToolKind {
    /// 摘要中先后列出的顺序。
    const ALL: [Self; 8] = [
        Self::Read,
        Self::Search,
        Self::Edit,
        Self::Run,
        Self::Web,
        Self::Agent,
        Self::Plan,
        Self::Other,
    ];

    pub(crate) fn of(name: &str) -> Self {
        match name {
            "Read" | "NotebookRead" => Self::Read,
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => Self::Edit,
            "Bash" | "BashOutput" | "KillShell" | "PowerShell" => Self::Run,
            "Grep" | "Glob" | "LS" | "ToolSearch" => Self::Search,
            "WebFetch" | "WebSearch" => Self::Web,
            "Task" | "Agent" => Self::Agent,
            "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskList" | "ExitPlanMode" => Self::Plan,
            _ => Self::Other,
        }
    }

    fn count(self, count: usize) -> String {
        match self {
            Self::Read => t!("agents-tools-read", count = count),
            Self::Edit => t!("agents-tools-edit", count = count),
            Self::Run => t!("agents-tools-run", count = count),
            Self::Search => t!("agents-tools-search", count = count),
            Self::Web => t!("agents-tools-web", count = count),
            Self::Agent => t!("agents-tools-agent", count = count),
            Self::Plan => t!("agents-tools-plan", count = count),
            Self::Other => t!("agents-tools-other", count = count),
        }
    }
}

/// 一条从输入框发出、还没出现在会话文件里的消息。
#[derive(Debug)]
pub(crate) struct Outgoing {
    /// 气泡中显示的用户原文。
    pub(crate) text: String,
    /// 随消息发出的附件文件名。
    pub(crate) attachment_names: Vec<String>,
    /// 实际发给终端的文字（含附件路径）。
    payload: String,
    /// 原附件列表，发送失败时放回输入框。
    attachments: Vec<ChatAttachment>,
    /// 会话文件里相同文字的消息超过这个数时，说明 agent 已经读到它。
    seen: usize,
    /// 会话文件里全部用户消息超过这个数时，说明带附件的消息已被记录。
    seen_users: usize,
    stage: Stage,
}

impl Outgoing {
    /// 气泡下方的说明。
    pub(crate) fn caption(&self, name: &str) -> String {
        match self.stage {
            Stage::Waiting => t!("agents-chat-queued").to_owned(),
            Stage::Sending(_) => t!("agents-chat-sending").to_owned(),
            Stage::Sent(_) => t!("agents-chat-sent", name = name),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// 前面还有没发完的消息。
    Waiting,
    Sending(RequestId),
    Sent(Instant),
}

/// 对话的读取情况。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Phase {
    /// 还没有读完第一次。
    #[default]
    Loading,
    /// 已读到会话文件。
    Ready,
    /// 找不到前台进程对应的会话。
    NoSession,
    /// agent 在运行，但还没有对话内容（一条消息都没发过）。
    Empty,
    /// 同一目录里有几个同类的 agent，分不清哪个会话是这个终端的。
    Unsure,
}

/// 一个 agent 的聊天视图。
pub(crate) struct ChatView {
    pub(crate) phase: Phase,
    pub(crate) rows: Vec<Row>,
    /// 更早的内容没有显示。
    pub(crate) truncated: bool,
    /// 仅向上次成功定位的前台进程发送，终端重启后地址可能不变。
    target: Option<ChatProcess>,
    session_id: Option<String>,
    /// 会话中读出的模型、思考强度、授权模式和上下文用量。
    pub(crate) meta: TranscriptMeta,
    pub(crate) field: TextField,
    /// 是否将输入框展开到更高高度。
    pub(crate) expanded: bool,
    /// 待发送的图片/文件附件。
    pub(crate) attachments: Vec<ChatAttachment>,
    /// 尚未写完的剪贴板图片。保存完成之前不能提交这一条草稿。
    pub(crate) saving_images: usize,
    /// 附件条当前从第几个文件开始显示。
    pub(crate) attachment_start: usize,
    /// 输入框上方的补全或历史浮窗。
    pub(crate) popup: ChatPopup,
    /// 是否在输入框上方显示快捷建议胶囊。
    pub(crate) suggestions_open: bool,
    /// 上一帧输入框卡片的位置（用于菜单定位和拖放高亮）。
    pub(crate) composer_rect: Rect,
    pub(crate) outgoing: Vec<Outgoing>,
    /// 输入框上方的提示：发送失败的原因等。
    pub(crate) note: Option<String>,
    pub(crate) scroll: f32,
    /// 是否停在最新的内容上：有新内容时跟着滚动。
    pub(crate) stick: bool,
    /// 上一帧的消息区和内容总高度。
    pub(crate) list: Rect,
    pub(crate) content_h: f32,
    /// 各项排好的版，键为 `Row::item` 的地址。
    pub(crate) layouts: HashMap<usize, crate::view::CachedMdLayout>,
    /// 展开了的工具调用组和长消息，键见 [`Block`]。
    pub(crate) open: HashSet<usize>,
    /// 刚点过的复制按钮和时刻。
    copied: Option<(ChatPart, Instant)>,
    /// 正在读取的会话文件；后台读取期间为 `None`。
    source: Option<Source>,
}

impl Default for ChatView {
    fn default() -> Self {
        Self {
            phase: Phase::Loading,
            rows: Vec::new(),
            truncated: false,
            target: None,
            session_id: None,
            meta: TranscriptMeta::default(),
            field: TextField::multiline(),
            expanded: false,
            attachments: Vec::new(),
            saving_images: 0,
            attachment_start: 0,
            popup: ChatPopup::default(),
            suggestions_open: true,
            composer_rect: Rect::default(),
            outgoing: Vec::new(),
            note: None,
            scroll: 0.0,
            stick: true,
            list: Rect::default(),
            content_h: 0.0,
            layouts: HashMap::new(),
            open: HashSet::new(),
            copied: None,
            source: None,
        }
    }
}

impl ChatView {
    pub(crate) fn attached(&self) -> bool {
        self.target.is_some()
    }

    /// 第 `index` 行的工具名、参数和进展；不是工具调用时为 `None`。
    pub(crate) fn tool(&self, index: usize) -> Option<(&str, &str, ToolState)> {
        match &*self.rows.get(index)?.item {
            ChatItem::Tool {
                name,
                detail,
                state,
            } => Some((name, detail, *state)),
            _ => None,
        }
    }

    /// 最近一轮里有还没结束的工具调用。
    fn tool_pending(&self) -> bool {
        (self.rows.iter().rev())
            .take_while(|row| !matches!(&*row.item, ChatItem::User(_) | ChatItem::Interrupted))
            .any(|row| {
                matches!(
                    &*row.item,
                    ChatItem::Tool {
                        state: ToolState::Running,
                        ..
                    }
                )
            })
    }

    /// `block` 中正在运行的最后一个工具调用。
    pub(crate) fn running_tool(&self, block: &Block) -> Option<usize> {
        let Block::Tools { range, .. } = block else {
            return None;
        };
        (range.clone().rev()).find(|&i| self.tool(i).is_some_and(|t| t.2 == ToolState::Running))
    }

    /// 一组工具调用的摘要，例如「读取 3 个文件 · 运行 2 条命令」。
    pub(crate) fn tools_summary(&self, range: Range<usize>) -> String {
        let kinds: Vec<ToolKind> = (range.filter_map(|i| self.tool(i)))
            .map(|(name, ..)| ToolKind::of(name))
            .collect();
        let parts: Vec<String> = (ToolKind::ALL.into_iter())
            .map(|kind| (kind, kinds.iter().filter(|&&k| k == kind).count()))
            .filter(|&(_, count)| count > 0)
            .map(|(kind, count)| kind.count(count))
            .collect();
        parts.join(" · ")
    }

    /// 是否刚点过复制按钮 `part`。
    pub(crate) fn copied(&self, part: ChatPart) -> bool {
        self.copied.is_some_and(|(at, _)| at == part)
    }

    fn copy_text(&self, part: ChatPart) -> Option<String> {
        let (ChatPart::Copy(index) | ChatPart::CopyCode(index, _)) = part else {
            return None;
        };
        let item = &self.rows.get(index)?.item;
        match (part, &**item) {
            (ChatPart::Copy(_), ChatItem::Assistant(text)) => Some(text.clone()),
            (ChatPart::CopyCode(_, block), _) => {
                let layout = self.layouts.get(&(Arc::as_ptr(item) as usize))?;
                layout.codes.get(block).map(|(_, code)| code.clone())
            }
            _ => None,
        }
    }

    /// 会话文件里文字为 `text` 的用户消息数。
    fn count(&self, text: &str) -> usize {
        (self.rows.iter())
            .filter(|row| matches!(&*row.item, ChatItem::User(t) if t == text))
            .count()
    }

    /// 会话文件里的用户消息总数。
    fn user_count(&self) -> usize {
        (self.rows.iter())
            .filter(|row| matches!(&*row.item, ChatItem::User(_)))
            .count()
    }

    fn max_scroll(&self) -> f32 {
        (self.content_h - self.list.h).max(0.0)
    }

    /// 滚动到 `y`；到底时重新跟随最新内容。
    pub(crate) fn scroll_to(&mut self, y: f32) {
        let max = self.max_scroll();
        self.scroll = y.clamp(0.0, max);
        self.stick = self.scroll >= max - 1.0;
    }

    /// 去掉已经出现在会话文件里的消息，以及送达很久却没有出现的消息。
    fn settle_outgoing(&mut self, now: Instant, working: bool) {
        let mut outgoing = std::mem::take(&mut self.outgoing);
        outgoing.retain(|out| match out.stage {
            Stage::Sent(at) => {
                let pending = if out.attachment_names.is_empty() {
                    self.count(&out.text) <= out.seen
                } else {
                    self.user_count() <= out.seen_users
                };
                pending && (working || now.duration_since(at) < SENT_KEEP)
            }
            _ => true,
        });
        self.outgoing = outgoing;
    }

    /// 没发出的文字和附件放回输入框。
    /// 会话变更时只收回排队中的消息，正在发送的仍等待原请求的应答。
    fn restore_unsent(&mut self, include_sending: bool) {
        let (kept, unsent): (Vec<_>, Vec<_>) = std::mem::take(&mut self.outgoing)
            .into_iter()
            .partition(|out| match out.stage {
                Stage::Sent(_) => true,
                Stage::Sending(_) => !include_sending,
                Stage::Waiting => false,
            });
        self.outgoing = kept;
        if unsent.is_empty() {
            return;
        }
        let mut parts = Vec::new();
        for out in unsent {
            if !out.text.is_empty() {
                parts.push(out.text);
            }
            for att in out.attachments {
                if !self
                    .attachments
                    .iter()
                    .any(|existing| existing.path == att.path)
                {
                    self.attachments.push(att);
                }
            }
        }
        if !self.field.text().trim().is_empty() {
            parts.push(self.field.text().to_owned());
        }
        // 旧补全范围对应的是恢复前的 UTF-8 字节位置。
        self.popup.close();
        self.attachment_start = 0;
        self.field.set_text(&parts.join("\n"));
        self.field.set_caret(self.field.text().len(), false);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ChatProcess {
    agent: ChatAgent,
    created_ms: u64,
    pid: Option<u32>,
}

impl ChatProcess {
    fn of(term: &Terminal) -> Option<Self> {
        Some(Self {
            agent: supported(term)?,
            created_ms: term.created_ms,
            pid: term.foreground.as_ref().and_then(|fg| fg.pid),
        })
    }
}

/// 后台读取的状态，读取时整个交给后台线程，读完随结果送回。
struct Source {
    /// 确定会话时的前台进程和时刻。
    process: ChatProcess,
    title: String,
    located: Instant,
    transcript: Transcript,
    rows: Vec<Row>,
}

/// 一次后台读取的结果。
struct Loaded {
    address: String,
    source: Option<Source>,
    phase: Phase,
    process: ChatProcess,
    attached: bool,
    meta: TranscriptMeta,
    /// 内容有变化时为新的各行。
    rows: Option<Vec<Row>>,
}

/// 每个窗口的聊天视图状态。
#[derive(Default)]
pub(crate) struct ChatState {
    /// 切到聊天视图的 agent。
    on: HashSet<String>,
    pub(crate) views: HashMap<String, ChatView>,
    /// 已发出的斜杠命令或按键请求，用于把 RPC 失败原因写回对应会话的提示栏。
    pending_actions: HashMap<RequestId, String>,
    job: Option<Receiver<Loaded>>,
    next: Option<Instant>,
}

/// 在后台读取一次：先确定终端里的 agent 在哪个会话，再读新增的内容。
fn load(
    address: String,
    source: Option<Source>,
    process: ChatProcess,
    front: &Front,
    places: &Places,
) -> Loaded {
    // Claude 的会话一查便知；其余的要查进程，隔几秒查一次，期间沿用上次的结果。
    let agent = process.agent;
    let source = source.filter(|s| s.process == process);
    let recent = source.as_ref().filter(|s| {
        agent != ChatAgent::Claude
            && (agent != ChatAgent::OpenCode || s.title == front.title)
            && s.located.elapsed() < LOCATE
    });
    let found = match recent {
        Some(source) => Found::Session(source.transcript.session().clone()),
        None => places.locate(agent, front),
    };
    let located = recent.map_or_else(Instant::now, |s| s.located);
    let attached = matches!(found, Found::Session(_) | Found::Fresh);
    let empty = |phase| Loaded {
        address: address.clone(),
        source: None,
        process,
        phase,
        attached,
        meta: TranscriptMeta::default(),
        rows: Some(Vec::new()),
    };
    let source = match found {
        // 前台暂时是别的程序时继续显示原来的对话。
        Found::Gone => source,
        Found::Fresh => return empty(Phase::Empty),
        Found::Unsure => return empty(Phase::Unsure),
        Found::Session(session) => match source {
            Some(source) if *source.transcript.session() == session => Some(Source {
                located,
                title: front.title.clone(),
                ..source
            }),
            _ => Some(Source {
                process,
                title: front.title.clone(),
                located,
                transcript: Transcript::new(session),
                rows: Vec::new(),
            }),
        },
    };
    let Some(mut source) = source else {
        return empty(Phase::NoSession);
    };
    let fresh = source.rows.is_empty();
    let changed = source.transcript.poll().unwrap_or(false);
    let rows = (changed || fresh).then(|| {
        let items = source.transcript.items();
        let shown = &items[items.len().saturating_sub(MAX_ROWS)..];
        let mut old: HashMap<*const ChatItem, Row> = (source.rows.drain(..))
            .map(|row| (Arc::as_ptr(&row.item), row))
            .collect();
        source.rows = (shown.iter())
            .map(|item| {
                old.remove(&Arc::as_ptr(item)).unwrap_or_else(|| Row {
                    item: Arc::clone(item),
                    doc: match &**item {
                        ChatItem::Assistant(text) => {
                            Some(Arc::new(winc_preview::markdown::parse(text)))
                        }
                        _ => None,
                    },
                })
            })
            .collect();
        source.rows.clone()
    });
    let meta = source.transcript.meta().clone();
    Loaded {
        address,
        source: Some(source),
        process,
        phase: Phase::Ready,
        attached,
        meta,
        rows,
    }
}

/// 该终端能显示成对话时返回其中的 agent：只限本机上还在运行的。
fn supported(term: &Terminal) -> Option<ChatAgent> {
    (term.live && winc_agent::tree::is_local(&term.address))
        .then(|| winc_agent::describe::chat_agent(term))
        .flatten()
}

impl App {
    /// agent `address` 能否切到聊天视图。
    pub(crate) fn chat_supported(&self, address: &str) -> bool {
        self.chat_agent(address).is_some()
    }

    /// `address` 中能显示成对话的 agent。
    pub(crate) fn chat_agent(&self, address: &str) -> Option<ChatAgent> {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        hub.registry().get(address).and_then(supported)
    }

    /// `address` 中 agent 的名称，用于界面文字。
    pub(crate) fn chat_agent_label(&self, address: &str) -> &'static str {
        self.chat_agent(address).map_or("agent", ChatAgent::label)
    }

    /// 文档 `id` 正显示成聊天视图时返回它的 agent 地址。
    pub(crate) fn chat_address(&self, id: DocumentId) -> Option<String> {
        if self.agents.chat.on.is_empty() || !self.agents_enabled() {
            return None;
        }
        let address = self.agent_address_for_doc(id)?;
        (self.agents.chat.on.contains(address) && self.chat_supported(address))
            .then(|| address.to_owned())
    }

    /// 各窗格中显示着的聊天视图：文档和 agent 地址。会话标签只有一个，最多有一个聊天视图。
    pub(crate) fn shown_chat(&self) -> Option<(DocumentId, String)> {
        let front = self.editor.active().map(|doc| doc.id);
        let others = self
            .editor
            .panes
            .others
            .iter()
            .filter_map(|pane| pane.active);
        (front.into_iter().chain(others)).find_map(|id| Some((id, self.chat_address(id)?)))
    }

    /// 聊天视图所在的区域；没有显示时为 `None`。
    fn chat_area(&self) -> Option<Rect> {
        let (id, _) = self.shown_chat()?;
        let front = self.editor.active().is_some_and(|doc| doc.id == id);
        if front {
            return Some(self.layout.editor);
        }
        self.editor_terminal_pane(id).map(|pane| pane.editor)
    }

    /// 鼠标是否在聊天视图上，上面没有浮层。
    pub(in crate::app) fn over_chat(&self, x: f32, y: f32) -> bool {
        self.chat_area().is_some_and(|area| area.contains(x, y)) && !self.overlay_covers(x, y)
    }

    /// 显示着的聊天视图的内容。
    pub(crate) fn shown_chat_view(&self) -> Option<&ChatView> {
        let (_, address) = self.shown_chat()?;
        self.agents.chat.views.get(&address)
    }

    pub(in crate::app) fn shown_chat_view_mut(&mut self) -> Option<&mut ChatView> {
        let (_, address) = self.shown_chat()?;
        self.agents.chat.views.get_mut(&address)
    }

    /// 把 agent `address` 切到聊天视图（`chat` 为 `true`）或终端，并把焦点交给它。
    pub(crate) fn set_agent_chat(&mut self, address: &str, chat: bool) {
        if chat {
            if !self.chat_supported(address) {
                return;
            }
            self.agents.chat.on.insert(address.to_owned());
            let view = self
                .agents
                .chat
                .views
                .entry(address.to_owned())
                .or_default();
            view.stick = true;
            self.agents.chat.next = None;
        } else {
            self.agents.chat.on.remove(address);
        }
        if let Some(id) = self.find_agent_document(address) {
            self.focus_editor_terminal_document(id);
        }
        self.settle_focus();
        self.reset_blink();
        self.request_redraw();
    }

    /// 当前会话在对话和终端之间切换；当前标签不是会话时作用于打开着的会话。
    pub(crate) fn toggle_agent_chat(&mut self) {
        let front = self.editor.active().map(|doc| doc.id);
        let address = (front.and_then(|id| self.session_address(id)))
            .or_else(|| self.session_address(self.session_doc()?));
        if let Some(address) = address {
            let on = self.agents.chat.on.contains(&address);
            self.set_agent_chat(&address, !on);
        }
    }

    /// 核对焦点：当前标签显示成对话时，终端的焦点归聊天输入框；不再显示时还回去。
    pub(in crate::app) fn settle_chat_focus(&mut self) {
        let front = self.editor.active().map(|doc| doc.id);
        match self.focus {
            Focus::Terminal => {
                if let Some(id) = front
                    && self.terminal.editor_document() == Some(id)
                    && self.chat_address(id).is_some()
                {
                    self.focus = Focus::AgentChat;
                }
            }
            Focus::AgentChat if front.is_none_or(|id| self.chat_address(id).is_none()) => {
                let terminal = self.editor.active().is_some_and(|doc| doc.terminal);
                self.focus = if terminal {
                    Focus::Terminal
                } else {
                    Focus::Editor
                };
            }
            _ => {}
        }
    }

    /// 定时读取显示着的对话，返回下一次要醒来的时刻。
    pub(crate) fn agent_chat_tick(&mut self, now: Instant) -> Option<Instant> {
        let mut copied = None;
        if let Some(view) = self.shown_chat_view_mut()
            && let Some((_, at)) = view.copied
        {
            if now >= at + COPIED_KEEP {
                view.copied = None;
                self.request_redraw();
            } else {
                copied = Some(at + COPIED_KEEP);
            }
        }
        let poll = self.poll_chat(now);
        copied.into_iter().chain(poll).min()
    }

    fn poll_chat(&mut self, now: Instant) -> Option<Instant> {
        self.receive_chat();
        let Some((_, address)) = self.shown_chat() else {
            self.agents.chat.next = None;
            return None;
        };
        if self.unseen() || self.presence().is_parked() {
            self.agents.chat.next = None;
            return None;
        }
        if self.agents.chat.job.is_some() {
            return Some(now + POLL_BUSY);
        }
        if let Some(due) = self.agents.chat.next
            && now < due
        {
            return Some(due);
        }
        let (process, front, working) = {
            let hub = self.agents_hub();
            let hub = hub.borrow();
            let term = hub.registry().get(&address)?;
            let process = term.foreground.as_ref();
            let front = Front {
                pid: process.and_then(|f| f.pid),
                cwd: process.map_or_else(|| term.cwd.clone(), |f| f.cwd.clone()),
                title: term.title.clone(),
            };
            (
                ChatProcess::of(term)?,
                front,
                term.state() == State::Working,
            )
        };
        let view = self.agents.chat.views.entry(address.clone()).or_default();
        if !view.outgoing.is_empty() {
            view.settle_outgoing(now, working);
            self.request_redraw();
        }
        let view = self.agents.chat.views.entry(address.clone()).or_default();
        let source = view.source.take();
        let busy = working || !view.outgoing.is_empty();
        let (tx, rx) = mpsc::channel();
        let proxy = self.link.proxy.clone();
        let spawned = std::thread::Builder::new()
            .name("winc-agents-chat".into())
            .spawn(move || {
                if let Some(places) = Places::current() {
                    let _ = tx.send(load(address, source, process, &front, &places));
                }
                if let Some(proxy) = &proxy {
                    let _ = proxy.send_event(UserEvent::Agents);
                }
            });
        if spawned.is_ok() {
            self.agents.chat.job = Some(rx);
        }
        let next = now + if busy { POLL_BUSY } else { POLL_IDLE };
        self.agents.chat.next = Some(next);
        Some(next)
    }

    /// 标签被关闭或从后台会话中淘汰时，释放数据库连接、消息和排版缓存。
    pub(in crate::app) fn release_chat(&mut self, id: DocumentId) {
        let Some(address) = self.agent_address_for_doc(id).map(str::to_owned) else {
            return;
        };
        let chat = &mut self.agents.chat;
        let Some(view) = chat.views.get_mut(&address) else {
            return;
        };
        view.restore_unsent(false);
        view.outgoing
            .retain(|out| matches!(out.stage, Stage::Sending(_)));
        if view.field.text().is_empty()
            && view.attachments.is_empty()
            && view.saving_images == 0
            && view.outgoing.is_empty()
        {
            chat.views.remove(&address);
            chat.on.remove(&address);
        } else {
            // 保留尚未发出的草稿，重新打开时重新定位。
            *view = ChatView {
                field: std::mem::replace(&mut view.field, TextField::multiline()),
                attachments: std::mem::take(&mut view.attachments),
                saving_images: view.saving_images,
                outgoing: std::mem::take(&mut view.outgoing),
                ..ChatView::default()
            };
        }
    }

    /// 取回后台读取的结果。
    pub(crate) fn receive_chat(&mut self) {
        let Some(job) = &self.agents.chat.job else {
            return;
        };
        let loaded = match job.try_recv() {
            Ok(loaded) => loaded,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.agents.chat.job = None;
                return;
            }
        };
        self.agents.chat.job = None;
        self.apply_chat(loaded);
    }

    fn apply_chat(&mut self, loaded: Loaded) {
        if self.find_agent_document(&loaded.address).is_none()
            || self.chat_process(&loaded.address) != Some(loaded.process)
        {
            self.agents.chat.next = None;
            return;
        }
        let Some(view) = self.agents.chat.views.get_mut(&loaded.address) else {
            return;
        };
        let target = loaded.attached.then_some(loaded.process);
        let session_id = loaded
            .source
            .as_ref()
            .map(|s| s.transcript.session().id.clone());
        if view.target != target || (view.session_id.is_some() && view.session_id != session_id) {
            view.restore_unsent(false);
            view.outgoing
                .retain(|out| !matches!(out.stage, Stage::Sent(_)));
            view.popup.close();
        }
        view.session_id = session_id;
        let changed = loaded.rows.is_some()
            || view.phase != loaded.phase
            || view.target != target
            || view.meta != loaded.meta;
        view.truncated = (loaded.source.as_ref())
            .is_some_and(|s| s.transcript.truncated() || s.transcript.items().len() > MAX_ROWS);
        view.source = loaded.source;
        view.phase = loaded.phase;
        view.target = target;
        view.meta = loaded.meta;
        if let Some(rows) = loaded.rows {
            view.rows = rows;
            let kept: HashSet<usize> = (view.rows.iter())
                .map(|row| Arc::as_ptr(&row.item) as usize)
                .collect();
            view.layouts.retain(|key, _| kept.contains(key));
            // 工具调用组的键是消息的地址加 1。
            view.open
                .retain(|key| kept.contains(key) || *key == 1 || kept.contains(&(key - 1)));
            view.settle_outgoing(Instant::now(), true);
        }
        if changed {
            self.request_redraw();
        }
    }

    fn chat_process(&self, address: &str) -> Option<ChatProcess> {
        self.agents_hub()
            .borrow()
            .registry()
            .get(address)
            .and_then(ChatProcess::of)
    }

    /// 每次交给 hc 之前重新校验，排队期间终端可能已退出、重启或正在询问用户。
    fn chat_can_send(&mut self, address: &str) -> bool {
        let Some(view) = self.agents.chat.views.get(address) else {
            return false;
        };
        let name = self.chat_agent_label(address);
        let note = if !matches!(
            self.agents_hub().borrow().state(),
            winc_agent::ConnectionState::Ready
        ) {
            Some(t!("agents-chat-disconnected").to_owned())
        } else if self.chat_blocked(address) {
            None // 确认提示由工具栏单独显示。
        } else if view.phase == Phase::Unsure {
            Some(t!("agents-chat-unsure-hint", name = name))
        } else if view.target.is_none() || self.chat_process(address) != view.target {
            Some(t!("agents-chat-not-attached", name = name))
        } else if self.chat_silent(address) && view.tool_pending() {
            Some(t!("agents-chat-maybe-asking", name = name))
        } else {
            return true;
        };
        if let Some(view) = self.agents.chat.views.get_mut(address) {
            view.note = note;
        }
        self.request_redraw();
        false
    }

    /// 发送输入框中的文字与附件。
    pub(crate) fn submit_chat(&mut self) {
        let Some((_, address)) = self.shown_chat() else {
            return;
        };
        let Some(view) = self.agents.chat.views.get_mut(&address) else {
            return;
        };
        if view.saving_images > 0 {
            self.request_redraw();
            return;
        }
        if view.attachments.len() > composer::MAX_ATTACHMENTS {
            self.notify(
                crate::app::NoticeKind::Warning,
                t!(
                    "agents-chat-attachments-limit",
                    count = composer::MAX_ATTACHMENTS
                ),
            );
            return;
        }
        let text = view.field.text().trim().to_owned();
        if text.is_empty() && view.attachments.is_empty() {
            return;
        }
        self.enqueue_chat(&address, text, true);
    }

    /// 快捷建议不取走正在编辑的草稿和附件。
    fn enqueue_chat(&mut self, address: &str, text: String, from_field: bool) {
        if !self.chat_can_send(address) {
            return;
        }
        let cwd = self.chat_cwd(address);
        let Some(view) = self.agents.chat.views.get_mut(address) else {
            return;
        };
        let attachments = if from_field {
            view.field.remember();
            view.field.set_text("");
            view.attachment_start = 0;
            std::mem::take(&mut view.attachments)
        } else {
            Vec::new()
        };
        let payload = format_outgoing_payload(&text, &attachments, cwd.as_deref());
        let ahead = view.outgoing.iter().filter(|out| out.text == text).count();
        view.outgoing.push(Outgoing {
            seen: view.count(&text) + ahead,
            seen_users: view.user_count() + view.outgoing.len(),
            text,
            attachment_names: attachments.iter().map(|a| a.name.clone()).collect(),
            payload,
            attachments,
            stage: Stage::Waiting,
        });
        view.note = None;
        view.stick = true;
        view.popup.close();
        self.pump_chat(address);
        self.reset_blink();
        self.request_redraw();
    }

    /// 只有请求已入队时才允许清空输入框中的斜杠命令。
    fn send_chat_command(&mut self, address: &str, command: &str) -> bool {
        let command = command.trim();
        !command.is_empty()
            && self.send_chat_action(
                address,
                RpcRequest::Send {
                    terminal: address.to_owned(),
                    text: command.to_owned(),
                },
            )
    }

    fn send_chat_action(&mut self, address: &str, request: RpcRequest) -> bool {
        if !self.chat_can_send(address) {
            return false;
        }
        let id = self
            .agents_hub()
            .borrow_mut()
            .request(self.link.key, request);
        let Some(view) = self.agents.chat.views.get_mut(address) else {
            return false;
        };
        if let Some(id) = id {
            self.agents
                .chat
                .pending_actions
                .insert(id, address.to_owned());
            view.note = None;
            view.stick = true;
            self.agents.chat.next = None;
        } else {
            view.note = Some(t!("agents-chat-disconnected").to_owned());
        }
        self.request_redraw();
        id.is_some()
    }

    fn chat_cwd(&self, address: &str) -> Option<std::path::PathBuf> {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let term = hub.registry().get(address)?;
        Some(
            term.foreground
                .as_ref()
                .map_or_else(|| term.cwd.clone(), |f| f.cwd.clone()),
        )
    }

    /// agent 从不上报状态：无从知道它是不是在等用户确认。
    fn chat_silent(&self, address: &str) -> bool {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        (hub.registry().get(address)).is_some_and(|t| t.state() == State::Unreported)
    }

    /// agent 是否停在等用户处理的地方。
    pub(crate) fn chat_blocked(&self, address: &str) -> bool {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        (hub.registry().get(address)).is_some_and(|t| matches!(t.state(), State::Blocked(_)))
    }

    /// 发出下一条等待中的消息；一次只发一条，保证先后顺序。
    fn pump_chat(&mut self, address: &str) {
        let Some(view) = self.agents.chat.views.get(address) else {
            return;
        };
        if (view.outgoing.iter()).any(|out| matches!(out.stage, Stage::Sending(_))) {
            return;
        }
        let Some(at) = (view.outgoing.iter()).position(|out| out.stage == Stage::Waiting) else {
            return;
        };
        let request = RpcRequest::Send {
            terminal: address.to_owned(),
            text: view.outgoing[at].payload.clone(),
        };
        if !self.chat_can_send(address) {
            if let Some(view) = self.agents.chat.views.get_mut(address) {
                view.restore_unsent(true);
            }
            return;
        }
        let id = self
            .agents_hub()
            .borrow_mut()
            .request(self.link.key, request);
        let Some(view) = self.agents.chat.views.get_mut(address) else {
            return;
        };
        match id {
            Some(id) => view.outgoing[at].stage = Stage::Sending(id),
            None => {
                view.restore_unsent(true);
                view.note = Some(t!("agents-chat-disconnected").to_owned());
            }
        }
    }

    /// 处理发送消息的应答；`id` 不是发送消息的请求时返回 `false`。
    pub(super) fn receive_chat_response(
        &mut self,
        id: RequestId,
        result: &Result<winc_agent::RpcResponse, String>,
    ) -> bool {
        let waiting = (self.agents.chat.views.iter())
            .find(|(_, v)| v.outgoing.iter().any(|out| out.stage == Stage::Sending(id)));
        let name = waiting.map_or("agent", |(address, _)| self.chat_agent_label(address));
        let found = self
            .agents
            .chat
            .views
            .iter_mut()
            .find_map(|(address, view)| {
                let at = (view.outgoing.iter()).position(|out| out.stage == Stage::Sending(id))?;
                Some((address.clone(), view, at))
            });
        let Some((address, view, at)) = found else {
            if let Some(address) = self.agents.chat.pending_actions.remove(&id) {
                let name = self.chat_agent_label(&address);
                if let Err(error) = result
                    && let Some(view) = self.agents.chat.views.get_mut(&address)
                {
                    view.note = Some(send_error(error, name));
                }
                self.agents.chat.next = None;
                self.request_redraw();
                return true;
            }
            return false;
        };
        match result {
            Ok(_) => view.outgoing[at].stage = Stage::Sent(Instant::now()),
            Err(error) => {
                view.restore_unsent(true);
                view.note = Some(send_error(error, name));
            }
        }
        self.agents.chat.next = None;
        self.pump_chat(&address);
        self.request_redraw();
        true
    }

    /// 聊天输入框的按键：`Enter` 发送，`⇧Enter` 换行，`↑` `↓` 在行间移动，空着时翻阅发过的消息。
    pub(in crate::app) fn on_key_agent_chat(&mut self, event: &KeyEvent, base: &str, cmd: bool) {
        let shift = self.pointer.modifiers.shift_key();
        if !self.chat_key(&event.logical_key, cmd, shift) {
            self.on_key_field(event, base, cmd);
        }
    }

    pub(in crate::app) fn chat_key(&mut self, key: &Key, cmd: bool, shift: bool) -> bool {
        let popup_target = self.shown_chat().and_then(|(_, address)| {
            let view = self.agents.chat.views.get(&address)?;
            view.popup
                .is_open()
                .then_some((address, view.popup.selected))
        });
        if let Some((address, selected)) = popup_target {
            match key {
                Key::Named(NamedKey::Escape) => {
                    if let Some(view) = self.agents.chat.views.get_mut(&address) {
                        view.popup.close();
                    }
                    self.request_redraw();
                    return true;
                }
                Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown) if !cmd && !shift => {
                    let down = *key == NamedKey::ArrowDown;
                    if let Some(view) = self.agents.chat.views.get_mut(&address) {
                        view.popup.move_selection(down);
                    }
                    self.request_redraw();
                    return true;
                }
                Key::Named(NamedKey::Tab) => {
                    self.accept_chat_popup_item(&address, selected, false);
                    return true;
                }
                Key::Named(NamedKey::Enter) if !shift => {
                    self.accept_chat_popup_item(&address, selected, true);
                    return true;
                }
                _ => {}
            }
        }
        match key {
            Key::Named(NamedKey::Enter) if shift => self.edit_field(|f| f.insert("\n")),
            Key::Named(NamedKey::Enter) => self.submit_chat(),
            Key::Named(key @ (NamedKey::PageUp | NamedKey::PageDown)) => {
                if let Some(view) = self.shown_chat_view_mut() {
                    let page = (view.list.h - 40.0).max(40.0);
                    let step = if *key == NamedKey::PageUp {
                        -page
                    } else {
                        page
                    };
                    view.scroll_to(view.scroll + step);
                }
                self.request_redraw();
            }
            Key::Named(key @ (NamedKey::ArrowUp | NamedKey::ArrowDown)) if !cmd => {
                let down = *key == NamedKey::ArrowDown;
                self.edit_field(|f| {
                    if !shift && (f.text().is_empty() || f.recalling()) {
                        return f.recall(!down);
                    }
                    f.move_vertical(down, shift);
                    false
                });
            }
            _ => return false,
        }
        true
    }

    /// 滚动聊天视图。
    pub(in crate::app) fn scroll_chat(&mut self, field: bool, dy: f32) {
        if let Some(view) = self.shown_chat_view_mut() {
            // 输入框的滚动量在绘制时限制在文字范围内。
            if field && view.field.text().contains('\n') {
                view.field.view.scroll += dy;
            } else {
                view.scroll_to(view.scroll + dy);
            }
        }
        self.request_redraw();
    }

    /// 点击聊天视图中的按钮。
    pub(crate) fn press_chat(&mut self, address: &str, part: ChatPart) {
        let mouse_x = self.pointer.mouse.0;
        match part {
            ChatPart::Send => self.submit_chat(),
            ChatPart::Stop => self.interrupt_agent(address),
            ChatPart::Latest => {
                if let Some(view) = self.agents.chat.views.get_mut(address) {
                    view.stick = true;
                }
            }
            ChatPart::Fold(key) => {
                if let Some(view) = self.agents.chat.views.get_mut(address) {
                    if !view.open.remove(&key) {
                        view.open.insert(key);
                    }
                    // 展开时内容往下长，点的那一行留在原处。
                    view.stick = false;
                }
            }
            ChatPart::Copy(_) | ChatPart::CopyCode(..) => {
                let text = self.agents.chat.views.get_mut(address).and_then(|view| {
                    let text = view.copy_text(part)?;
                    view.copied = Some((part, Instant::now()));
                    Some(text)
                });
                if let Some(text) = text {
                    self.set_clipboard(text, false);
                }
            }
            ChatPart::Expand => {
                if let Some(view) = self.agents.chat.views.get_mut(address) {
                    view.expanded = !view.expanded;
                }
            }
            ChatPart::Attach => {
                self.pick_chat_files(address.to_owned());
            }
            ChatPart::ShowAttachment(start) => {
                if let Some(view) = self.agents.chat.views.get_mut(address) {
                    view.attachment_start = start;
                }
            }
            ChatPart::RemoveAttachment(index) => {
                if let Some(view) = self.agents.chat.views.get_mut(address)
                    && index < view.attachments.len()
                {
                    view.attachments.remove(index);
                }
            }
            ChatPart::Commands => self.toggle_chat_commands_popup(address),
            ChatPart::History => self.toggle_chat_history_popup(address),
            ChatPart::ModelMenu => {
                self.open_chat_toolbar_menu(
                    address,
                    MenuTarget::ChatModel(address.to_owned()),
                    mouse_x,
                );
            }
            ChatPart::EffortMenu => {
                self.open_chat_toolbar_menu(
                    address,
                    MenuTarget::ChatEffort(address.to_owned()),
                    mouse_x,
                );
            }
            ChatPart::PermissionMenu => {
                self.open_chat_toolbar_menu(
                    address,
                    MenuTarget::ChatPermission(address.to_owned()),
                    mouse_x,
                );
            }
            ChatPart::ContextMenu => {
                self.open_chat_toolbar_menu(
                    address,
                    MenuTarget::ChatContext(address.to_owned()),
                    mouse_x,
                );
            }
            ChatPart::QuickActions => {
                if let Some(view) = self.agents.chat.views.get_mut(address) {
                    view.suggestions_open = !view.suggestions_open;
                }
            }
            ChatPart::Suggestion(index) => {
                if let Some(suggestion) = self.chat_suggestions(address).into_iter().nth(index) {
                    if suggestion.prompt.starts_with('/') {
                        self.send_chat_command(address, &suggestion.prompt);
                    } else {
                        self.enqueue_chat(address, suggestion.prompt, false);
                    }
                }
            }
            ChatPart::PopupItem(index) => self.accept_chat_popup_item(address, index, true),
        }
        self.request_redraw();
    }

    /// 断开连接后旧请求不会再有应答，重连也可能从同一个请求号重新计数。
    pub(super) fn disconnect_chat(&mut self) {
        let chat = &mut self.agents.chat;
        chat.job = None;
        chat.pending_actions.clear();
        for view in chat.views.values_mut() {
            if view
                .outgoing
                .iter()
                .any(|out| matches!(out.stage, Stage::Sending(_)))
            {
                view.note = Some(t!("agents-chat-send-unsure").to_owned());
            }
            view.restore_unsent(true);
            view.target = None;
        }
    }

    /// 测试用：读取 `dirs` 中的会话文件，不经过后台线程。
    #[cfg(test)]
    pub(crate) fn load_chat_for_test(&mut self, address: &str, pid: u32, dirs: &[PathBuf]) {
        let view = self
            .agents
            .chat
            .views
            .entry(address.to_owned())
            .or_default();
        let source = view.source.take();
        let front = Front {
            pid: Some(pid),
            cwd: PathBuf::from("/repo"),
            title: String::new(),
        };
        let places = Places {
            home: PathBuf::new(),
            claude: dirs.to_vec(),
        };
        let loaded = load(
            address.to_owned(),
            source,
            self.chat_process(address).unwrap(),
            &front,
            &places,
        );
        self.apply_chat(loaded);
    }
}

/// 发送失败时给用户看的说明。
fn send_error(error: &str, name: &str) -> String {
    if error.starts_with("blocked") {
        t!("agents-chat-blocked", name = name)
    } else if error == "request timed out" || error == "hc connection closed" {
        t!("agents-chat-send-unsure").to_owned()
    } else {
        t!("agents-chat-send-failed", error = error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str) -> Row {
        Row {
            item: Arc::new(ChatItem::User(text.into())),
            doc: None,
        }
    }

    fn out(text: &str, seen: usize, stage: Stage) -> Outgoing {
        Outgoing {
            text: text.into(),
            attachment_names: Vec::new(),
            payload: text.into(),
            attachments: Vec::new(),
            seen,
            seen_users: seen,
            stage,
        }
    }

    #[test]
    fn sent_messages_leave_once_the_agent_has_read_them() {
        let now = Instant::now();
        let mut view = ChatView {
            rows: vec![said("继续")],
            // 连发两条相同的「继续」，之前已经有一条。
            outgoing: vec![
                out("继续", 1, Stage::Sent(now)),
                out("继续", 2, Stage::Sent(now)),
            ],
            ..ChatView::default()
        };
        view.settle_outgoing(now, false);
        assert_eq!(view.outgoing.len(), 2);
        view.rows.push(said("继续"));
        view.settle_outgoing(now, false);
        assert_eq!(view.outgoing.len(), 1);
        // agent 还在忙时一直保留；空闲很久仍没有出现时不再显示。
        let later = now + SENT_KEEP * 2;
        view.settle_outgoing(later, true);
        assert_eq!(view.outgoing.len(), 1);
        view.settle_outgoing(later, false);
        assert!(view.outgoing.is_empty());
    }

    #[test]
    fn failed_messages_return_to_the_field_in_order() {
        let now = Instant::now();
        let mut view = ChatView {
            outgoing: vec![
                out("已送达", 0, Stage::Sent(now)),
                out("一", 0, Stage::Sending(7)),
                out("二", 0, Stage::Waiting),
            ],
            ..ChatView::default()
        };
        view.field.set_text("草稿");
        view.restore_unsent(true);
        assert_eq!(view.field.text(), "一\n二\n草稿");
        assert_eq!(view.outgoing.len(), 1);
    }

    #[test]
    fn failed_send_invalidates_mention_before_restoring_unicode() {
        let mut view = ChatView {
            outgoing: vec![out("中文", 0, Stage::Sending(1))],
            ..ChatView::default()
        };
        view.field.insert("@m");
        view.popup.kind = composer::PopupKind::Mention { start: 0, end: 2 };
        view.restore_unsent(true);
        assert_eq!(view.popup.kind, composer::PopupKind::None);
        assert_eq!(view.field.text(), "中文\n@m");
        assert_eq!(view.field.caret(), view.field.text().len());
    }

    #[test]
    fn session_change_recovers_waiting_drafts_without_resending_the_first() {
        let mut view = ChatView {
            outgoing: vec![
                out("已发出", 0, Stage::Sending(7)),
                out("排队中", 0, Stage::Waiting),
            ],
            ..ChatView::default()
        };
        view.restore_unsent(false);
        assert_eq!(view.field.text(), "排队中");
        assert_eq!(view.outgoing.len(), 1);
        assert_eq!(view.outgoing[0].stage, Stage::Sending(7));
    }

    #[test]
    fn last_of_turn_treats_thinking_as_continuing_the_turn() {
        let rows = vec![
            Row {
                item: Arc::new(ChatItem::Assistant("前半".into())),
                doc: None,
            },
            Row {
                item: Arc::new(ChatItem::Thinking("再想想".into())),
                doc: None,
            },
            Row {
                item: Arc::new(ChatItem::Assistant("后半".into())),
                doc: None,
            },
        ];
        let all = blocks(&rows);
        assert!(!last_of_turn(&rows, &all, 0, false));
        assert!(last_of_turn(&rows, &all, 2, false));
        assert!(!last_of_turn(&rows, &all, 2, true));
    }

    #[test]
    fn attachment_messages_settle_when_a_new_user_turn_arrives() {
        let now = Instant::now();
        let mut view = ChatView {
            rows: vec![said("旧消息")],
            outgoing: vec![
                Outgoing {
                    text: String::new(),
                    attachment_names: vec!["shot.png".into()],
                    payload: "/tmp/shot.png".into(),
                    attachments: Vec::new(),
                    seen: 0,
                    seen_users: 1,
                    stage: Stage::Sent(now),
                },
                Outgoing {
                    text: "看这张图".into(),
                    attachment_names: vec!["notes.rs".into()],
                    payload: "@notes.rs\n看这张图".into(),
                    attachments: Vec::new(),
                    seen: 0,
                    seen_users: 2,
                    stage: Stage::Sent(now),
                },
            ],
            ..ChatView::default()
        };
        view.settle_outgoing(now, false);
        assert_eq!(view.outgoing.len(), 2);

        // 会话记录里图片消息被规范化为 `[image]`，总数增加即视为已读。
        view.rows.push(said("[image]"));
        view.settle_outgoing(now, false);
        assert_eq!(view.outgoing.len(), 1);
        assert_eq!(view.outgoing[0].text, "看这张图");

        view.rows.push(said("@notes.rs\n看这张图"));
        view.settle_outgoing(now, false);
        assert!(view.outgoing.is_empty());
    }
}
