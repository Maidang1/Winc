//! Agent 看板与 `hc` 终端的窗口级状态、目标模型和生命周期接入。
//!
//! 进程内只有一份 [`Hub`]（由 `crate::winc::Shared::agents` 持有），各窗口只在界面上读取
//! 其中的快照和连接状态，不各自保存 agent 状态。

pub(crate) mod board;
pub(crate) mod changes;
pub(crate) mod chat;
pub(crate) mod derived;
pub(crate) mod hub;
pub(crate) mod input;
pub(crate) mod list;
pub(crate) mod machines;
pub(crate) mod open;
pub(crate) mod ownership;
pub(crate) mod session;
pub(crate) mod spaces;
mod split;
pub(crate) mod swipe;
pub(crate) mod tint;
pub(crate) mod work;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use winc_agent::{RequestId, SeenKey, SeenMap};
use winc_editor::DocumentId;
use winc_layout::SidebarView;

use crate::field::TextField;

use super::App;

pub(crate) use hub::Hub;
pub(crate) use open::AgentLaunchItem;

/// 侧栏 Agent 列表可见时刷新「已用时间」文字的间隔。
pub(crate) const ELAPSED_TICK: Duration = Duration::from_secs(60);

/// 侧栏 Agent 列表的过滤范围（由底栏圆点决定）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum AgentScope {
    /// 当前打开的本机工作区。
    #[default]
    CurrentWorkspace,
    /// 所有本机工作区、远端工作区与远端主机分组。
    All,
    /// 某个已固定的 HC 远端工作区。
    RemoteWorkspace(winc_config::HcWorkspace),
    /// 某台 HC 远端主机上的全部终端/agent。
    Machine(String),
}

/// 侧栏、底栏圆点、标签栏与路径行上登记的可点击目标。
///
/// 全部目标均保存终端地址（owned `String`）或语义标识，不保存树节点序号，
/// 避免按下与松开之间树结构变化导致打开错误的终端。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AgentTarget {
    /// 点击侧栏头部的「N 个等你处理」，列出它们。
    WaitingList,
    /// 点击任务左侧的箭头，折叠或展开它的子 agent。
    ToggleFold {
        /// 任务的终端地址。
        address: String,
        /// 任务的创建时间，与地址一起构成折叠记录的键。
        created_ms: u64,
        /// 点击后是否折叠。
        fold: bool,
    },
    /// 点击侧栏的命令框，打开命令面板。
    Command,
    /// 点击分段控件，切到 Agent 或文件列表。
    ShowList(SidebarView),
    /// 从搜索、提交等临时页面返回之前的列表。
    BackToList,
    /// 切换「只看改动的文件」。
    ChangedOnly,
    /// 打开「只看改动的文件」中的一个文件。
    OpenChanged(PathBuf),
    /// 点击底栏的「⋯」，列出放不下的工作区。
    MoreSpaces,
    /// 点击底栏的设置按钮。
    Settings,
    /// 点击会话路径行右端的「⋯」。
    SessionMenu(String),
    /// 把会话切到对话（`chat` 为 `true`）或终端。
    SessionView {
        /// 会话的终端地址。
        address: String,
        /// 是否切到对话。
        chat: bool,
    },
    /// 点击侧栏顶部的「任务看板」入口。
    OpenBoards,
    /// 搜索会话与归档，即使没有打开中的会话也可用。
    OpenHistory,
    /// 定位未读结果，按下到松开期间不跟随列表重排。
    OpenUnread(String, u64),
    /// 点击会话面包屑中的看板名称跳回任务看板。
    OpenBoardCard {
        board_id: String,
        card_id: Option<String>,
    },
    /// 点击任务看板内部控件。
    Board(board::BoardPart),
    /// 点击聊天视图中的按钮。
    Chat {
        /// 会话的终端地址。
        address: String,
        /// 点了哪个按钮。
        part: chat::ChatPart,
    },
    /// 展开或收起指定分组下的「已退出 N」折叠项。
    ToggleExited(String),
    /// 点击顶栏的「改动 +X -Y」标签。
    ChangesTab,
    /// 点击标签栏右端的「并排」按钮。
    ToggleSplit,
    /// 打开「启动 agent」菜单。
    LaunchMenu,
    /// 点击空态键帽直接启动指定 agent 命令；`command` 为空时退回打开启动菜单。
    LaunchCommand {
        /// 界面显示名称（用于悬停提示与状态文案）。
        label: String,
        /// 传给 [`App::launch_agent`] 的命令；未探测到可用命令时为空串。
        command: String,
    },
    /// 重新检查 `hc` 可执行文件或立即重连。
    Recheck,
    /// 点击代表某个本机工作区的圆点。
    Workspace(PathBuf),
    /// 点击最左边的「所有工作区」圆点。
    Overview,
    /// 点击底栏的「+」，添加工作区或主机。
    OpenFolder,
    /// 点击侧栏中的某个 agent 项（必要时先切工作区再打开）。
    OpenAgent {
        /// 该 agent 所属的工作区根目录；`None` 表示当前窗口或远端。
        root: Option<PathBuf>,
        /// 目标终端地址。
        address: String,
    },
    /// 点击代表某个 HC 远端机器的圆点。
    Machine(String),
    /// 点击代表某个已固定 HC 远端工作区的圆点。
    HcWorkspace(winc_config::HcWorkspace),
}

