//! 会话的聊天视图：读取 agent 自己的会话文件，把同一个终端显示成对话，并把消息发回终端。
//!
//! agent 一直在 `hc` 的终端里运行，这里只换一种显示方式，切换不影响它。只支持本机的会话，支持的
//! agent 见 [`ChatAgent`]。读取和解析在后台线程进行，见 [`winc_agent::transcript`]。

pub(crate) mod cite;
pub(crate) mod composer;
pub(crate) mod controls;
pub(crate) mod find;
pub(crate) mod permissions;
pub(crate) mod picker;
pub(crate) mod rewind;
pub(crate) mod turns;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use cpui_render::Rect;
use winc_agent::rewind::RewindMode;
use winc_agent::transcript::{
    ChatAgent, ChatItem, Found, Front, ItemMeta, Places, ToolState, Transcript, TranscriptMeta,
};
use winc_agent::{RequestId, RpcRequest, State, Terminal};
use winc_editor::DocumentId;
use winc_i18n::t;
use winc_preview::markdown::Markdown;
use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use self::cite::{
    ChatCite, ChatSelection, CiteFlash, CiteRole, FLASH_DURATION, MAX_CITES, PaintedRow,
    SelectMode, format_cites_and_body, locate_cite_in_plain, make_cite_from_message,
    make_cite_from_range, split_user_cites,
};
use self::composer::{ChatAttachment, ChatPopup, format_outgoing_payload};
pub(crate) use self::turns::{Block, blocks, last_of_turn};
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
    /// 源会话中的定位与时间戳元数据。
    pub(crate) meta: ItemMeta,
}

/// 聊天视图中的按钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ChatPart {
    /// 复制第几行的回复。
    Copy(usize),
    /// 复制第几行回复中的第几个代码块。
    CopyCode(usize, usize),
    /// 回复/引用第几行消息。
    Reply(usize),
    /// 点击划词浮动条的「引用回复」。
    QuoteSelection,
    /// 点击划词浮动条的「复制」。
    CopySelection,
    /// 移除输入框上方指定编号的引用卡片。
    RemoveCite(u64),
    /// 聚焦指定引用卡片的批注输入框。
    FocusCiteNote(u64),
    /// 点击用户气泡内的第几张引用卡片并跳回原消息。
    JumpCite(usize, usize),
    /// 点击用户消息的「编辑」进入编辑重发模式。
    EditResend(usize),
    /// 取消编辑重发模式。
    CancelEdit,
    /// 打开回退弹窗（`Some(row_index)` 定位到该条用户消息，`None` 从工具栏打开）。
    OpenRewind(Option<usize>),
    /// 在回退弹窗里选中某条用户消息节点。
    RewindSelectPoint(usize),
    /// 在回退弹窗里切换恢复模式。
    RewindSelectMode(RewindMode),
    /// 点击回退弹窗的确认按钮。
    RewindConfirm,
    /// 关闭回退弹窗。
    RewindCancel,
    /// 回退弹窗卡片本体（拦截点击避免误触发遮罩关闭）。
    RewindCard,
    /// 展开或收起一组工具调用、一条很长的消息。
    Fold(usize),
    /// 打开第几行工具调用改动的第几个文件。
    OpenChange(usize, usize),
    /// 发送。
    Send,
    /// 停止 agent 当前的工作。
    Stop,
    Earlier,
    ToggleTasks,
    HideTasks,
    FoldTasks,
    TasksSurface,
    /// 回到最新的内容。
    Latest,
    /// 展开或收起输入框高度。
    Expand,
    /// 打开文件选择器附加图片或文件。
    Attach,
    OpenAttachment(usize),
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
    PickerRow(usize),
    PickerSurface,
    FindField,
    FindStep(bool),
    FindClose,
    MoreModels,
    Compact,
    /// 打开思考强度菜单。
    EffortMenu,
    /// 打开授权模式菜单。
    PermissionMenu,
    ReviewPrompt,
    PermissionOption(usize),
    PermissionSubmit,
    PermissionClose,
    PermissionTerminal,
    PermissionCancel,
    PermissionExpand,
    PermissionRetry,
    PermissionSurface,
    /// 打开上下文用量菜单。
    ContextMenu,
    /// 显示或隐藏快捷建议胶囊。
    QuickActions,
    /// 点击第几个快捷建议胶囊。
    Suggestion(usize),
    /// 点击浮窗里的第几项。
    PopupItem(usize),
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
    /// 实际发给终端的文字（含附件路径与引用块）。
    payload: String,
    /// 原附件列表，发送失败时放回输入框。
    attachments: Vec<ChatAttachment>,
    /// 原引用卡片列表，发送失败时放回输入框。
    cites: Vec<ChatCite>,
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
            Stage::Waiting
            | Stage::Interrupt
            | Stage::Stopping(_)
            | Stage::Settling(_)
            | Stage::Snapshot(_)
            | Stage::SnapshotReady => t!("agents-chat-queued").to_owned(),
            Stage::Sending(_) => t!("agents-chat-sending").to_owned(),
            Stage::Sent(_) => t!("agents-chat-sent", name = name),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// 前面还有没发完的消息。
    Waiting,
    Interrupt,
    Stopping(RequestId),
    Settling(Instant),
    Snapshot(u64),
    SnapshotReady,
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

#[derive(Default)]
pub(crate) struct TaskPanel {
    pub(crate) rows: Vec<winc_agent::transcript::Task>,
    pub(crate) hidden: bool,
    pub(crate) folded: bool,
    pub(crate) bounds: Rect,
    pub(crate) scroll: f32,
    pub(crate) max_scroll: f32,
    pub(crate) reveal: bool,
}