impl AgentTarget {
    /// 计算稳定的悬停标识（用于 `Hover::Agent(u64)` 保持 `Copy`）。
    pub(crate) fn key(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mix = |h: &mut u64, bytes: &[u8]| {
            for &b in bytes {
                *h ^= u64::from(b);
                *h = h.wrapping_mul(0x0100_0000_01b3);
            }
        };
        match self {
            Self::WaitingList => mix(&mut h, b"waiting"),
            Self::ToggleFold {
                address,
                created_ms,
                ..
            } => {
                mix(&mut h, b"fold:");
                mix(&mut h, address.as_bytes());
                mix(&mut h, &created_ms.to_le_bytes());
            }
            Self::Command => mix(&mut h, b"command"),
            Self::ShowList(view) => {
                mix(&mut h, b"list:");
                mix(&mut h, &[u8::from(*view == SidebarView::Files)]);
            }
            Self::BackToList => mix(&mut h, b"back"),
            Self::ChangedOnly => mix(&mut h, b"changed-only"),
            Self::OpenChanged(path) => {
                mix(&mut h, b"changed:");
                mix(&mut h, path.to_string_lossy().as_bytes());
            }
            Self::MoreSpaces => mix(&mut h, b"more-spaces"),
            Self::Settings => mix(&mut h, b"settings"),
            Self::SessionMenu(a) => {
                mix(&mut h, b"session-menu:");
                mix(&mut h, a.as_bytes());
            }
            Self::SessionView { address, chat } => {
                mix(&mut h, b"session-view:");
                mix(&mut h, &[u8::from(*chat)]);
                mix(&mut h, address.as_bytes());
            }
            Self::OpenBoards => mix(&mut h, b"boards"),
            Self::OpenHistory => mix(&mut h, b"agent-history"),
            Self::OpenUnread(address, created_ms) => {
                mix(&mut h, b"agent-unread:");
                mix(&mut h, address.as_bytes());
                mix(&mut h, &created_ms.to_le_bytes());
            }
            Self::OpenBoardCard { board_id, card_id } => {
                mix(&mut h, b"board-card:");
                mix(&mut h, board_id.as_bytes());
                mix(&mut h, b"|");
                if let Some(cid) = card_id {
                    mix(&mut h, cid.as_bytes());
                }
            }
            Self::Board(part) => {
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut hasher = DefaultHasher::new();
                part.hash(&mut hasher);
                mix(&mut h, b"board:");
                mix(&mut h, &hasher.finish().to_le_bytes());
            }
            Self::Chat { address, part } => {
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut hasher = DefaultHasher::new();
                part.hash(&mut hasher);
                mix(&mut h, b"chat:");
                mix(&mut h, &hasher.finish().to_le_bytes());
                mix(&mut h, address.as_bytes());
            }
            Self::ToggleExited(k) => {
                mix(&mut h, b"exited:");
                mix(&mut h, k.as_bytes());
            }
            Self::ChangesTab => mix(&mut h, b"chg-tab"),
            Self::ToggleSplit => mix(&mut h, b"split"),
            Self::LaunchMenu => mix(&mut h, b"lmenu"),
            Self::LaunchCommand { label, command } => {
                mix(&mut h, b"lcmd:");
                mix(&mut h, label.as_bytes());
                mix(&mut h, b"|");
                mix(&mut h, command.as_bytes());
            }
            Self::Recheck => mix(&mut h, b"recheck"),
            Self::Workspace(p) => {
                mix(&mut h, b"ws:");
                mix(&mut h, p.to_string_lossy().as_bytes());
            }
            Self::Overview => mix(&mut h, b"overview"),
            Self::OpenFolder => mix(&mut h, b"open-folder"),
            Self::OpenAgent { root, address } => {
                mix(&mut h, b"open:");
                if let Some(p) = root {
                    mix(&mut h, p.to_string_lossy().as_bytes());
                }
                mix(&mut h, b"|");
                mix(&mut h, address.as_bytes());
            }
            Self::Machine(name) => {
                mix(&mut h, b"machine:");
                mix(&mut h, name.as_bytes());
            }
            Self::HcWorkspace(ws) => {
                mix(&mut h, b"hc-ws:");
                mix(&mut h, ws.machine.as_bytes());
                mix(&mut h, b"|");
                mix(&mut h, ws.path.as_bytes());
            }
        }
        h
    }
}

/// Agent 列表空态的动画状态，暂停或隐藏时保留当前相位与连接桥位置。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct EmptyArt {
    /// 当前键位周期内的进度（`0.0..1.0`）。
    pub(crate) phase: f32,
    /// 自动轮播当前指向的键位序号。
    pub(crate) cycle: usize,
    /// 微型旋转弧的圈数进度（`0.0..1.0`）。
    pub(crate) spin: f32,
    /// 连接桥顶部锚点的水平偏移（相对于舞台左沿，平滑追踪当前或悬停键位）。
    pub(crate) stem_x: Option<f32>,
    /// 幽灵主行里各槽位图标的当前不透明度（最多 3 个键位，用于交叉淡入）。
    pub(crate) icon_alpha: [f32; 3],
    /// 上一帧推进动画的时间；暂停时为 `None`。
    pub(crate) previous: Option<Instant>,
}

impl Default for EmptyArt {
    fn default() -> Self {
        Self {
            phase: 0.18,
            cycle: 0,
            spin: 0.0,
            stem_x: None,
            icon_alpha: [0.76, 0.0, 0.0],
            previous: None,
        }
    }
}

/// 每个窗口保存的 Agent 界面状态。
pub(crate) struct AgentState {
    /// 各会话的聊天视图。
    pub(crate) chat: chat::ChatState,
    /// 任务看板（Boards）界面状态。
    pub(crate) board: board::BoardUiState,
    /// 侧栏 Agent 列表当前的范围。
    pub(crate) scope: AgentScope,
    /// 本槽位绑定的远端范围（`RemoteWorkspace` 或 `Machine`）；本机工作区槽位为 `None`。
    pub(crate) slot_scope: Option<AgentScope>,
    /// 当前选中/正在查看的 agent 地址（附着过程中或切到改动标签时也保留）。
    pub(crate) current_address: Option<String>,
    /// 已展开「已退出 N」折叠的分组键集合。
    pub(crate) exited_open: HashSet<String>,
    /// 侧栏列表竖直滚动位置。
    pub(crate) sidebar_scroll: f32,
    /// 最近一帧绘制的侧栏列表滚动区域。
    pub(crate) sidebar_area: cpui_render::Rect,
    /// 最近一帧绘制的侧栏列表内容总高度。
    pub(crate) sidebar_content_h: f32,
    /// 最近一帧绘制的侧栏筛选输入框矩形。
    pub(crate) query_rect: cpui_render::Rect,
    /// 侧栏筛选输入框内容。
    pub(crate) group_edit: Option<(String, u64, String)>,
    pub(crate) query: TextField,
    /// 新打开窗口后待打开的 agent 地址。
    pub(crate) pending_open: Option<String>,
    /// 恢复现场后等待连接就绪再重新连接的 agent 地址。
    pub(crate) pending_restore: Vec<String>,
    /// 本窗口是否已向共享 [`Hub`] 注册。
    pub(crate) connected: bool,
    /// 下一次刷新用时文字的时刻；没有可见 agent 视图时为 `None`。
    pub(crate) next_elapsed_tick: Option<Instant>,
    /// 上一个完整帧里用时文字按哪个时刻写（毫秒）。
    pub(crate) painted_ms: u64,
    /// Agent 列表空态的动画状态，暂停时保留相位和连接桥位置。
    pub(crate) empty_art: EmptyArt,
    /// 下一次为正在运行的 agent 刷新改动行数的时刻，见 [`App::agent_changes_tick`]。
    pub(crate) next_changes_tick: Option<Instant>,
    /// 底栏工作区列表的缓存。
    pub(crate) spaces_cache: derived::Cache<Vec<spaces::Space>>,
    /// 侧栏分组的缓存。
    pub(crate) groups_cache: derived::Cache<Vec<crate::view::agents::sidebar::SidebarGroup>>,
    /// 已看过的已完成/已退出节点：`(地址, 创建时间) -> turn`。
    pub(crate) seen: SeenMap,
    /// 鼠标按下时捕获的地址绑定目标与起始坐标。
    pub(crate) pressed: Option<(AgentTarget, (f32, f32))>,
    /// 从侧栏拖出、已越过单击容差的会话。
    pub(crate) dragged_agent: Option<String>,
    /// 手动折叠（`true`）或展开过的任务；没有记录时按自动规则，见
    /// [`winc_layout::agents::list::flatten`]。
    pub(crate) fold: HashMap<SeenKey, bool>,
    /// 鼠标还在列表里时保持两行高的主任务：点开后标为已看，列表不跳动。
    pub(crate) held: HashSet<SeenKey>,
    /// 打开搜索、提交等临时页面之前所在的列表，只会是 `Agents` 或 `Files`。
    pub(crate) list_view: SidebarView,
    /// 文件列表只显示有改动的文件。
    pub(crate) changed_only: bool,
    /// `sidebar_scroll` 现在属于哪个列表：`true` 为改动的文件，`false` 为 Agent。
    pub(crate) scroll_is_changed: bool,
    /// 另一个列表的滚动位置。
    pub(crate) other_scroll: f32,
    /// 下一次绘制时滚动到该 agent 所在的行。
    pub(crate) reveal: Option<String>,
    /// 「下一个等你处理」上次停在的 agent：`(开始等待的时间, 地址)`。
    pub(crate) waiting_cursor: Option<(u64, String)>,
    /// 「会话 + 代码」并排时会话所在的窗格；没有并排时为 `None`。
    pub(crate) session_split: Option<winc_editor::panes::PaneId>,
    /// 并排时会话所占的比例。
    pub(crate) split_ratio: f32,
    /// 正在进行的横滑。
    pub(crate) swipe: Option<swipe::Swipe>,
    /// 切换工作区后新列表滑入的动画：`(方向, 上一个工作区的底色, 时钟)`。
    pub(crate) arrival: Option<swipe::Arrival>,
    /// 按工作区底色调整过的主题，以及调整之前的主题。
    pub(crate) tinted: Option<tint::Tinted>,
    /// 本机检测到以及用户自定义的启动命令列表。
    pub(crate) launch_commands: Vec<AgentLaunchItem>,
    /// 是否已在后台探测过可用 agent 命令。
    pub(crate) launch_probed: bool,
    /// 等待 `terminal.run` 应答的请求编号。
    pub(crate) pending_launches: HashMap<RequestId, String>,
    /// 等待 `terminal.read` 应答的只读输出文档。
    pub(crate) pending_reads: HashMap<RequestId, (DocumentId, String)>,
    /// 已退出 agent 对应的只读输出标签映射（切换主 agent 时一并关闭其他主树的输出标签）。
    pub(crate) output_docs: HashMap<DocumentId, String>,
    /// 切走后仍保持连接的会话标签，最久没看的在前（见 [`App::park_session`]）。
    pub(crate) parked: Vec<DocumentId>,
    /// 等待用户确认结束的节点地址。
    pub(crate) pending_kill: Option<String>,
    /// 正在等待 `terminal.kill` / `terminal.interrupt` 应答的请求说明。
    pub(crate) pending_actions: HashMap<RequestId, (bool, String)>,
    /// 正在等待 `machine.add` 应答的请求。
    pub(crate) pending_machine_add: Option<(RequestId, winc_agent::MachineAddParams)>,
    /// 正在等待 `machine.connect` / `machine.rename` / `machine.rm` 应答的请求。
    pub(crate) pending_machine_actions: HashMap<RequestId, (machines::MachineOp, String)>,
    /// 等待用户确认移除的 HC 远端机器名。
    pub(crate) pending_machine_remove: Option<String>,
    /// 当前激活的 HC 远端工作区；`None` 表示正在查看本机工作区或全部/主机视图。
    pub(crate) active_remote: Option<winc_config::HcWorkspace>,
    /// 正在等待 `machine.exec` 返回的远端目录浏览请求 `(id, machine, requested_dir)`。
    pub(crate) pending_dir_browse: Option<(RequestId, String, String)>,
}

impl Default for AgentState {
    fn default() -> Self {
        Self {
            chat: chat::ChatState::default(),
            board: board::BoardUiState::default(),
            scope: AgentScope::CurrentWorkspace,
            slot_scope: None,
            current_address: None,
            exited_open: HashSet::new(),
            sidebar_scroll: 0.0,
            sidebar_area: cpui_render::Rect::default(),
            sidebar_content_h: 0.0,
            query_rect: cpui_render::Rect::default(),
            group_edit: None,
            query: TextField::default(),
            pending_open: None,
            pending_restore: Vec::new(),
            connected: false,
            next_elapsed_tick: None,
            next_changes_tick: None,
            painted_ms: 0,
            empty_art: EmptyArt::default(),
            spaces_cache: derived::Cache::default(),
            groups_cache: derived::Cache::default(),
            seen: SeenMap::new(),
            pressed: None,
            dragged_agent: None,
            fold: HashMap::new(),
            held: HashSet::new(),
            list_view: SidebarView::Agents,
            changed_only: false,
            scroll_is_changed: false,
            other_scroll: 0.0,
            reveal: None,
            waiting_cursor: None,
            session_split: None,
            split_ratio: 0.5,
            swipe: None,
            arrival: None,
            tinted: None,
            launch_commands: Vec::new(),
            launch_probed: false,
            pending_launches: HashMap::new(),
            pending_reads: HashMap::new(),
            output_docs: HashMap::new(),
            parked: Vec::new(),
            pending_kill: None,
            pending_actions: HashMap::new(),
            pending_machine_add: None,
            pending_machine_actions: HashMap::new(),
            pending_machine_remove: None,
            active_remote: None,
            pending_dir_browse: None,
        }
    }
}

impl App {
    /// Agent 看板模块是否启用；依赖终端模块，终端关闭时视为关闭。
    pub(crate) fn agents_enabled(&self) -> bool {
        self.config.agents_enabled.unwrap_or(true) && self.terminal_enabled()
    }

    /// 本窗口是否使用 Agent 工作台布局：侧栏外壳、单张主卡片和工作区底色。
    pub(crate) fn workbench_shown(&self) -> bool {
        self.agents_enabled() && !self.is_settings_window()
    }

    /// 返回底栏圆点代表的本机工作区列表（保持 `state.workspaces` 顺序，确保当前目录在内）。
    pub(crate) fn agents_workspaces(&self) -> Vec<PathBuf> {
        let mut out = self.state.workspaces.clone();
        if let Some(root) = self.editor.root() {
            let cur = ownership::canonical(root);
            if !out.iter().any(|p| ownership::canonical(p) == cur) {
                out.push(root.to_path_buf());
            }
        }
        out
    }

    /// 返回等待用户处理（`blocked` / `error`）的候选 agent 数量。
    pub(crate) fn agents_waiting_count(&self) -> usize {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        reg.iter()
            .filter(|t| {
                winc_agent::tree::is_candidate(t, reg.terminals())
                    && t.state().needs_attention()
                    && !self.agent_snoozed(t)
            })
            .count()
    }