/// 一个 agent 的聊天视图。
pub(crate) struct ChatView {
    pub(crate) phase: Phase,
    pub(crate) rows: Vec<Row>,
    /// 更早的内容没有显示。
    pub(crate) truncated: bool,
    request_earlier: bool,
    row_limit: usize,
    pub(crate) prepended: bool,
    /// 仅向上次成功定位的前台进程发送，终端重启后地址可能不变。
    target: Option<ChatProcess>,
    session_id: Option<String>,
    session_path: Option<PathBuf>,
    /// 会话中读出的模型、思考强度、授权模式和上下文用量。
    pub(crate) meta: TranscriptMeta,
    pub(crate) field: TextField,
    pub(crate) find: Option<find::Find>,
    /// 是否将输入框展开到更高高度。
    pub(crate) expanded: bool,
    /// 待发送的图片/文件附件。
    pub(crate) attachments: Vec<ChatAttachment>,
    /// 待发送的引用卡片（支持多条，每条可带独立批注）。
    pub(crate) cites: Vec<ChatCite>,
    /// 下一条引用卡片的递增编号。
    pub(crate) next_cite_id: u64,
    /// 当前获得键盘焦点的引用卡片批注编号；`None` 时焦点在主输入框。
    pub(crate) active_cite_note: Option<u64>,
    /// 消息列表中的当前划词选区。
    pub(crate) selection: Option<ChatSelection>,
    /// 点击引用卡片跳转回原消息后的闪烁高亮。
    pub(crate) cite_flash: Option<CiteFlash>,
    /// 本帧绘制的可见正文块几何（供命中测试和浮动条定位）。
    pub(crate) painted_rows: Vec<PaintedRow>,
    /// 所有行的 `(内容顶部偏移 y, 行高)`，供跳转到屏幕外历史消息。
    pub(crate) row_tops: HashMap<usize, (f32, f32)>,
    /// 已发送引用的消歧提示：`quote_text -> (prefix, suffix, occ)`。
    cite_hints: HashMap<String, (String, String, usize)>,
    /// 当前是否处于历史用户消息「编辑重发」模式。
    pub(crate) editing_rewind: Option<rewind::EditRewindState>,
    /// 尚未写完的剪贴板图片。保存完成之前不能提交这一条草稿。
    pub(crate) saving_images: usize,
    /// 附件条当前从第几个文件开始显示。
    pub(crate) attachment_start: usize,
    /// 输入框上方的补全或历史浮窗。
    pub(crate) popup: ChatPopup,
    pub(crate) picker: Option<picker::Picker>,
    pub(crate) catalog: picker::Catalog,
    pub(crate) tasks: TaskPanel,
    pub(crate) permissions: permissions::Permissions,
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
    /// 拆分前导引用后的用户消息正文排版，键为 `Row::item` 的地址。
    pub(crate) body_layouts: HashMap<usize, crate::view::CachedMdLayout>,
    /// 展开了的工具调用组和长消息，键见 [`Block`]。
    pub(crate) open: HashSet<usize>,
    /// 上一帧里 agent 是否在运行。
    was_working: bool,
    /// 本帧各条消息在窗口中的位置，键为 `Row::item` 的地址。
    pub(crate) hover_rows: Vec<(usize, Rect)>,
    /// 鼠标所在的消息。
    pub(crate) hover_row: Option<usize>,
    /// 引用的原文收在一轮的过程里：展开并画完一帧后滚动到它，值为消息的地址和其中的位置。
    pub(crate) pending_jump: Option<(usize, f32)>,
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
            request_earlier: false,
            row_limit: MAX_ROWS,
            prepended: false,
            target: None,
            session_id: None,
            session_path: None,
            meta: TranscriptMeta::default(),
            field: TextField::multiline(),
            expanded: false,
            attachments: Vec::new(),
            cites: Vec::new(),
            next_cite_id: 1,
            active_cite_note: None,
            selection: None,
            find: None,
            cite_flash: None,
            painted_rows: Vec::new(),
            row_tops: HashMap::new(),
            cite_hints: HashMap::new(),
            editing_rewind: None,
            saving_images: 0,
            attachment_start: 0,
            popup: ChatPopup::default(),
            picker: None,
            catalog: Default::default(),
            tasks: TaskPanel::default(),
            permissions: Default::default(),
            suggestions_open: true,
            composer_rect: Rect::default(),
            outgoing: Vec::new(),
            note: None,
            scroll: 0.0,
            stick: true,
            list: Rect::default(),
            content_h: 0.0,
            layouts: HashMap::new(),
            body_layouts: HashMap::new(),
            open: HashSet::new(),
            was_working: false,
            hover_rows: Vec::new(),
            hover_row: None,
            pending_jump: None,
            copied: None,
            source: None,
        }
    }
}

impl ChatView {
    pub(crate) fn attached(&self) -> bool {
        self.target.is_some()
    }

    /// 返回当前会话文件的本地路径。
    pub(crate) fn session_path(&self) -> Option<std::path::PathBuf> {
        self.session_path.clone()
    }