    /// 返回工作区列表及预规范化路径，供热路径单次计算复用。
    pub(crate) fn agents_workspaces_canon(&self) -> Vec<(PathBuf, PathBuf)> {
        self.agents_workspaces()
            .into_iter()
            .map(|ws| {
                let canon = ownership::canonical(&ws);
                (ws, canon)
            })
            .collect()
    }

    /// 使用预规范化工作区列表解析 `term` 的归属，并按需触发后台 `Git::common_dir` 查询（不克隆 `common_dirs`）。
    pub(crate) fn agent_owner_in(
        &self,
        term: &winc_agent::Terminal,
        canon_ws: &[(PathBuf, PathBuf)],
    ) -> Option<PathBuf> {
        let hub_rc = self.agents_hub();
        let (owner, to_probe) = hub_rc.borrow_mut().resolve_owner_for(term, canon_ws);
        if !to_probe.is_empty() && !self.frame.bench.silent() {
            let git = self.git.tool.get();
            let proxy = self.link.proxy.clone();
            let mut hub = hub_rc.borrow_mut();
            for dir in to_probe {
                hub.ensure_common_dir(dir, git.clone(), proxy.clone());
            }
        }
        owner
    }

    /// 解析 `term` 归属的工作区根目录，并按需触发后台 `Git::common_dir` 查询（不阻塞界面线程）。
    pub(crate) fn agent_owner(&self, term: &winc_agent::Terminal) -> Option<PathBuf> {
        let canon_ws = self.agents_workspaces_canon();
        self.agent_owner_in(term, &canon_ws)
    }

    /// 显示侧栏的 `Agent` 列表视图并确保已连接 `hc`。
    pub(crate) fn show_agents_sidebar(&mut self) {
        if !self.agents_enabled() {
            return;
        }
        self.ensure_agents_connected();
        self.ensure_agent_commands_probed();
        if !self.panels.sidebar.visible {
            self.set_sidebar(true);
        }
        self.set_sidebar_view(SidebarView::Agents);
        self.refresh_visible_agent_changes();
        self.request_redraw();
    }

    /// 切换侧栏到「所有工作区」分组列表。
    pub(in crate::app) fn show_all_workspaces_sidebar(&mut self) {
        if !self.agents_enabled() {
            return;
        }
        self.agents.scope = AgentScope::All;
        self.agents.active_remote = None;
        self.agents.sidebar_scroll = 0.0;
        self.show_agents_sidebar();
    }

    /// 在当前槽位内应用远端过滤范围（远端工作区或远端主机）并展开 Agent 侧栏。
    pub(crate) fn apply_remote_scope(&mut self, scope: AgentScope) {
        self.agents.active_remote = match &scope {
            AgentScope::RemoteWorkspace(ws) => Some(ws.clone()),
            _ => None,
        };
        self.agents.scope = scope;
        self.agents.sidebar_scroll = 0.0;
        self.show_agents_sidebar();
    }

    /// 将侧栏过滤范围切到指定 HC 远程主机（独立槽位隔离标签）。
    pub(crate) fn select_agent_scope_machine(&mut self, name: String) {
        if !self.agents_enabled() {
            return;
        }
        let target = AgentScope::Machine(name);
        if !self.new_window_held()
            && let Some(from) = self.link.key
            && self.agents.slot_scope.as_ref() != Some(&target)
        {
            self.link
                .shared
                .request(crate::winc::Request::SwitchRemoteScope {
                    from,
                    scope: target,
                });
            self.request_redraw();
            return;
        }
        self.apply_remote_scope(target);
    }

    /// 根据终端地址解析应归属的远端槽位范围（若已命中固定的 HC 远端工作区则优先归入工作区）。
    fn remote_scope_for_address(&self, address: &str) -> Option<AgentScope> {
        let machine = winc_agent::machine_of(address)?;
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        if let Some(term) = reg.get(address) {
            let (root_addr, _, cwd) = ownership::root_info(term, reg);
            if let Some(ws) = ownership::resolve_hc_workspace_owner(
                &root_addr,
                &cwd,
                &self.state.agents.hc_workspaces,
            ) {
                return Some(AgentScope::RemoteWorkspace(ws));
            }
        }
        Some(AgentScope::Machine(machine.to_owned()))
    }

    /// 在当前窗口打开 `address`，或通过 [`crate::winc::Request::OpenAgent`] 切到对应工作区/远端槽位。
    pub(crate) fn open_or_switch_agent(&mut self, root: Option<PathBuf>, address: &str) {
        if root.is_none()
            && let Some(remote_scope) = self.remote_scope_for_address(address)
        {
            if self.link.key.is_some() && self.agents.slot_scope.as_ref() != Some(&remote_scope) {
                self.link.shared.request(crate::winc::Request::OpenAgent {
                    root: None,
                    remote_scope: Some(remote_scope),
                    address: address.to_owned(),
                });
                self.request_redraw();
                return;
            }
            self.open_agent(address);
            return;
        }
        let same_window = match (&root, self.editor.root()) {
            (None, _) => true,
            (Some(target), Some(cur)) => ownership::canonical(target) == ownership::canonical(cur),
            (Some(_), None) => false,
        };
        if same_window {
            self.open_agent(address);
        } else {
            self.link.shared.request(crate::winc::Request::OpenAgent {
                root,
                remote_scope: None,
                address: address.to_owned(),
            });
            self.request_redraw();
        }
    }

    /// 跳转到下一个等用户处理的 agent：从等待最久的开始依次走，走完再从头开始。
    ///
    /// 侧栏切到 Agent 列表并滚动到它所在的行。
    pub(in crate::app) fn next_waiting_agent(&mut self) {
        if !self.agents_enabled() {
            return;
        }
        let waiting = self.waiting_agents();
        let current = self.active_agent_address();
        let key = |t: &winc_agent::Terminal| (list::waiting_since(t), t.address.clone());
        let picked = (waiting.iter())
            .find(|t| {
                (self.agents.waiting_cursor.as_ref()).is_some_and(|last| key(t) > *last)
                    && current.as_deref() != Some(t.address.as_str())
            })
            .or_else(|| (waiting.iter()).find(|t| current.as_deref() != Some(t.address.as_str())))
            .or(waiting.first())
            .cloned();
        if let Some(term) = picked {
            self.agents.waiting_cursor = Some(key(&term));
            self.go_to_agent(&term);
        }
    }

    /// 激活一个 HC 远端工作区：记住它、保持侧栏展开并切到该远端目录的 `Agent` 列表。
    pub(crate) fn activate_hc_workspace(&mut self, ws: winc_config::HcWorkspace) {
        if !self.agents_enabled() {
            return;
        }
        let norm = winc_config::HcWorkspace {
            machine: ws.machine.trim().to_owned(),
            path: winc_config::HcWorkspace::normalized_path(&ws.path),
        };
        if norm.machine.is_empty() {
            return;
        }
        let saved = norm.clone();
        self.update_state(move |s| s.agents.remember_hc_workspace(&saved.machine, &saved.path));
        let target = AgentScope::RemoteWorkspace(norm);
        if !self.new_window_held()
            && let Some(from) = self.link.key
            && self.agents.slot_scope.as_ref() != Some(&target)
        {
            self.link
                .shared
                .request(crate::winc::Request::SwitchRemoteScope {
                    from,
                    scope: target,
                });
            self.request_redraw();
            return;
        }
        self.apply_remote_scope(target);
    }

    /// 退出当前 HC 远端工作区范围。
    pub(crate) fn clear_active_hc_workspace(&mut self) {
        let had = self.agents.active_remote.take().is_some();
        if matches!(self.agents.scope, AgentScope::RemoteWorkspace(_)) {
            self.agents.scope = AgentScope::CurrentWorkspace;
        }
        if had {
            self.request_redraw();
        }
    }

    /// 从底栏移除指定的 HC 远端工作区（不影响远端运行中的终端）。
    pub(in crate::app) fn remove_hc_workspace(&mut self, ws: &winc_config::HcWorkspace) {
        let gone = ws.clone();
        self.update_state(move |s| s.agents.remove_hc_workspace(&gone.machine, &gone.path));
        if self.agents.active_remote.as_ref() == Some(ws) {
            self.clear_active_hc_workspace();
        }
        self.request_redraw();
    }

    /// 从底栏移除工作区（不影响正在运行的 agent）。
    pub(in crate::app) fn remove_agents_workspace(&mut self, root: &std::path::Path) {
        let gone = root.to_path_buf();
        self.update_state(move |s| s.remove_workspace(&gone));
        self.request_redraw();
    }

    /// 打开工作区时将其记入底栏，并恢复已看过的记录、停在哪个列表和并排比例。
    pub(in crate::app) fn remember_agents_workspace(&mut self, root: &std::path::Path) {
        self.hydrate_agents_from_state(Some(root));
        if self.agents_enabled() {
            let ws = root.to_path_buf();
            self.update_state(move |s| s.remember_workspace(&ws));
        }
    }

    /// 从 `self.state.agents` 恢复 `seen` 记录，以及指定工作区停在哪个列表和并排比例。
    pub(in crate::app) fn hydrate_agents_from_state(&mut self, root: Option<&std::path::Path>) {
        self.agents.seen.clear();
        for (addr, created_ms, turn) in &self.state.agents.seen {
            self.agents.seen.insert((addr.clone(), *created_ms), *turn);
        }
        let Some(root) = root else { return };
        if let Some(&ratio) = self.state.agents.split_ratio.get(root) {
            self.agents.split_ratio = ratio;
        }
        let files = self.state.agents.sidebar_files.get(root) == Some(&true);
        self.agents.list_view = if files {
            SidebarView::Files
        } else {
            SidebarView::Agents
        };
    }

    /// 收集当前窗口中所有已打开或待连接的 agent 终端地址（用于保存现场）。
    pub(in crate::app) fn open_agent_addresses(&self) -> Vec<String> {
        let mut out = Vec::new();
        for at in 0..self.terminal.group_count() {
            // 切走的会话只是留着连接，不算打开着。
            if (self.terminal.editor_at(at)).is_some_and(|id| self.editor.is_detached(id)) {
                continue;
            }
            for tab in self.terminal.group_tabs(at) {
                if let Some(addr) = tab.agent.as_ref()
                    && !out.contains(addr)
                {
                    out.push(addr.clone());
                }
            }
        }
        for addr in self.terminal.want_attach.iter().flatten() {
            if !out.contains(addr) {
                out.push(addr.clone());
            }
        }
        out
    }

    /// 连接就绪后恢复现场中保存的 agent 标签；已不存在的地址直接跳过。
    pub(crate) fn flush_pending_agent_restore(&mut self) {
        if !self.agents_enabled() || self.agents.pending_restore.is_empty() {
            return;
        }
        let ready = *self.agents_hub().borrow().state() == winc_agent::ConnectionState::Ready;
        if !ready {
            return;
        }
        let pending = std::mem::take(&mut self.agents.pending_restore);
        // 会话标签只有一个：现场中记了几个时，恢复最后一个还存在的。
        let last = (pending.into_iter().rev())
            .find(|addr| self.agents_hub().borrow().registry().get(addr).is_some());
        if let Some(addr) = last {
            self.open_agent(&addr);
        }
    }

    /// 打开新窗口后等待执行的 `Request::OpenAgent` 地址。
    pub(crate) fn flush_pending_agent_open(&mut self) {
        if !self.agents_enabled() {
            return;
        }
        if let Some(addr) = self.agents.pending_open.take() {
            self.reveal_agent(&addr);
            self.open_agent(&addr);
        }
    }

    /// 取得进程内共享的 [`Hub`]。
    pub(crate) fn agents_hub(&self) -> Rc<RefCell<Hub>> {
        Rc::clone(&self.link.shared.agents)
    }

    /// 当前窗口是否正在显示需要随时间或事件刷新的 agent 视图。
    pub(crate) fn agents_view_visible(&self) -> bool {
        self.panels.sidebar.visible || self.visible_agent_address().is_some()
    }

    /// 当前激活编辑器终端对应的 agent 地址；非 agent 终端时返回 `None`。
    pub(crate) fn active_agent_address(&self) -> Option<String> {
        let doc = self.editor.active().filter(|d| d.terminal)?;
        self.agent_address_for_doc(doc.id).map(str::to_owned)
    }

    /// 返回当前屏幕可见窗格中的 agent 地址（分栏时即使焦点在右侧改动窗格也能找到左侧 agent）。
    pub(crate) fn visible_agent_address(&self) -> Option<String> {
        if let Some(addr) = self.active_agent_address() {
            return Some(addr);
        }
        if self.editor.panes.is_split() {
            for pane in &self.editor.panes.others {
                if let Some(doc_id) = pane.active
                    && let Some(addr) = self.agent_address_for_doc(doc_id)
                {
                    return Some(addr.to_owned());
                }
            }
        }
        None
    }

    /// 启用 Agent 模块后在启动、切入工作区时让侧栏停在上次的列表（默认为 Agent），并连接 `hc`。
    pub(crate) fn init_agents_sidebar(&mut self) {
        if !self.agents_enabled() || self.is_settings_window() {
            return;
        }
        if self.panels.sidebar.view == SidebarView::Files {
            self.panels.sidebar.view = self.agents.list_view;
        }
        self.ensure_agents_connected();
        self.ensure_agent_commands_probed();
    }