    fn checkpoint_scope(&self, address: &str) -> Option<String> {
        self.session_id.clone().or_else(|| {
            self.target
                .map(|p| format!("terminal/{address}/{}", p.created_ms))
        })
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
        parts.join(t!("common-list-separator"))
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
            (ChatPart::Copy(_), ChatItem::Assistant(text) | ChatItem::User(text)) => {
                Some(text.clone())
            }
            (ChatPart::Copy(_), ChatItem::Tool { .. }) => {
                let detail = self.tool_detail(index)?;
                Some(match detail.output.is_empty() {
                    true => detail.command.clone(),
                    false => format!("$ {}\n{}", detail.command, detail.output),
                })
            }
            (ChatPart::CopyCode(_, block), _) => {
                let layout = self.layouts.get(&(Arc::as_ptr(item) as usize))?;
                layout.codes.get(block).map(|(_, code)| code.clone())
            }
            _ => None,
        }
    }

    /// 获取某一行用于选区和引用的排版结果。
    pub(crate) fn layout_for_row(
        &self,
        row_key: usize,
        is_body_layout: bool,
    ) -> Option<&crate::view::CachedMdLayout> {
        if is_body_layout {
            self.body_layouts
                .get(&row_key)
                .or_else(|| self.layouts.get(&row_key))
        } else {
            self.layouts.get(&row_key)
        }
    }

    /// 当前选区所在的纯文本切片。
    pub(crate) fn selected_message_text(&self) -> Option<String> {
        let sel = self.selection.as_ref()?;
        let range = sel.range();
        if range.start >= range.end {
            return None;
        }
        let layout = self
            .body_layouts
            .get(&sel.row_key)
            .or_else(|| self.layouts.get(&sel.row_key))?;
        let text = layout.plain_text().get(range)?;
        (!text.is_empty()).then(|| text.to_owned())
    }

    /// 当前获得键盘焦点的输入框（批注框优先于主输入框）。
    pub(crate) fn active_field_mut(&mut self) -> &mut TextField {
        if let Some(p) = &mut self.picker {
            return &mut p.field;
        }
        if let Some(f) = &mut self.find {
            return &mut f.field;
        }
        if let Some(id) = self.active_cite_note
            && let Some(pos) = self.cites.iter().position(|c| c.id == id)
        {
            return &mut self.cites[pos].note;
        }
        &mut self.field
    }

    /// 是否有可供发送的文字、附件或引用批注。
    pub(crate) fn has_sendable_draft(&self) -> bool {
        !self.field.text().trim().is_empty()
            || !self.attachments.is_empty()
            || self.cites.iter().any(|c| !c.note.text().trim().is_empty())
    }

    /// 添加一条引用卡片；超出上限时返回 `false`。
    pub(crate) fn push_cite(&mut self, cite: ChatCite) -> bool {
        if self.cites.len() >= MAX_CITES {
            return false;
        }
        let id = cite.id;
        self.cites.push(cite);
        self.active_cite_note = Some(id);
        true
    }

    /// 移除指定编号的引用卡片。
    pub(crate) fn remove_cite(&mut self, id: u64) {
        self.cites.retain(|c| c.id != id);
        if self.active_cite_note == Some(id) {
            self.active_cite_note = None;
        }
    }

    /// 为新引用分配唯一序号。
    pub(crate) fn alloc_cite_id(&mut self) -> u64 {
        let id = self.next_cite_id;
        self.next_cite_id += 1;
        id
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
                Stage::Waiting
                | Stage::Interrupt
                | Stage::Stopping(_)
                | Stage::Settling(_)
                | Stage::Snapshot(_)
                | Stage::SnapshotReady => false,
            });
        self.outgoing = kept;
        if unsent.is_empty() {
            return;
        }
        let mut parts = Vec::new();
        let mut restored_cites = Vec::new();
        for out in unsent {
            let body = if out.cites.is_empty() {
                out.text.as_str()
            } else {
                let prefix = format_cites_and_body(&out.cites, "");
                out.text
                    .strip_prefix(&prefix)
                    .unwrap_or(&out.text)
                    .trim_start()
            };
            if !body.is_empty() {
                parts.push(body.to_owned());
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
            restored_cites.extend(out.cites);
        }
        if !restored_cites.is_empty() {
            restored_cites.append(&mut self.cites);
            self.cites = restored_cites;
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
    row_limit: usize,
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
    /// 当前会话的显式选择。自动进入 CLI 菜单时不改全局偏好。
    pub(crate) modes: HashMap<String, bool>,
    pub(crate) views: HashMap<String, ChatView>,
    /// 已发出的斜杠命令或按键请求，用于把 RPC 失败原因写回对应会话的提示栏。
    pending_actions: HashMap<RequestId, String>,
    /// 当前打开的回退作业弹窗。
    pub(crate) rewind_dialog: Option<rewind::RewindDialog>,
    /// 递增的回退弹窗加载序号。
    pub(crate) next_rewind_seq: u64,
    /// 一个窗口一次只执行一个回退，后台任务和 RPC 都由该对象持有。
    pub(super) active_job: Option<rewind::ActiveRewindJob>,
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
    earlier: bool,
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
                row_limit: MAX_ROWS,
                rows: Vec::new(),
            }),
        },
    };
    let Some(mut source) = source else {
        return empty(Phase::NoSession);
    };
    let fresh = source.rows.is_empty();
    let changed = source.transcript.poll().unwrap_or(false);
    if earlier && !fresh {
        if source.row_limit >= source.transcript.items().len() && source.transcript.truncated() {
            let _ = source.transcript.load_earlier();
        }
        source.row_limit = source.row_limit.saturating_add(MAX_ROWS);
    }
    let rows = (changed || fresh || earlier).then(|| {
        let items = source.transcript.items();
        let metas = source.transcript.item_metas();
        let start = items.len().saturating_sub(source.row_limit);
        let shown = &items[start..];
        let shown_metas = &metas[start.min(metas.len())..];
        let mut old: HashMap<*const ChatItem, Row> = (source.rows.drain(..))
            .map(|row| (Arc::as_ptr(&row.item), row))
            .collect();
        source.rows = (shown.iter().enumerate())
            .map(|(i, item)| {
                let meta = shown_metas.get(i).cloned().unwrap_or_default();
                if let Some(mut existing) = old.remove(&Arc::as_ptr(item)) {
                    existing.meta = meta;
                    existing
                } else {
                    Row {
                        item: Arc::clone(item),
                        doc: match &**item {
                            ChatItem::Assistant(text) => {
                                Some(Arc::new(winc_preview::markdown::parse(text)))
                            }
                            _ => None,
                        },
                        meta,
                    }
                }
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
        if !self.agents_enabled() {
            return None;
        }
        let address = self.agent_address_for_doc(id)?;
        (self.chat_mode(address) && self.chat_supported(address)).then(|| address.to_owned())
    }

    fn chat_mode(&self, address: &str) -> bool {
        self.agents
            .chat
            .modes
            .get(address)
            .copied()
            .unwrap_or(!self.state.agents.prefer_terminal)
    }

    pub(super) fn choose_agent_view(&mut self, address: &str, chat: bool) {
        if !self.chat_supported(address) {
            return;
        }
        if self.state.agents.prefer_terminal == chat {
            self.update_state(move |s| s.agents.prefer_terminal = !chat);
        }
        self.set_agent_chat(address, chat);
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

            self.agents
                .chat
                .views
                .entry(address.to_owned())
                .or_default();
            self.agents.chat.next = None;
        } else if let Some(view) = self.agents.chat.views.get_mut(address) {
            view.picker = None;
            view.find = None;
            view.popup.close();
            view.permissions.leave();
        }
        self.agents.chat.modes.insert(address.to_owned(), chat);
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
            let on = self.chat_mode(&address);
            self.choose_agent_view(&address, !on);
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
        let mut wake = None;
        let mut redraw = false;
        if let Some(view) = self.shown_chat_view_mut() {
            redraw |= view.receive_catalog();
            redraw |= view.catalog.expire(now);
            if let Some((_, at)) = view.copied {
                if now >= at + COPIED_KEEP {
                    view.copied = None;
                    redraw = true;
                } else {
                    wake = Some(at + COPIED_KEEP);
                }
            }
            if let Some(flash) = &view.cite_flash {
                if now >= flash.started + FLASH_DURATION {
                    view.cite_flash = None;
                    redraw = true;
                } else if !cfg!(test) {
                    redraw = true;
                    let next_flash = now + Duration::from_millis(32);
                    wake = wake.map_or(Some(next_flash), |w| Some(w.min(next_flash)));
                }
            }
        }
        if redraw {
            self.request_redraw();
        }
        let mut due = Vec::new();
        for (address, v) in &mut self.agents.chat.views {
            for out in &mut v.outgoing {
                if let Stage::Settling(at) = out.stage {
                    if now >= at {
                        out.stage = Stage::Waiting;
                        due.push(address.clone());
                    } else {
                        wake = Some(wake.map_or(at, |t| t.min(at)));
                    }
                }
            }
        }
        for address in due {
            self.pump_chat(&address);
        }
        let rewind_wake = self.drive_active_rewind(now);
        let poll = self.poll_chat(now);
        let permissions = self.permission_tick(now);
        wake.into_iter()
            .chain(rewind_wake)
            .chain(poll)
            .chain(permissions)
            .min()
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
        let earlier = std::mem::take(&mut view.request_earlier);
        let busy = working || !view.outgoing.is_empty();
        let (tx, rx) = mpsc::channel();
        let proxy = self.link.proxy.clone();
        let spawned = std::thread::Builder::new()
            .name("winc-agents-chat".into())
            .spawn(move || {
                if let Some(places) = Places::current() {
                    let _ = tx.send(load(address, source, process, &front, &places, earlier));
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
        chat.modes.remove(&address);
        let Some(view) = chat.views.get_mut(&address) else {
            return;
        };
        if view.editing_rewind.is_some() {
            return;
        }
        view.restore_unsent(false);
        view.outgoing
            .retain(|out| matches!(out.stage, Stage::Sending(_)));
        if view.field.text().is_empty()
            && view.attachments.is_empty()
            && view.cites.is_empty()
            && view.saving_images == 0
            && view.outgoing.is_empty()
        {
            chat.views.remove(&address);
        } else {
            // 保留尚未发出的草稿，重新打开时重新定位。
            *view = ChatView {
                field: std::mem::replace(&mut view.field, TextField::multiline()),
                attachments: std::mem::take(&mut view.attachments),
                cites: std::mem::take(&mut view.cites),
                next_cite_id: view.next_cite_id,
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
        let changed = {
            let Some(view) = self.agents.chat.views.get_mut(&loaded.address) else {
                return;
            };
            let target = loaded.attached.then_some(loaded.process);
            let session_id = loaded
                .source
                .as_ref()
                .map(|s| s.transcript.session().id.clone());
            let same_session = view.target == target && view.session_id == session_id;
            if view.target != target || (view.session_id.is_some() && view.session_id != session_id)
            {
                view.restore_unsent(false);
                view.outgoing
                    .retain(|out| !matches!(out.stage, Stage::Sent(_)));
                view.picker = None;
                view.find = None;
                view.popup.close();
                view.catalog = Default::default();
                view.permissions = Default::default();
                view.request_earlier = false;
                view.tasks = TaskPanel::default();
            }
            view.session_path = loaded
                .source
                .as_ref()
                .map(|s| s.transcript.session().path.clone());
            view.session_id = session_id;
            let context = loaded
                .source
                .as_ref()
                .and_then(|s| s.transcript.codex_context_end());
            let tasks = loaded
                .source
                .as_ref()
                .map_or(&[][..], |s| s.transcript.tasks());
            let tasks_changed = tasks != view.tasks.rows;
            if tasks_changed {
                view.tasks.rows = tasks.to_vec();
                view.tasks.reveal = true;
                if tasks.is_empty() {
                    view.tasks = TaskPanel::default();
                }
            }
            let context_changed = view.catalog.observe_context(context);
            if context_changed || view.meta.permission != loaded.meta.permission {
                view.permissions.context_changed();
            }
            let changed = context_changed
                || tasks_changed
                || loaded.rows.is_some()
                || view.phase != loaded.phase
                || view.target != target
                || view.meta != loaded.meta;
            view.prepended = same_session
                && loaded
                    .source
                    .as_ref()
                    .is_some_and(|s| s.row_limit > view.row_limit);
            view.row_limit = loaded.source.as_ref().map_or(MAX_ROWS, |s| s.row_limit);
            view.truncated = loaded.source.as_ref().is_some_and(|s| {
                s.transcript.truncated() || s.transcript.items().len() > s.row_limit
            });
            view.source = loaded.source;
            view.phase = loaded.phase;
            view.target = target;
            view.meta = loaded.meta;
            if let Some(rows) = loaded.rows {
                view.replace_rows(rows);
                view.dirty_find();
                let kept: HashSet<usize> = (view.rows.iter())
                    .map(|row| Arc::as_ptr(&row.item) as usize)
                    .collect();
                view.layouts.retain(|key, _| kept.contains(key));
                view.body_layouts.retain(|key, _| kept.contains(key));
                view.row_tops.retain(|key, _| kept.contains(key));
                if view
                    .selection
                    .as_ref()
                    .is_some_and(|sel| !kept.contains(&sel.row_key))
                {
                    view.selection = None;
                }
                if view
                    .cite_flash
                    .as_ref()
                    .is_some_and(|f| !kept.contains(&f.row_key))
                {
                    view.cite_flash = None;
                }
                view.open.retain(|&key| {
                    let owner = turns::key_owner(key);
                    owner == 0 || kept.contains(&owner)
                });
                view.settle_outgoing(Instant::now(), true);
            }
            changed
        };
        if loaded.attached {
            self.load_chat_catalog(&loaded.address, false);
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
        if view.permissions.dialog.is_some() {
            return false;
        }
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
        self.submit_chat_with_interrupt(false);
    }

    fn submit_chat_with_interrupt(&mut self, interrupt: bool) {
        if self
            .shown_chat_view()
            .is_some_and(|v| v.permissions.dialog.is_some())
        {
            return;
        }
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
        if view.editing_rewind.is_some() {
            if view.has_sendable_draft() {
                self.submit_chat_edit(&address);
            }
            return;
        }
        if !view.has_sendable_draft() {
            return;
        }
        if view.attachments.is_empty() && view.cites.is_empty() && text == "/rewind" {
            view.field.set_text("");
            view.popup.close();
            self.open_chat_rewind(&address, None);
            return;
        }
        if view.attachments.is_empty()
            && view.cites.is_empty()
            && self
                .chat_agent(&address)
                .is_some_and(|agent| composer::terminal_command(agent, &text))
        {
            if self.open_agent_command(&address, &text)
                && let Some(view) = self.agents.chat.views.get_mut(&address)
            {
                view.field.remember();
                view.field.set_text("");
                view.popup.close();
            }
            return;
        }
        self.enqueue_chat(&address, text, true, interrupt);
    }

    /// 快捷建议不取走正在编辑的草稿、引用和附件。
    fn enqueue_chat(&mut self, address: &str, text: String, from_field: bool, interrupt: bool) {
        if self
            .agents
            .chat
            .active_job
            .as_ref()
            .is_some_and(|job| job.owns(address))
            || !self.chat_can_send(address)
        {
            return;
        }
        let cwd = self.chat_cwd(address);
        let Some(view) = self.agents.chat.views.get_mut(address) else {
            return;
        };
        let (attachments, cites) = if from_field {
            view.field.remember();
            view.field.set_text("");
            view.attachment_start = 0;
            view.active_cite_note = None;
            (
                std::mem::take(&mut view.attachments),
                std::mem::take(&mut view.cites),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        for c in &cites {
            if view.cite_hints.len() >= 32 {
                view.cite_hints.clear();
            }
            view.cite_hints.insert(
                c.text.trim().to_owned(),
                (c.prefix.clone(), c.suffix.clone(), c.occ),
            );
        }
        let display_text = format_cites_and_body(&cites, &text);
        let payload = format_outgoing_payload(&text, &cites, &attachments, cwd.as_deref());
        let ahead = view
            .outgoing
            .iter()
            .filter(|out| out.text == display_text)
            .count();
        view.outgoing.push(Outgoing {
            seen: view.count(&display_text) + ahead,
            seen_users: view.user_count() + view.outgoing.len(),
            text: display_text,
            attachment_names: attachments.iter().map(|a| a.name.clone()).collect(),
            payload,
            attachments,
            cites,
            stage: if interrupt {
                Stage::Interrupt
            } else {
                Stage::Waiting
            },
        });
        view.note = None;
        view.stick = true;
        view.popup.close();
        self.pump_chat(address);
        self.reset_blink();
        self.request_redraw();
    }

    pub(crate) fn chat_busy(&self, address: &str) -> bool {
        self.agents_hub()
            .borrow()
            .registry()
            .get(address)
            .is_none_or(|t| matches!(t.state(), State::Working | State::Blocked(_)))
    }

    /// 只有请求已入队时才允许清空输入框中的斜杠命令。
    fn send_chat_command(&mut self, address: &str, command: &str) -> bool {
        let command = command.trim();
        if command.is_empty()
            || self.chat_busy(address)
            || (command == "/compact"
                && !self
                    .chat_agent(address)
                    .is_some_and(controls::compact_supported))
        {
            return false;
        }
        let Some(id) = self.send_chat_action(
            address,
            RpcRequest::Send {
                terminal: address.to_owned(),
                text: command.to_owned(),
            },
        ) else {
            return false;
        };
        if ["/model ", "/effort ", "/thinking ", "/switch "]
            .iter()
            .any(|prefix| command.starts_with(prefix))
            && let Some(view) = self.agents.chat.views.get_mut(address)
        {
            view.catalog.requested(id, command);
        }
        true
    }

    fn send_chat_action(&mut self, address: &str, request: RpcRequest) -> Option<RequestId> {
        if !self.chat_can_send(address) {
            return None;
        }
        let id = self
            .agents_hub()
            .borrow_mut()
            .request(self.link.key, request);
        let view = self.agents.chat.views.get_mut(address)?;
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
        id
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
        if (view.outgoing.iter()).any(|out| {
            matches!(
                out.stage,
                Stage::Sending(_) | Stage::Snapshot(_) | Stage::Stopping(_) | Stage::Settling(_)
            )
        }) {
            return;
        }
        let Some(at) = (view.outgoing.iter()).position(|out| {
            matches!(
                out.stage,
                Stage::Waiting | Stage::Interrupt | Stage::SnapshotReady
            )
        }) else {
            return;
        };
        // 中断只针对按下快捷键时的进程。等待 Esc 的 RPC 应答后再留出 CLI 收尾的时间。
        if view.outgoing[at].stage == Stage::Interrupt {
            let working = self
                .agents_hub()
                .borrow()
                .registry()
                .get(address)
                .is_some_and(|t| t.state() == State::Working);
            if working {
                let id = self.send_chat_action(
                    address,
                    RpcRequest::Keys {
                        terminal: address.to_owned(),
                        keys: vec!["esc".to_owned()],
                    },
                );
                let v = self.agents.chat.views.get_mut(address).unwrap();
                if let Some(id) = id {
                    v.outgoing[at].stage = Stage::Stopping(id);
                } else {
                    v.restore_unsent(false);
                }
            } else {
                self.agents.chat.views.get_mut(address).unwrap().outgoing[at].stage =
                    Stage::Waiting;
                self.pump_chat(address);
            }
            return;
        }
        // 异步等待发送前快照，避免 agent 已经改写文件才开始拍摄。快照失败不阻止普通发送。
        if view.outgoing[at].stage == Stage::Waiting
            && let Some(store) = self.agents_hub().borrow().checkpoints()
            && let Some(cwd) = self.chat_cwd(address)
            && let Some(proxy) = self.link.proxy.clone()
            && let Some(scope) = view.checkpoint_scope(address)
        {
            let address = address.to_owned();
            let seq = self.agents.chat.next_rewind_seq;
            self.agents.chat.next_rewind_seq += 1;
            self.agents.chat.views.get_mut(&address).unwrap().outgoing[at].stage =
                Stage::Snapshot(seq);
            winc_editor::background::spawn_blocking(move || {
                let _ = store.snapshot_for_session(&cwd, scope);
                let _ = proxy.send_event(UserEvent::ChatSnapshotReady { address, seq });
            });
            return;
        }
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

    pub(crate) fn chat_snapshot_ready(&mut self, address: &str, seq: u64) {
        if let Some(view) = self.agents.chat.views.get_mut(address)
            && let Some(out) = view
                .outgoing
                .iter_mut()
                .find(|o| o.stage == Stage::Snapshot(seq))
        {
            out.stage = Stage::SnapshotReady;
            self.pump_chat(address);
        }
    }

    /// 处理发送消息的应答；`id` 不是发送消息的请求时返回 `false`。
    pub(super) fn receive_chat_response(
        &mut self,
        id: RequestId,
        result: &Result<winc_agent::RpcResponse, String>,
    ) -> bool {
        if self.permission_response(id, result) || self.receive_rewind_action_response(id, result) {
            return true;
        }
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
                if let Some(v) = self.agents.chat.views.get_mut(&address)
                    && let Some(out) = v
                        .outgoing
                        .iter_mut()
                        .find(|o| o.stage == Stage::Stopping(id))
                {
                    if result.is_ok() {
                        out.stage = Stage::Settling(Instant::now() + Duration::from_millis(300));
                    } else {
                        v.restore_unsent(false);
                    }
                }
                if let Err(error) = result
                    && let Some(view) = self.agents.chat.views.get_mut(&address)
                {
                    view.catalog.failed(id);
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
        if self.permission_key(key) || rewind::handle_dialog_key(self, key) {
            return true;
        }
        if self.shown_chat_view().is_some_and(|v| v.picker.is_some()) {
            return self.chat_picker_key(key);
        }
        if let Some(v) = self.shown_chat_view_mut()
            && v.find.is_some()
        {
            match key {
                Key::Named(NamedKey::Escape) => v.find = None,
                Key::Named(NamedKey::Enter) => self.find_in_chat(Some(shift)),
                _ => return false,
            }
            self.request_redraw();
            return true;
        }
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
                    if let Some(v) = self.agents.chat.views.get_mut(&address)
                        && v.popup.kind == composer::PopupKind::Slash
                    {
                        v.popup.move_selection(!shift);
                        self.request_redraw();
                    } else {
                        self.accept_chat_popup_item(&address, selected);
                    }
                    return true;
                }
                Key::Named(NamedKey::Enter) => {
                    self.accept_chat_popup_item(&address, selected);
                    return true;
                }
                _ => {}
            }
        }
        if matches!(key, Key::Named(NamedKey::Escape)) {
            let edit_addr = self.shown_chat().and_then(|(_, address)| {
                let view = self.agents.chat.views.get(&address)?;
                view.editing_rewind.is_some().then_some(address)
            });
            let handled = self.shown_chat().is_some_and(|(_, address)| {
                let Some(view) = self.agents.chat.views.get_mut(&address) else {
                    return false;
                };
                view.selection.take().is_some() || view.active_cite_note.take().is_some()
            });
            if handled {
                self.request_redraw();
                return true;
            }
            if let Some(address) = edit_addr {
                self.cancel_chat_edit(&address);
                return true;
            }
            if let Some(v) = self.shown_chat_view_mut()
                && std::mem::take(&mut v.expanded)
            {
                self.request_redraw();
                return true;
            }
        }
        let note_focused = self
            .shown_chat_view()
            .is_some_and(|v| v.active_cite_note.is_some());
        if note_focused {
            match key {
                Key::Named(NamedKey::Enter) => {
                    self.submit_chat();
                    return true;
                }
                Key::Named(NamedKey::Tab) => {
                    if let Some(view) = self.shown_chat_view_mut() {
                        view.active_cite_note = None;
                    }
                    self.reset_blink();
                    self.request_redraw();
                    return true;
                }
                _ => return false,
            }
        }
        match key {
            Key::Named(NamedKey::Enter)
                if shift || (!cmd && self.shown_chat_view().is_some_and(|v| v.expanded)) =>
            {
                self.edit_field(composer::newline)
            }
            Key::Named(NamedKey::Enter) => self.submit_chat_with_interrupt(
                cmd && self.shown_chat_view().is_some_and(|v| !v.expanded),
            ),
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
        let (x, y) = self.pointer.mouse;
        if self.agents.chat.rewind_dialog.is_some() {
            return;
        }
        if let Some(view) = self.shown_chat_view_mut() {
            if let Some(d) = &mut view.permissions.dialog {
                d.scroll = (d.scroll + dy).clamp(0., d.max_scroll);
                self.request_redraw();
                return;
            }
            if let Some(p) = &mut view.picker
                && p.bounds.contains(x, y)
            {
                p.scroll = (p.scroll + dy).clamp(0., p.max_scroll);
                p.reveal = false;
                self.request_redraw();
                return;
            }
            if view.tasks.bounds.contains(x, y) && !view.tasks.folded && !view.tasks.hidden {
                view.tasks.scroll = (view.tasks.scroll + dy).clamp(0., view.tasks.max_scroll);
                self.request_redraw();
                return;
            }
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
        if !matches!(
            part,
            ChatPart::PopupItem(_) | ChatPart::Commands | ChatPart::History
        ) && let Some(view) = self.agents.chat.views.get_mut(address)
        {
            view.popup.close();
        }
        if part == ChatPart::ReviewPrompt
            || self
                .agents
                .chat
                .views
                .get(address)
                .is_some_and(|v| v.permissions.dialog.is_some())
        {
            self.permission_click(address, part);
            return;
        }
        let mouse_x = self.pointer.mouse.0;
        if !matches!(part, ChatPart::FindField | ChatPart::FindStep(_))
            && let Some(v) = self.agents.chat.views.get_mut(address)
        {
            v.find = None;
        }
        use picker::Kind;
        match part {
            ChatPart::PickerRow(index) => self.choose_chat_entry(address, index),
            ChatPart::PickerSurface | ChatPart::FindClose => {}
            ChatPart::FindStep(previous) => self.find_in_chat(Some(previous)),
            ChatPart::FindField => {
                if let Some(f) = self.shown_chat_view_mut().and_then(|v| v.find.as_mut()) {
                    f.field.set_caret(f.field.view.position_at(mouse_x), false);
                }
                self.set_focus(Focus::AgentChat);
                self.reset_blink();
            }
            ChatPart::MoreModels | ChatPart::Compact => {
                let Some(v) = self.agents.chat.views.get_mut(address) else {
                    return;
                };
                if v.picker.take().is_none() {
                    return;
                }
                if part == ChatPart::MoreModels {
                    if let Some(cmd) = self.chat_agent(address).and_then(controls::model_command) {
                        self.open_agent_command(address, cmd);
                    }
                } else {
                    self.send_chat_command(address, "/compact");
                }
            }
            ChatPart::Send => self.submit_chat(),
            ChatPart::Stop => self.interrupt_agent(address),
            ChatPart::PermissionSurface
            | ChatPart::PermissionOption(_)
            | ChatPart::PermissionClose
            | ChatPart::PermissionCancel
            | ChatPart::PermissionSubmit
            | ChatPart::PermissionRetry
            | ChatPart::PermissionExpand
            | ChatPart::PermissionTerminal
            | ChatPart::ReviewPrompt => {}
            ChatPart::TasksSurface => {}
            ChatPart::ToggleTasks | ChatPart::HideTasks | ChatPart::FoldTasks => {
                if let Some(view) = self.agents.chat.views.get_mut(address) {
                    let tasks = &mut view.tasks;
                    if part == ChatPart::FoldTasks {
                        tasks.folded = !tasks.folded;
                    } else {
                        tasks.hidden = part == ChatPart::HideTasks || !tasks.hidden;
                        if !tasks.hidden {
                            tasks.folded = false;
                        }
                    }
                    tasks.reveal = true;
                }
            }
            ChatPart::Earlier => {
                if let Some(view) = self.agents.chat.views.get_mut(address)
                    && view.truncated
                    && !view.request_earlier
                {
                    view.stick = false;
                    view.request_earlier = true;
                    self.agents.chat.next = None;
                }
            }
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
            ChatPart::OpenChange(row, file) => self.open_chat_change(address, row, file),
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
            ChatPart::Reply(index) => self.reply_chat_message(address, index),
            ChatPart::QuoteSelection => self.quote_chat_selection(address),
            ChatPart::CopySelection => {
                let text = self.agents.chat.views.get_mut(address).and_then(|view| {
                    let text = view.selected_message_text()?;
                    view.selection = None;
                    Some(text)
                });
                if let Some(text) = text {
                    self.set_clipboard(text, false);
                }
            }
            ChatPart::RemoveCite(id) => {
                if let Some(view) = self.agents.chat.views.get_mut(address) {
                    view.remove_cite(id);
                }
            }
            ChatPart::FocusCiteNote(id) => {
                let mouse = self.pointer.mouse;
                if let Some(view) = self.agents.chat.views.get_mut(address) {
                    view.selection = None;
                    view.active_cite_note = Some(id);
                    if let Some(cite) = view.cites.iter_mut().find(|c| c.id == id) {
                        let pos = cite.note.view.position_at_point(mouse.0, mouse.1);
                        cite.note.set_caret(pos, false);
                    }
                }
                self.set_focus(Focus::AgentChat);
                self.reset_blink();
            }
            ChatPart::JumpCite(row_index, cite_index) => {
                self.jump_chat_cite(address, row_index, cite_index);
            }
            ChatPart::EditResend(index) => self.start_chat_edit(address, index),
            ChatPart::CancelEdit => self.cancel_chat_edit(address),
            ChatPart::OpenRewind(focus) => self.open_chat_rewind(address, focus),
            ChatPart::RewindSelectPoint(index) => self.select_rewind_point(index),
            ChatPart::RewindSelectMode(mode) => self.select_rewind_mode(mode),
            ChatPart::RewindConfirm => self.confirm_chat_rewind(),
            ChatPart::RewindCancel => self.close_rewind_dialog(),
            ChatPart::RewindCard => {}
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
            ChatPart::OpenAttachment(index) => {
                if let Some(path) = self
                    .agents
                    .chat
                    .views
                    .get(address)
                    .and_then(|v| v.attachments.get(index))
                    .map(|a| a.path.clone())
                    && !winc_backend::fs::is_dir(&path)
                {
                    self.open_path(&path);
                }
            }
            ChatPart::RemoveAttachment(index) => {
                if let Some(view) = self.agents.chat.views.get_mut(address)
                    && index < view.attachments.len()
                {
                    view.attachments.remove(index);
                }
            }
            ChatPart::Commands => self.toggle_chat_picker(address, Kind::Commands),
            ChatPart::History => self.toggle_chat_picker(address, Kind::History),
            ChatPart::ModelMenu => self.toggle_chat_picker(address, Kind::Model),
            ChatPart::EffortMenu => self.toggle_chat_picker(address, Kind::Effort),
            ChatPart::PermissionMenu if self.chat_agent(address) == Some(ChatAgent::Codex) => {
                self.open_permissions(address);
            }
            ChatPart::PermissionMenu => {
                self.open_chat_toolbar_menu(
                    address,
                    MenuTarget::ChatPermission(address.to_owned()),
                    mouse_x,
                );
            }
            ChatPart::ContextMenu
                if self
                    .chat_agent(address)
                    .is_some_and(controls::compact_supported) =>
            {
                self.send_chat_command(address, "/compact");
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
                        self.enqueue_chat(address, suggestion.prompt, false, false);
                    }
                }
            }
            ChatPart::PopupItem(index) => self.accept_chat_popup_item(address, index),
        }
        self.request_redraw();
    }

    /// 点击消息底部的「回复」按钮，将该消息摘录作为引用加入输入框。
    fn reply_chat_message(&mut self, address: &str, index: usize) {
        let limit = {
            let Some(view) = self.agents.chat.views.get_mut(address) else {
                return;
            };
            let Some(row) = view.rows.get(index) else {
                return;
            };
            let (role, text) = match &*row.item {
                ChatItem::User(text) => (CiteRole::User, text.clone()),
                ChatItem::Assistant(text) => (CiteRole::Assistant, text.clone()),
                _ => return,
            };
            let id = view.alloc_cite_id();
            let Some(cite) = make_cite_from_message(id, role, &text) else {
                return;
            };
            let ok = view.push_cite(cite);
            view.selection = None;
            !ok
        };
        if limit {
            self.notify(
                crate::app::NoticeKind::Warning,
                t!("agents-chat-cites-limit", count = MAX_CITES),
            );
        }
        self.set_focus(Focus::AgentChat);
        self.reset_blink();
    }

    /// 是否正在聊天消息里拖动划词选择文字。
    pub(crate) fn selecting_chat_text(&self) -> bool {
        matches!(self.pointer.drag, crate::app::Drag::AgentChatText)
    }

    /// 点击划词浮动条的「引用回复」，把选区文字加入输入框引用卡片。
    fn quote_chat_selection(&mut self, address: &str) {
        let limit = {
            let Some(view) = self.agents.chat.views.get_mut(address) else {
                return;
            };
            let Some(sel) = view.selection.take() else {
                return;
            };
            let range = sel.range();
            let id = view.alloc_cite_id();
            let Some(layout) = view
                .body_layouts
                .get(&sel.row_key)
                .or_else(|| view.layouts.get(&sel.row_key))
            else {
                return;
            };
            let Some(cite) = make_cite_from_range(id, layout.plain_text(), range) else {
                return;
            };
            !view.push_cite(cite)
        };
        if limit {
            self.notify(
                crate::app::NoticeKind::Warning,
                t!("agents-chat-cites-limit", count = MAX_CITES),
            );
        }
        self.set_focus(Focus::AgentChat);
        self.reset_blink();
    }

    /// 点击用户气泡内的引用卡片，滚动回源消息并高亮闪烁对应片段。
    fn jump_chat_cite(&mut self, address: &str, row_index: usize, cite_index: usize) {
        let missing = {
            let Some(view) = self.agents.chat.views.get_mut(address) else {
                return;
            };
            let Some(row) = view.rows.get(row_index) else {
                return;
            };
            let ChatItem::User(raw) = &*row.item else {
                return;
            };
            let (quotes, _) = split_user_cites(raw);
            let Some(quote) = quotes.get(cite_index) else {
                return;
            };
            let mut found = None;
            let (hint_prefix, hint_suffix, hint_occ) = view
                .cite_hints
                .get(quote.trim())
                .map(|(p, s, o)| (p.as_str(), s.as_str(), *o))
                .or_else(|| {
                    view.cites
                        .iter()
                        .find(|c| c.text.trim() == quote.trim())
                        .map(|c| (c.prefix.as_str(), c.suffix.as_str(), c.occ))
                })
                .unwrap_or(("", "", 0));
            // 从当前消息向前寻找最近一条包含该引用的历史消息。
            for i in (0..row_index).rev() {
                let target_item = &view.rows[i].item;
                if !matches!(&**target_item, ChatItem::User(_) | ChatItem::Assistant(_)) {
                    continue;
                }
                let target_key = Arc::as_ptr(target_item) as usize;
                let Some(layout) = view
                    .body_layouts
                    .get(&target_key)
                    .or_else(|| view.layouts.get(&target_key))
                else {
                    continue;
                };
                if let Some(range) = locate_cite_in_plain(
                    layout.plain_text(),
                    quote,
                    hint_prefix,
                    hint_suffix,
                    hint_occ,
                ) {
                    let local_y = layout.range_top(range.clone()).unwrap_or(0.0);
                    found = Some((i, target_key, range, local_y));
                    break;
                }
            }
            if let Some((index, target_key, range, local_y)) = found {
                if !view.row_tops.contains_key(&target_key) && view.reveal_row(index) {
                    view.stick = false;
                    view.pending_jump = Some((target_key, local_y));
                } else if let Some(&(block_top, _)) = view.row_tops.get(&target_key) {
                    let target_y = block_top + local_y - (view.list.h * 0.35).max(0.0);
                    view.scroll_to(target_y);
                }
                view.cite_flash = Some(CiteFlash {
                    row_key: target_key,
                    range,
                    started: Instant::now(),
                });
                false
            } else {
                true
            }
        };
        if missing {
            self.notify(crate::app::NoticeKind::Info, t!("agents-chat-cite-missing"));
        }
    }

    /// 鼠标在聊天视图消息区按下：命中文字时开始划词选择，支持双击选词、三击选行。
    pub(in crate::app) fn press_chat_text(&mut self, x: f32, y: f32) {
        let count = self.click_count(x, y);
        let Some((_, address)) = self.shown_chat() else {
            return;
        };
        let Some(view) = self.agents.chat.views.get_mut(&address) else {
            return;
        };
        if !view.list.contains(x, y) {
            view.selection = None;
            return;
        }
        let hit = view.painted_rows.iter().rev().find_map(|painted| {
            if !painted.clip.contains(x, y) {
                return None;
            }
            let layout = view.layout_for_row(painted.row_key, painted.is_body_layout)?;
            let lx = x - painted.origin.0;
            let ly = y - painted.origin.1;
            if !layout.point_over_text(lx, ly) {
                return None;
            }
            let byte = layout.hit_test(lx, ly)?;
            Some((*painted, byte, layout))
        });
        if let Some((painted, byte, layout)) = hit {
            let (anchor, head, mode) = match count {
                2 => {
                    let range = layout.word_range(byte);
                    (range.start, range.end, SelectMode::Word(range))
                }
                3 => {
                    let range = layout.line_range(byte);
                    (range.start, range.end, SelectMode::Line(range))
                }
                _ => (byte, byte, SelectMode::Char),
            };
            view.selection = Some(ChatSelection {
                row_key: painted.row_key,
                row_index: painted.index,
                role: painted.role,
                anchor,
                head,
                mode,
            });
            view.active_cite_note = None;
            self.pointer.drag = crate::app::Drag::AgentChatText;
        } else {
            view.selection = None;
        }
    }

    /// 拖动划词选择聊天消息文字。
    pub(in crate::app) fn drag_chat_text(&mut self, x: f32, y: f32) {
        let Some((_, address)) = self.shown_chat() else {
            return;
        };
        let Some(view) = self.agents.chat.views.get_mut(&address) else {
            return;
        };
        let Some(mut sel) = view.selection.clone() else {
            return;
        };
        if view.list.h > 48.0 {
            if y < view.list.y + 24.0 {
                view.scroll_to(view.scroll - 18.0);
            } else if y > view.list.bottom() - 24.0 {
                view.scroll_to(view.scroll + 18.0);
            }
        }
        let Some(painted) = view
            .painted_rows
            .iter()
            .find(|p| p.row_key == sel.row_key)
            .copied()
        else {
            return;
        };
        let Some(layout) = view.layout_for_row(painted.row_key, painted.is_body_layout) else {
            return;
        };
        let lx = x - painted.origin.0;
        let ly = y - painted.origin.1;
        let raw_byte = if ly < 0.0 {
            0
        } else if ly > layout.height {
            layout.plain_text().len()
        } else {
            layout.hit_test(lx, ly).unwrap_or(sel.head)
        };
        sel.head = match &sel.mode {
            SelectMode::Char => raw_byte,
            SelectMode::Word(_) => {
                let word = layout.word_range(raw_byte);
                if raw_byte >= sel.anchor {
                    word.end
                } else {
                    word.start
                }
            }
            SelectMode::Line(_) => {
                let line = layout.line_range(raw_byte);
                if raw_byte >= sel.anchor {
                    line.end
                } else {
                    line.start
                }
            }
        };
        view.selection = Some(sel);
        self.request_redraw();
    }

    /// 指针是否悬停在聊天视图的可选择文字上（用于切换文本指针）。
    pub(in crate::app) fn over_chat_text(&self, x: f32, y: f32) -> bool {
        let Some(view) = self.shown_chat_view() else {
            return false;
        };
        if !view.list.contains(x, y) {
            return false;
        }
        view.painted_rows.iter().any(|painted| {
            if !painted.clip.contains(x, y) {
                return false;
            }
            view.layout_for_row(painted.row_key, painted.is_body_layout)
                .is_some_and(|layout| {
                    layout.point_over_text(x - painted.origin.0, y - painted.origin.1)
                })
        })
    }

    /// 断开连接后旧请求不会再有应答，重连也可能从同一个请求号重新计数。
    pub(super) fn disconnect_chat(&mut self) {
        self.disconnect_rewind();
        let chat = &mut self.agents.chat;
        chat.job = None;
        chat.pending_actions.clear();
        chat.rewind_dialog = None;
        for view in chat.views.values_mut() {
            if view
                .outgoing
                .iter()
                .any(|out| matches!(out.stage, Stage::Sending(_)))
            {
                view.note = Some(t!("agents-chat-send-unsure").to_owned());
            }
            view.restore_unsent(true);
            view.catalog = Default::default();
            view.picker = None;
            view.permissions = Default::default();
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
        let earlier = std::mem::take(&mut view.request_earlier);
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
            earlier,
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

    #[test]
    fn interrupt_then_send_waits_for_ack_and_checks_the_target_again() {
        use winc_agent::{RpcRequest, RpcResponse};
        let dir = tempfile::tempdir().unwrap();
        let mut app = crate::app::snapshot::agents::chat_app(false, dir.path());
        let hub = app.agents_hub();
        hub.borrow_mut().simulate_replies = true;
        app.edit_field(|f| f.insert("下一条"));
        app.chat_key(&Key::Named(NamedKey::Enter), true, false);
        let id = hub.borrow().sent_requests_for_test().len() as RequestId;
        assert!(
            matches!(hub.borrow().sent_requests_for_test().last(),Some(RpcRequest::Keys{keys,..}) if keys==&["esc"])
        );
        app.receive_chat_response(id, &Ok(RpcResponse::Ok));
        assert!(matches!(
            app.shown_chat_view().unwrap().outgoing[0].stage,
            Stage::Settling(_)
        ));
        let mut term = hub.borrow().registry().get("t66").unwrap().clone();
        term.foreground.as_mut().unwrap().pid = Some(4343);
        hub.borrow_mut().replace_for_test(vec![term], 5);
        app.agent_chat_tick(Instant::now() + Duration::from_secs(1));
        assert_eq!(app.shown_chat_view().unwrap().field.text(), "下一条");
        assert_eq!(hub.borrow().sent_requests_for_test().len() as RequestId, id);
    }

    fn said(text: &str) -> Row {
        Row {
            item: Arc::new(ChatItem::User(text.into())),
            doc: None,
            meta: ItemMeta::default(),
        }
    }

    fn out(text: &str, seen: usize, stage: Stage) -> Outgoing {
        Outgoing {
            text: text.into(),
            attachment_names: Vec::new(),
            payload: text.into(),
            attachments: Vec::new(),
            cites: Vec::new(),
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
                meta: ItemMeta::default(),
            },
            Row {
                item: Arc::new(ChatItem::Thinking("再想想".into())),
                doc: None,
                meta: ItemMeta::default(),
            },
            Row {
                item: Arc::new(ChatItem::Assistant("后半".into())),
                doc: None,
                meta: ItemMeta::default(),
            },
        ];
        let all = blocks(&rows, true, |_| false);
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
                    cites: Vec::new(),
                    seen: 0,
                    seen_users: 1,
                    stage: Stage::Sent(now),
                },
                Outgoing {
                    text: "看这张图".into(),
                    attachment_names: vec!["notes.rs".into()],
                    payload: "@notes.rs\n看这张图".into(),
                    attachments: Vec::new(),
                    cites: Vec::new(),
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

    #[test]
    fn failed_send_restores_cites_and_notes() {
        let mut note = TextField::default();
        note.set_text("这里改下");
        let cite = ChatCite {
            id: 1,
            text: "原始段落".into(),
            prefix: String::new(),
            suffix: String::new(),
            occ: 0,
            note,
        };
        let mut view = ChatView {
            outgoing: vec![Outgoing {
                text: "> 原始段落\n\n这里改下".into(),
                attachment_names: Vec::new(),
                payload: "> 原始段落\n\n这里改下".into(),
                attachments: Vec::new(),
                cites: vec![cite],
                seen: 0,
                seen_users: 1,
                stage: Stage::Sending(9),
            }],
            ..ChatView::default()
        };
        view.restore_unsent(true);
        assert_eq!(view.cites.len(), 1);
        assert_eq!(view.cites[0].text, "原始段落");
        assert_eq!(view.cites[0].note.text(), "这里改下");
    }
}