    /// 在首帧绘制完成后建立与 `hc` 的共享连接；模块关闭、基准测试静默模式或已连接时无操作。
    pub(crate) fn ensure_agents_connected(&mut self) {
        if !self.agents_enabled() || self.frame.bench.silent() || self.agents.connected {
            return;
        }
        let owner = self.link.key;
        let shell = self.format.formatter.shell().clone();
        let proxy = self.link.proxy.clone();
        self.agents_hub().borrow_mut().attach(owner, shell, proxy);
        self.agents.connected = true;
        if self.terminal_enabled() && !self.presence().is_headless() {
            self.start_terminal();
        }
    }

    /// 注销本窗口对共享 [`Hub`] 的使用；最后一个窗口注销时结束 `hc connect` 子进程。
    pub(crate) fn leave_agents(&mut self) {
        if !self.agents.connected {
            return;
        }
        self.agents.connected = false;
        self.disconnect_chat();
        self.agents.next_elapsed_tick = None;
        for id in std::mem::take(&mut self.agents.parked) {
            self.discard_parked_session(id);
        }
        self.agents_hub().borrow_mut().leave(self.link.key);
    }

    /// 测试辅助：在编辑器标签中挂载一个带 `agent` 地址的终端标签。
    #[cfg(test)]
    pub(crate) fn attach_agent_tab_for_test(&mut self, address: &str) {
        let id = self.terminal.tabs.len() as u16 + 1;
        let mut tab = crate::app::terminal::TermTab::new(
            id,
            winc_pty::protocol::Size {
                cols: 80,
                rows: 24,
                width: 0,
                height: 0,
            },
        );
        tab.process = "claude".into();
        tab.agent = Some(address.to_owned());
        self.terminal.tabs.push(tab);
        let doc_idx = self.editor.new_terminal(address);
        let doc_id = self.editor.documents[doc_idx].id;
        self.terminal
            .groups
            .push(crate::app::terminal::groups::TermGroup {
                tabs: Vec::new(),
                active: 0,
                strip: Default::default(),
                share: 1.0,
                dock: crate::app::terminal::Dock::Primary,
                editor: Some(doc_id),
                shown: true,
            });
        self.activate_tab(doc_idx);
        self.agents.current_address = Some(address.to_owned());
    }

    /// 模块开关发生变化后同步连接、侧栏视图和界面状态。
    pub(crate) fn agents_module_changed(&mut self) {
        if !self.agents_enabled() {
            self.leave_agents();
            self.agents.next_elapsed_tick = None;
            self.agents.active_remote = None;
            self.agents.scope = AgentScope::CurrentWorkspace;
            self.agents.changed_only = false;
            self.agents.swipe = None;
            self.agents.arrival = None;
            if self.panels.sidebar.view == SidebarView::Agents {
                self.panels.sidebar.view = SidebarView::Files;
            }
            if self.focus == super::Focus::AgentQuery {
                self.set_focus(super::Focus::Tree);
            }
            let board_ids: Vec<DocumentId> = self
                .editor
                .documents
                .iter()
                .filter(|d| d.agents)
                .map(|d| d.id)
                .collect();
            if !board_ids.is_empty() {
                self.close_tabs(board_ids);
            }
            self.close_session_split();
            self.place_traffic_lights();
            self.relayout();
        } else {
            self.place_traffic_lights();
            self.show_agents_sidebar();
            if self.frame.presented >= 1 && !self.window.hidden {
                self.ensure_agents_connected();
            }
            self.relayout();
        }
        self.request_redraw();
    }

    /// 推进本窗口的 agent 定时刷新，并在首帧之后按需启动连接。
    pub(crate) fn agents_tick(&mut self, now: Instant) -> Option<Instant> {
        if !self.agents_enabled() {
            self.agents.next_elapsed_tick = None;
            return None;
        }
        if self.frame.presented >= 1 && !self.window.hidden && !self.agents.connected {
            self.ensure_agents_connected();
        }
        if !self.agents_view_visible() || self.presence().is_parked() {
            self.agents.next_elapsed_tick = None;
            return None;
        }
        match self.agents.next_elapsed_tick {
            Some(due) if now < due => Some(due),
            Some(_) => {
                let next = now + ELAPSED_TICK;
                self.agents.next_elapsed_tick = Some(next);
                self.agents_hub().borrow_mut().refresh_machines();
                self.request_redraw();
                Some(next)
            }
            None => {
                let next = now + ELAPSED_TICK;
                self.agents.next_elapsed_tick = Some(next);
                Some(next)
            }
        }
    }

    /// 单独窗口（测试）中拉取共享 [`Hub`] 的事件和 RPC 应答，并按需请求重绘。
    pub(crate) fn poll_agents(&mut self) {
        let changed = self.agents_hub().borrow_mut().drain();
        self.receive_agents_responses();
        self.receive_chat();
        self.reconcile_boards();
        if changed {
            self.sync_terminal_editor_titles();
            if self.overlays.picker.open && self.overlays.picker.hc_machines().is_some() {
                self.hc_machines_picker_refresh();
            }
            if self.agents_enabled() && self.agents_view_visible() {
                self.request_redraw();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::snapshot;
    use winc_agent::Terminal;
    use winc_layout::Setting;

    pub(super) fn sample_terminal(
        address: &str,
        parent: Option<&str>,
        created_ms: u64,
    ) -> Terminal {
        Terminal {
            address: address.into(),
            parent: parent.map(str::to_owned),
            name: Some(address.into()),
            argv: vec!["claude".into()],
            cwd: PathBuf::from("/repo"),
            foreground: None,
            title: String::new(),
            reported: true,
            status: Some(winc_agent::Status {
                app: Some("claude".into()),
                state: "working".into(),
                kind: None,
                title: Some("task".into()),
                msg: None,
            }),
            status_ms: Some(created_ms),
            created_ms,
            live: true,
            exit_code: None,
            turn: 0,
        }
    }

    #[test]
    fn agents_default_to_enabled_with_terminal_and_respect_opt_out() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        assert_eq!(app.config.agents_enabled, None);
        assert!(app.agents_enabled());
        assert!(app.workbench_shown());

        app.settings_toggle(Setting::AgentsModule);
        assert_eq!(app.config.agents_enabled, Some(false));
        assert!(!app.workbench_shown());
        assert!(app.terminal_enabled());
    }

    #[test]
    fn agents_module_depends_on_terminal_module() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(false);
        assert!(!app.agents_enabled());
        assert!(!app.agents_hub().borrow().has_client());

        // 仅设置 agents_enabled 而关闭终端时视为关闭。
        app.config.agents_enabled = Some(true);
        assert!(!app.agents_enabled());

        // 通过设置开关打开 Agent 模块时会自动打开终端模块。
        app.settings_toggle(Setting::AgentsModule);
        assert!(app.terminal_enabled());
        assert!(app.agents_enabled());

        // 关闭终端模块时一并关闭 Agent 模块。
        app.settings_toggle(Setting::TerminalModule);
        assert!(!app.terminal_enabled());
        assert!(!app.agents_enabled());
        assert!(!app.agents_hub().borrow().has_client());
    }

    #[test]
    fn agents_tick_waits_for_first_frame_and_only_schedules_when_visible() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);

        // 首帧前（presented == 0）不启动连接，不推迟首帧。
        let now = Instant::now();
        assert_eq!(app.agents_tick(now), None);
        assert!(!app.agents.connected);
        assert!(!app.agents_hub().borrow().has_client());

        // 使用不存在的 hc 查找，避免测试启动真实服务。
        app.frame.presented = 1;
        let cfg = winc_agent::ClientConfig::new(|| None);
        app.agents_hub()
            .borrow_mut()
            .attach_with_config(app.link.key, cfg, None);
        app.agents.connected = true;
        assert!(app.agents_hub().borrow().has_client());

        // 不可见时不安排分钟级定时唤醒。
        assert_eq!(app.agents_tick(now), None);

        // 可见时安排 60 秒后唤醒刷新用时文字。
        app.panels.sidebar.visible = true;
        app.panels.sidebar.view = SidebarView::Agents;
        let due = app
            .agents_tick(now)
            .expect("visible view should schedule tick");
        assert!(due >= now + ELAPSED_TICK);

        // 最后一个窗口离开时关闭客户端。
        app.leave_agents();
        assert!(!app.agents_hub().borrow().has_client());
        assert!(!app.agents.connected);

        // 模块关闭后 agents_tick 不再重连，也不安排定时唤醒。
        app.config.agents_enabled = Some(false);
        assert_eq!(app.agents_tick(now), None);
        assert!(!app.agents_hub().borrow().has_client());
    }

    #[test]
    fn agents_sidebar_scope_and_module_toggle_sync_view() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.show_agents_sidebar();
        assert!(app.panels.sidebar.visible);
        assert_eq!(app.panels.sidebar.view, SidebarView::Agents);
        assert_eq!(app.agents.scope, AgentScope::CurrentWorkspace);

        app.show_all_workspaces_sidebar();
        assert_eq!(app.agents.scope, AgentScope::All);
        assert!(app.agents.active_remote.is_none());

        app.select_agent_scope_machine("cage".into());
        assert_eq!(app.agents.scope, AgentScope::Machine("cage".into()));

        // 关闭模块时侧栏退回文件树。
        app.config.agents_enabled = Some(false);
        app.agents_module_changed();
        assert_eq!(app.panels.sidebar.view, SidebarView::Files);
    }

    #[test]
    fn agent_tab_is_never_busy_and_want_attach_stays_aligned() {
        let mut tab = crate::app::terminal::TermTab::new(
            1,
            winc_pty::protocol::Size {
                cols: 80,
                rows: 24,
                width: 0,
                height: 0,
            },
        );
        tab.process = "claude".into();
        assert_eq!(tab.busy(), Some("claude"));
        tab.agent = Some("t7".into());
        assert_eq!(tab.busy(), None);

        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.terminal.want.push(Vec::new());
        app.terminal.want_groups.push(0);
        app.terminal.want_names.push("a".into());
        app.terminal.want_shells.push(None);
        app.terminal.want_attach.push(Some("t1".into()));

        app.terminal.want.push(Vec::new());
        app.terminal.want_groups.push(1);
        app.terminal.want_names.push("b".into());
        app.terminal.want_shells.push(None);
        app.terminal.want_attach.push(Some("t2".into()));

        app.terminal.cancel_group_wants(0);
        assert_eq!(app.terminal.want.len(), 1);
        assert_eq!(app.terminal.want_attach, vec![Some("t2".into())]);
    }

    #[test]
    fn address_bound_press_survives_tree_reorder() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        let t1 = sample_terminal("t7", None, 100);
        app.agents_hub().borrow_mut().replace_for_test(vec![t1], 1);

        let rect = cpui_render::Rect::new(20.0, 60.0, 260.0, 44.0);
        app.hits.agents.push((
            rect,
            AgentTarget::OpenAgent {
                root: None,
                address: "t7".into(),
            },
        ));
        app.agents_mouse_down(0, (40.0, 80.0));

        // 模拟按下与松开之间插入了更新的根节点，列表顺序改变。
        let newer = sample_terminal("t99", None, 500);
        let old = sample_terminal("t7", None, 100);
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![newer, old], 2);
        app.hits.agents.clear();
        app.hits.agents.push((
            rect,
            AgentTarget::OpenAgent {
                root: None,
                address: "t99".into(),
            },
        ));

        app.pointer.mouse = (40.0, 80.0);
        app.agents_mouse_up();
        // 仍然打开按下时的 t7，而不是新排在 index 0 的 t99。
        assert_eq!(app.terminal.want_attach, vec![Some("t7".into())]);
    }

    #[test]
    fn session_split_opens_beside_the_file_and_closes_into_one_tab_bar() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.agents.connected = true;
        app.agents.launch_probed = true;
        let t1 = sample_terminal("t1", None, 100);
        app.agents_hub().borrow_mut().replace_for_test(vec![t1], 1);
        let file = app.editor.new_untitled();
        let file = app.editor.documents[file].id;
        app.attach_agent_tab_for_test("t1");
        assert!(app.can_split_session());

        app.toggle_session_split();
        assert!(app.session_split_active());
        // 从会话开始并排，焦点留在会话。
        assert_eq!(app.active_agent_address().as_deref(), Some("t1"));

        app.toggle_session_split();
        assert!(!app.session_split_active());
        assert!(!app.editor.panes.is_split());
        assert!(app.editor.tabs().iter().any(|d| d.id == file));
        assert_eq!(app.session_tab_index(), Some(0));
    }

    #[test]
    fn kill_descendant_count_handles_cycles_and_cancel_does_not_kill() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        let root = sample_terminal("t1", None, 100);
        let child = sample_terminal("t2", Some("t1"), 200);
        let mut dead = sample_terminal("t3", Some("t1"), 250);
        dead.live = false;
        let grand = sample_terminal("t4", Some("t2"), 300);
        // 构造一个反向引用环验证不会死循环。
        let mut cyc = sample_terminal("t5", Some("t6"), 400);
        cyc.live = true;
        let mut cyc2 = sample_terminal("t6", Some("t5"), 410);
        cyc2.live = true;
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![root, child, dead, grand, cyc, cyc2], 1);

        let count = {
            let hub = app.agents_hub();
            let hub = hub.borrow();
            open::count_live_descendants(hub.registry(), "t1")
        };
        assert_eq!(count, 2);
        let cyc_count = {
            let hub = app.agents_hub();
            let hub = hub.borrow();
            open::count_live_descendants(hub.registry(), "t5")
        };
        assert_eq!(cyc_count, 1);

        // 模拟取消确认框：不发 kill 请求，也不留下 pending_actions。
        app.agents.pending_kill = Some("t1".into());
        app.kill_agent_confirmed(false);
        assert!(app.agents.pending_kill.is_none());
        assert!(app.agents.pending_actions.is_empty());
    }

    #[test]
    fn one_session_tab_is_replaced_when_switching_agents() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.agents.connected = true;
        let t1 = sample_terminal("t1", None, 100);
        let t1_child = sample_terminal("t1_child", Some("t1"), 150);
        let t2 = sample_terminal("t2", None, 200);
        let mut t3 = sample_terminal("t3", None, 300);
        t3.live = false;
        t3.exit_code = Some(0);
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![t1, t1_child, t2, t3], 1);

        // 打开一个普通文件标签，验证切换主 agent 时不会误关普通文件。
        let file_idx = app.editor.new_untitled();
        let file_doc = app.editor.documents[file_idx].id;

        let idx = app.editor.new_terminal("t1");
        let first_doc = app.editor.documents[idx].id;
        app.activate_tab(idx);
        let mut tab = crate::app::terminal::TermTab::new(
            1,
            winc_pty::protocol::Size {
                cols: 80,
                rows: 24,
                width: 0,
                height: 0,
            },
        );
        tab.agent = Some("t1".into());
        let mut group = crate::app::terminal::groups::TermGroup::empty(1.0);
        group.editor = Some(first_doc);
        group.shown = true;
        app.terminal.groups.push(group);
        app.terminal.group_at = 0;
        app.terminal.tabs.push(tab);
        assert_eq!(app.agent_address_for_doc(first_doc), Some("t1"));

        // 打开子 agent：它的终端建好以前会话标签仍是 t1，中间不露出文件标签。
        app.open_agent("t1_child");
        assert_eq!(app.session_doc(), Some(first_doc));
        assert!(
            app.terminal
                .want_attach
                .iter()
                .any(|a| a.as_deref() == Some("t1_child"))
        );
        assert!(app.editor.document(file_doc).is_some());

        // 切换到另一个主 agent t2：保留普通文件标签。
        app.open_agent("t2");
        assert!(
            app.terminal
                .want_attach
                .iter()
                .any(|a| a.as_deref() == Some("t2"))
        );
        assert!(app.editor.document(file_doc).is_some());

        // 打开已退出主 agent t3：创建并记录只读输出标签。
        app.open_agent("t3");
        let out_doc = app
            .agents
            .output_docs
            .iter()
            .find(|(_, addr)| addr.as_str() == "t3")
            .map(|(id, _)| *id)
            .expect("exited root t3 should create a tracked output tab");
        assert!(app.editor.document(out_doc).is_some());

        assert!(app.editor.is_detached(first_doc));

        // 再切回 t1：显示原来的终端，关闭 t3 的只读输出标签，普通文件标签依然保留。
        app.open_agent("t1");
        assert_eq!(app.session_doc(), Some(first_doc));
        assert!(app.editor.document(out_doc).is_none());
        assert!(app.editor.document(file_doc).is_some());
    }

    #[test]
    fn next_waiting_agent_picks_longest_waiting() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        let mut older = sample_terminal("t1", None, 100);
        older.status.as_mut().unwrap().state = "blocked".into();
        older.status_ms = Some(500);
        let mut newer = sample_terminal("t2", None, 200);
        newer.status.as_mut().unwrap().state = "error".into();
        newer.status_ms = Some(900);
        let working = sample_terminal("t3", None, 50);
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![newer, working, older], 1);

        assert_eq!(app.agents_waiting_count(), 2);
        app.next_waiting_agent();
        // t1 的 status_ms 更早，应优先打开 t1。
        assert_eq!(app.terminal.want_attach, vec![Some("t1".into())]);
        assert_eq!(app.agents.waiting_cursor, Some((500, "t1".into())));
        // 再按一次到下一个，走完从头开始。
        app.next_waiting_agent();
        assert_eq!(app.agents.waiting_cursor, Some((900, "t2".into())));
        app.next_waiting_agent();
        assert_eq!(app.agents.waiting_cursor, Some((500, "t1".into())));
    }

    #[test]
    fn session_restore_waits_for_ready_and_drops_missing_agents() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.agents.pending_restore = vec!["t1".into(), "gone".into()];

        // 尚未就绪时保留 pending_restore，不发起连接。
        app.flush_pending_agent_restore();
        assert_eq!(app.agents.pending_restore.len(), 2);
        assert!(app.terminal.want_attach.is_empty());

        // 就绪后只恢复注册表中仍存在的 t1，丢弃 gone。
        let t1 = sample_terminal("t1", None, 100);
        app.agents_hub().borrow_mut().replace_for_test(vec![t1], 1);
        app.agents_hub()
            .borrow_mut()
            .set_state_for_test(winc_agent::ConnectionState::Ready);
        app.flush_pending_agent_restore();
        assert!(app.agents.pending_restore.is_empty());
        assert_eq!(app.terminal.want_attach, vec![Some("t1".into())]);
    }

    #[test]
    fn seen_list_and_split_ratio_persist_in_state() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        let root = std::path::Path::new("/repo");
        app.state.agents.mark_seen("t5", 100, 2);
        app.state.agents.set_sidebar_files(root, true);
        app.state.agents.set_split_ratio(root, 0.4);

        app.hydrate_agents_from_state(Some(root));
        assert_eq!(app.agents.seen.get(&("t5".into(), 100)), Some(&2));
        assert_eq!(app.agents.list_view, SidebarView::Files);
        assert!((app.agents.split_ratio - 0.4).abs() < 1e-6);
    }

    #[test]
    fn parked_discard_and_remove_worktree_queue_alerts_instead_of_executing() {
        let mut app = snapshot::blank_app(false);
        assert!(app.presence().is_headless());

        app.set_presence(crate::app::lifecycle::window::Presence::Parked);
        assert!(app.presence().is_parked());
        assert!(app.presence().needs_confirmation());

        // 停放时丢弃改动必须排队确认框，不直接执行。
        app.confirm_rollback(vec![PathBuf::from("/repo/a.txt")]);
        assert!(app.has_pending_alerts());
        assert!(app.overlays.alert.is_none());

        // 切回显示状态后弹出排队的确认框。
        app.set_presence(crate::app::lifecycle::window::Presence::Shown);
        app.flush_pending_alerts();
        assert!(app.overlays.alert.is_some());
        assert!(!app.has_pending_alerts());
        app.overlays.alert = None;

        // 停放时移除工作树同样必须排队确认框，不直接执行。
        app.set_presence(crate::app::lifecycle::window::Presence::Parked);
        app.confirm_remove_worktree(crate::app::git::worktree::RemoveCheck {
            path: PathBuf::from("/repo-wt"),
            branch: Some("feat".into()),
            check: winc_editor::git::WorktreeCheck {
                changed: 0,
                untracked: 0,
                merged: true,
                unreachable: 0,
            },
        });
        assert!(app.has_pending_alerts());
        assert!(app.overlays.alert.is_none());
    }
}
