//! Agent 看板与 `hc` 终端的窗口级状态、目标模型和生命周期接入。
//!
//! 进程内只有一份 [`Hub`]（由 `crate::winc::Shared::agents` 持有），各窗口只在界面上读取
//! 其中的快照和连接状态，不各自保存 agent 状态。

pub(crate) mod changes;
pub(crate) mod hub;
pub(crate) mod input;
pub(crate) mod machines;
pub(crate) mod open;
pub(crate) mod ownership;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use winc_agent::{RequestId, SeenMap, State};
use winc_editor::DocumentId;

use crate::field::TextField;

use super::App;

pub(crate) use hub::Hub;
pub(crate) use open::AgentLaunchItem;

/// 看板或总览可见时刷新「已用时间」文字的间隔。
pub(crate) const ELAPSED_TICK: Duration = Duration::from_secs(60);

/// 看板筛选标签。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum AgentFilter {
    /// 全部存活的节点。
    #[default]
    All,
    /// 等待用户处理或出错。
    Need,
    /// 运行中、未上报或未知状态。
    Running,
    /// 已完成。
    Done,
}

impl AgentFilter {
    /// 判断节点状态是否命中当前筛选。
    pub(crate) fn matches(self, state: State) -> bool {
        match self {
            Self::All => state != State::Exited,
            Self::Need => matches!(state, State::Blocked(_) | State::Error),
            Self::Running => matches!(state, State::Working | State::Unreported | State::Unknown),
            Self::Done => state == State::Done,
        }
    }
}

/// 看板、派发树面板、总览与工作区栏上登记的可点击目标。
///
/// 全部目标均保存终端地址（owned `String`）或语义标识，不保存树节点序号，
/// 避免按下与松开之间树结构变化导致打开错误的终端。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AgentTarget {
    /// 点击看板上的节点，打开或切到该 agent 的终端。
    Node(String),
    /// 点击派发树面板中的节点，在当前位置切换。
    HopNode(String),
    /// 点击节点上的改动行数，查看改动差异。
    Changes(String),
    /// 点击工作区/泳道标题上的共用目录改动行数。
    WorktreeChanges(PathBuf),
    /// 切换筛选标签。
    Filter(AgentFilter),
    /// 打开「启动 agent」菜单。
    LaunchMenu,
    /// 直接启动指定命令的 agent。
    Launch(String),
    /// 展开或收起已看过的已完成节点。
    ShowSeen,
    /// 重新检查 `hc` 可执行文件或立即重连。
    Recheck,
    /// 切换右侧派发树面板。
    PanelToggle,
    /// 关闭右侧派发树面板。
    PanelClose,
    /// 拖动右侧派发树面板左边缘调整宽度。
    PanelDivider,
    /// 点击筛选输入框区域。
    QueryField,
    /// 点击左侧工作区栏中的某个工作区。
    Workspace(PathBuf),
    /// 点击左侧工作区栏顶部的「所有工作区」。
    Overview,
    /// 点击左侧工作区栏底部的「打开目录」。
    OpenFolder,
    /// 从总览点击某个工作区泳道中的 agent 节点。
    OpenAgent {
        /// 该 agent 所属的工作区根目录；`None` 表示「其他目录」。
        root: Option<PathBuf>,
        /// 目标终端地址。
        address: String,
    },
    /// 打开 HC 远端机器管理面板。
    HcMachines,
    /// 打开「添加 HC 远端主机」对话框。
    HcMachineAdd,
    /// 点击左侧栏或总览中的某个 HC 远端机器。
    Machine(String),
    /// 在指定 HC 远端机器上新建持久 shell。
    MachineNewTerminal(String),
    /// 在终端中交互登录指定 HC 远端机器。
    MachineLogin(String),
    /// 点击左侧栏或总览中的某个已固定 HC 远端工作区。
    HcWorkspace(winc_config::HcWorkspace),
    /// 在指定 HC 远端工作区中新建持久 shell。
    HcWorkspaceNewTerminal(winc_config::HcWorkspace),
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
            Self::Node(a) => {
                mix(&mut h, b"node:");
                mix(&mut h, a.as_bytes());
            }
            Self::HopNode(a) => {
                mix(&mut h, b"hop:");
                mix(&mut h, a.as_bytes());
            }
            Self::Changes(a) => {
                mix(&mut h, b"chg:");
                mix(&mut h, a.as_bytes());
            }
            Self::WorktreeChanges(p) => {
                mix(&mut h, b"wtchg:");
                mix(&mut h, p.to_string_lossy().as_bytes());
            }
            Self::Filter(f) => mix(&mut h, &[b'f', *f as u8]),
            Self::LaunchMenu => mix(&mut h, b"lmenu"),
            Self::Launch(c) => {
                mix(&mut h, b"launch:");
                mix(&mut h, c.as_bytes());
            }
            Self::ShowSeen => mix(&mut h, b"seen"),
            Self::Recheck => mix(&mut h, b"recheck"),
            Self::PanelToggle => mix(&mut h, b"ptog"),
            Self::PanelClose => mix(&mut h, b"pclose"),
            Self::PanelDivider => mix(&mut h, b"pdiv"),
            Self::QueryField => mix(&mut h, b"query"),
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
            Self::HcMachines => mix(&mut h, b"hc-machines"),
            Self::HcMachineAdd => mix(&mut h, b"hc-machine-add"),
            Self::Machine(name) => {
                mix(&mut h, b"machine:");
                mix(&mut h, name.as_bytes());
            }
            Self::MachineNewTerminal(name) => {
                mix(&mut h, b"machine-term:");
                mix(&mut h, name.as_bytes());
            }
            Self::MachineLogin(name) => {
                mix(&mut h, b"machine-login:");
                mix(&mut h, name.as_bytes());
            }
            Self::HcWorkspace(ws) => {
                mix(&mut h, b"hc-ws:");
                mix(&mut h, ws.machine.as_bytes());
                mix(&mut h, b"|");
                mix(&mut h, ws.path.as_bytes());
            }
            Self::HcWorkspaceNewTerminal(ws) => {
                mix(&mut h, b"hc-ws-term:");
                mix(&mut h, ws.machine.as_bytes());
                mix(&mut h, b"|");
                mix(&mut h, ws.path.as_bytes());
            }
        }
        h
    }
}

/// 每个窗口保存的 Agent 界面状态。
pub(crate) struct AgentState {
    /// 是否正在显示「所有工作区」总览。
    pub(crate) overview: bool,
    /// 总览竖直滚动位置。
    pub(crate) overview_scroll: f32,
    /// 最近一帧绘制的总览滚动区域。
    pub(crate) overview_area: cpui_render::Rect,
    /// 总览内容总高度。
    pub(crate) overview_content_h: f32,
    /// 新打开窗口后待打开的 agent 地址。
    pub(crate) pending_open: Option<String>,
    /// 恢复现场后等待连接就绪再重新连接的 agent 地址。
    pub(crate) pending_restore: Vec<String>,
    /// 本窗口是否已向共享 [`Hub`] 注册。
    pub(crate) connected: bool,
    /// 下一次刷新用时文字的时刻；没有可见 agent 视图时为 `None`。
    pub(crate) next_elapsed_tick: Option<Instant>,
    /// 已看过的已完成/已退出节点：`(地址, 创建时间) -> turn`。
    pub(crate) seen: SeenMap,
    /// 是否展开已看过的节点。
    pub(crate) show_seen: bool,
    /// 当前筛选标签。
    pub(crate) filter: AgentFilter,
    /// 筛选输入框是否打开。
    pub(crate) query_open: bool,
    /// 筛选输入框内容。
    pub(crate) query: TextField,
    /// 看板滚动位置 `(x, y)`。
    pub(crate) scroll: (f32, f32),
    /// 看板内容总宽高 `(w, h)`。
    pub(crate) content: (f32, f32),
    /// 最近一帧绘制的看板滚动区。
    pub(crate) board_area: cpui_render::Rect,
    /// 键盘选中的节点地址。
    pub(crate) focused_address: Option<String>,
    /// 鼠标按下时捕获的地址绑定目标与起始坐标。
    pub(crate) pressed: Option<(AgentTarget, (f32, f32))>,
    /// 派发树右侧面板是否展开。
    pub(crate) panel_open: bool,
    /// 派发树右侧面板宽度（逻辑像素）。
    pub(crate) panel_width: f32,
    /// 派发树面板竖直滚动位置。
    pub(crate) panel_scroll: f32,
    /// 派发树面板内容总高度。
    pub(crate) panel_content_h: f32,
    /// 最近一帧绘制的派发树面板区域。
    pub(crate) panel_area: cpui_render::Rect,
    /// 正在拖动派发树面板宽度：`(按下 x, 初始宽度)`。
    pub(crate) panel_resizing: Option<(f32, f32)>,
    /// 本机检测到以及用户自定义的启动命令列表。
    pub(crate) launch_commands: Vec<AgentLaunchItem>,
    /// 是否已在后台探测过可用 agent 命令。
    pub(crate) launch_probed: bool,
    /// 等待 `terminal.run` 应答的请求编号。
    pub(crate) pending_launches: HashMap<RequestId, String>,
    /// 等待 `terminal.read` 应答的只读输出文档。
    pub(crate) pending_reads: HashMap<RequestId, (DocumentId, String)>,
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
    /// 当前激活的 HC 远端工作区；`None` 表示正在查看本机工作区。
    pub(crate) active_remote: Option<winc_config::HcWorkspace>,
    /// 进入 HC 远端工作区前本机侧栏是否展开，切回本机时恢复。
    pub(crate) prev_sidebar_open: Option<bool>,
    /// 正在等待 `machine.exec` 返回的远端目录浏览请求 `(id, machine, requested_dir)`。
    pub(crate) pending_dir_browse: Option<(RequestId, String, String)>,
}

impl Default for AgentState {
    fn default() -> Self {
        Self {
            overview: false,
            overview_scroll: 0.0,
            overview_area: cpui_render::Rect::default(),
            overview_content_h: 0.0,
            pending_open: None,
            pending_restore: Vec::new(),
            connected: false,
            next_elapsed_tick: None,
            seen: SeenMap::new(),
            show_seen: false,
            filter: AgentFilter::All,
            query_open: false,
            query: TextField::default(),
            scroll: (0.0, 0.0),
            content: (0.0, 0.0),
            board_area: cpui_render::Rect::default(),
            focused_address: None,
            pressed: None,
            panel_open: true,
            panel_width: winc_layout::agents::PANEL_DEFAULT_W,
            panel_scroll: 0.0,
            panel_content_h: 0.0,
            panel_area: cpui_render::Rect::default(),
            panel_resizing: None,
            launch_commands: Vec::new(),
            launch_probed: false,
            pending_launches: HashMap::new(),
            pending_reads: HashMap::new(),
            pending_kill: None,
            pending_actions: HashMap::new(),
            pending_machine_add: None,
            pending_machine_actions: HashMap::new(),
            pending_machine_remove: None,
            active_remote: None,
            prev_sidebar_open: None,
            pending_dir_browse: None,
        }
    }
}

impl App {
    /// Agent 看板模块是否启用；依赖终端模块，终端关闭时视为关闭。
    pub(crate) fn agents_enabled(&self) -> bool {
        self.config.agents_enabled == Some(true) && self.terminal_enabled()
    }

    /// 左侧工作区栏是否显示。
    pub(crate) fn agents_rail_visible(&self) -> bool {
        self.agents_enabled() && !self.is_settings_window()
    }

    /// 返回左侧工作区栏展示的工作区列表（保持 `state.workspaces` 顺序，确保当前目录在内）。
    pub(crate) fn agents_rail_workspaces(&self) -> Vec<PathBuf> {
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
                winc_agent::tree::is_candidate(t, reg.terminals()) && t.state().needs_attention()
            })
            .count()
    }

    /// 返回左栏工作区列表及预规范化路径，供热路径单次计算复用。
    pub(crate) fn agents_rail_workspaces_canon(&self) -> Vec<(PathBuf, PathBuf)> {
        self.agents_rail_workspaces()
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
        let canon_ws = self.agents_rail_workspaces_canon();
        self.agent_owner_in(term, &canon_ws)
    }

    /// 切换「所有工作区」总览。
    pub(in crate::app) fn toggle_agents_overview(&mut self) {
        if !self.agents_enabled() {
            return;
        }
        self.agents.overview = !self.agents.overview;
        if self.agents.overview {
            self.ensure_agents_connected();
            self.refresh_visible_agent_changes();
        }
        self.request_redraw();
    }

    /// 在当前窗口打开 `address`，或通过 [`crate::winc::Request::OpenAgent`] 切到对应工作区窗口。
    pub(crate) fn open_or_switch_agent(&mut self, root: Option<PathBuf>, address: &str) {
        let same_window = match (&root, self.editor.root()) {
            (None, _) => true,
            (Some(target), Some(cur)) => ownership::canonical(target) == ownership::canonical(cur),
            (Some(_), None) => false,
        };
        if same_window {
            self.open_agent(address);
        } else {
            self.agents.overview = false;
            self.link.shared.request(crate::winc::Request::OpenAgent {
                root,
                address: address.to_owned(),
            });
            self.request_redraw();
        }
    }

    /// 跳转到等待时间最久的 agent（多个等待时优先跳过当前已打开的 agent）。
    pub(in crate::app) fn next_waiting_agent(&mut self) {
        if !self.agents_enabled() {
            return;
        }
        let current = self
            .editor
            .active()
            .filter(|d| d.terminal)
            .and_then(|d| self.agent_address_for_doc(d.id))
            .map(str::to_owned);
        let picked = {
            let hub = self.agents_hub();
            let hub = hub.borrow();
            let reg = hub.registry();
            let mut waiting: Vec<&winc_agent::Terminal> = reg
                .iter()
                .filter(|t| {
                    winc_agent::tree::is_candidate(t, reg.terminals())
                        && t.state().needs_attention()
                })
                .collect();
            waiting.sort_by_key(|t| {
                let ts = t.status_ms.filter(|&m| m > 0).unwrap_or(t.created_ms);
                (ts, t.created_ms, t.address.as_str())
            });
            let chosen = waiting
                .iter()
                .find(|t| current.as_deref() != Some(t.address.as_str()))
                .or_else(|| waiting.first())
                .copied();
            chosen.cloned()
        };
        if let Some(term) = picked {
            let owner = self.agent_owner(&term);
            self.open_or_switch_agent(owner, &term.address);
        }
    }

    /// 激活一个 HC 远端工作区：记住它、收起本机侧栏并切换到该工作区的 Agent 看板。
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
        if self.agents.active_remote.is_none() {
            self.agents.prev_sidebar_open = Some(self.panels.sidebar.visible);
            self.set_sidebar(false);
        }
        self.agents.active_remote = Some(norm);
        self.agents.overview = false;
        self.show_agents_board();
        self.request_redraw();
    }

    /// 退出当前 HC 远端工作区并恢复之前的本机侧栏状态。
    pub(crate) fn clear_active_hc_workspace(&mut self) {
        if self.agents.active_remote.take().is_none() {
            return;
        }
        if let Some(was_open) = self.agents.prev_sidebar_open.take() {
            self.set_sidebar(was_open);
        }
        self.request_redraw();
    }

    /// 从左侧工作区栏移除指定的 HC 远端工作区（不影响远端运行中的终端）。
    pub(in crate::app) fn remove_hc_workspace(&mut self, ws: &winc_config::HcWorkspace) {
        let gone = ws.clone();
        self.update_state(move |s| s.agents.remove_hc_workspace(&gone.machine, &gone.path));
        if self.agents.active_remote.as_ref() == Some(ws) {
            self.clear_active_hc_workspace();
        }
        self.request_redraw();
    }

    /// 从左侧工作区栏移除工作区（不影响正在运行的 agent）。
    pub(in crate::app) fn remove_agents_workspace(&mut self, root: &std::path::Path) {
        let gone = root.to_path_buf();
        self.update_state(move |s| s.remove_workspace(&gone));
        self.request_redraw();
    }

    /// 打开工作区时将其记入工作区栏并加载已看过的记录与派发树面板设置。
    pub(in crate::app) fn remember_agents_workspace(&mut self, root: &std::path::Path) {
        self.hydrate_agents_from_state(Some(root));
        if self.agents_enabled() {
            let ws = root.to_path_buf();
            self.update_state(move |s| s.remember_workspace(&ws));
        }
    }

    /// 从 `self.state.agents` 恢复 `seen` 记录以及指定工作区的派发树面板开关与宽度。
    pub(in crate::app) fn hydrate_agents_from_state(&mut self, root: Option<&std::path::Path>) {
        self.agents.seen.clear();
        for (addr, created_ms, turn) in &self.state.agents.seen {
            self.agents.seen.insert((addr.clone(), *created_ms), *turn);
        }
        if let Some(root) = root {
            if let Some(&open) = self.state.agents.panel_open.get(root) {
                self.agents.panel_open = open;
            }
            if let Some(&w) = self.state.agents.panel_width.get(root) {
                self.agents.panel_width = w.clamp(
                    winc_layout::agents::PANEL_MIN_W,
                    winc_layout::agents::PANEL_MAX_W,
                );
            }
        }
    }

    /// 收集当前窗口中所有已打开或待连接的 agent 终端地址（用于保存现场）。
    pub(in crate::app) fn open_agent_addresses(&self) -> Vec<String> {
        let mut out = Vec::new();
        for at in 0..self.terminal.group_count() {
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
        for addr in pending {
            let exists = self.agents_hub().borrow().registry().get(&addr).is_some();
            if exists {
                self.open_agent(&addr);
            }
        }
    }

    /// 打开新窗口后等待执行的 `Request::OpenAgent` 地址。
    pub(crate) fn flush_pending_agent_open(&mut self) {
        if !self.agents_enabled() {
            return;
        }
        if let Some(addr) = self.agents.pending_open.take() {
            self.open_agent(&addr);
        }
    }

    /// 取得进程内共享的 [`Hub`]。
    pub(crate) fn agents_hub(&self) -> Rc<RefCell<Hub>> {
        Rc::clone(&self.link.shared.agents)
    }

    /// 当前窗口是否正在显示需要随时间或事件刷新的 agent 视图。
    pub(crate) fn agents_view_visible(&self) -> bool {
        self.agents.overview
            || self.editor.active().is_some_and(|d| d.agents)
            || self.agents_dispatch_panel_visible()
    }

    /// 当前可见的 agent 视图中是否存在处于 `Working` 状态、需要驱动旋转动画的节点。
    pub(in crate::app) fn agents_spinning(&self) -> bool {
        if !self.agents_enabled() || !self.agents_view_visible() || !self.animations_on() {
            return false;
        }
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        if self.agents.overview || self.editor.active().is_some_and(|d| d.agents) {
            return reg
                .iter()
                .any(|t| {
                    winc_agent::tree::is_candidate(t, reg.terminals())
                        && t.state() == winc_agent::State::Working
                });
        }
        if self.agents_dispatch_panel_visible()
            && let Some(addr) = self.active_agent_address()
        {
            let root = winc_agent::tree::root_address(reg, &addr);
            return reg.iter().any(|t| {
                winc_agent::tree::root_address(reg, &t.address) == root
                    && t.state() == winc_agent::State::Working
            });
        }
        false
    }

    /// 当前激活编辑器终端对应的 agent 地址；非 agent 终端时返回 `None`。
    pub(crate) fn active_agent_address(&self) -> Option<String> {
        let doc = self.editor.active().filter(|d| d.terminal)?;
        self.agent_address_for_doc(doc.id).map(str::to_owned)
    }

    /// 确保当前窗口最左侧存在「Agent 看板」标签（不重复创建）。
    pub(crate) fn ensure_agents_board_tab(&mut self, activate: bool) {
        if !self.agents_enabled() || self.is_settings_window() {
            return;
        }
        let had_active = self.editor.active;
        let index = if let Some(idx) = self.editor.agents_index() {
            idx
        } else {
            let idx = self.editor.new_agents(winc_i18n::t!("agents-board-title"));
            if idx > 0 {
                self.editor.move_document(idx, 0);
                0
            } else {
                idx
            }
        };
        if activate || had_active.is_none() {
            self.activate_tab(index);
        } else if let Some(prev) = had_active {
            let target = if prev >= index && self.editor.documents.len() > 1 {
                (prev + 1).min(self.editor.documents.len() - 1)
            } else {
                prev
            };
            // 新建并移到 0 后恢复原活动标签，避免打断用户已打开的文件。
            if target < self.editor.documents.len() {
                self.activate_tab(target);
            }
        }
        self.ensure_agents_connected();
        self.ensure_agent_commands_probed();
    }

    /// 当前激活的标签是否是 Agent 终端且允许显示右侧派发树面板。
    pub(crate) fn agents_dispatch_panel_eligible(&self) -> bool {
        if !self.agents_enabled() {
            return false;
        }
        let Some(doc) = self.editor.active().filter(|d| d.terminal) else {
            return false;
        };
        let Some(addr) = self.agent_address_for_doc(doc.id) else {
            return false;
        };
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        let Some(term) = reg.get(addr) else {
            return false;
        };
        winc_agent::tree::is_candidate(term, reg.terminals())
    }

    /// 右侧派发树面板当前是否实际展开显示。
    pub(crate) fn agents_dispatch_panel_visible(&self) -> bool {
        self.agents.panel_open
            && self.layout.editor.w >= winc_layout::agents::PANEL_AUTO_COLLAPSE_W
            && self.agents_dispatch_panel_eligible()
    }

    /// 打开或切到当前窗口唯一的 Agent 看板标签。
    pub(in crate::app) fn show_agents_board(&mut self) {
        if !self.agents_enabled() {
            return;
        }
        self.agents.overview = false;
        self.ensure_agents_connected();
        self.ensure_agent_commands_probed();
        self.refresh_visible_agent_changes();
        if let Some(index) = self.editor.agents_index() {
            self.activate_tab(index);
        } else {
            let index = self.editor.new_agents(winc_i18n::t!("agents-board-title"));
            self.activate_tab(index);
        }
        self.relayout();
        self.request_redraw();
    }

    /// 切换右侧派发树面板展开状态，并在结束时只改变一次终端尺寸。
    pub(in crate::app) fn toggle_dispatch_tree(&mut self) {
        if !self.agents_enabled() {
            return;
        }
        self.agents.panel_open = !self.agents.panel_open;
        if let Some(root) = self.editor.root().map(std::path::Path::to_path_buf) {
            let open = self.agents.panel_open;
            self.update_state(move |s| s.agents.set_panel_open(&root, open));
        }
        self.relayout();
        self.sync_terminal();
        self.request_redraw();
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
        self.agents.next_elapsed_tick = None;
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
        self.terminal.groups.push(crate::app::terminal::groups::TermGroup {
            tabs: Vec::new(),
            active: 0,
            strip: Default::default(),
            share: 1.0,
            dock: crate::app::terminal::Dock::Primary,
            editor: Some(doc_id),
            shown: true,
        });
        self.activate_tab(doc_idx);
    }

    /// 模块开关发生变化后同步连接、看板标签和界面状态。
    pub(crate) fn agents_module_changed(&mut self) {
        if !self.agents_enabled() {
            self.leave_agents();
            self.agents.overview = false;
            self.agents.next_elapsed_tick = None;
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
            self.place_traffic_lights();
            self.relayout();
        } else {
            self.place_traffic_lights();
            self.ensure_agents_board_tab(true);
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
        if !self.agents_view_visible() {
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

    fn sample_terminal(address: &str, parent: Option<&str>, created_ms: u64) -> Terminal {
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
    fn agents_module_depends_on_terminal_module() {
        let mut app = snapshot::blank_app(false);
        assert!(!app.agents_enabled());
        assert!(!app.agents_hub().borrow().has_client());

        // 仅设置 agents_enabled 而关闭终端时视为关闭。
        app.config.agents_enabled = Some(true);
        app.config.terminal_enabled = Some(false);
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
        app.agents.overview = true;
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
    fn board_tab_is_singleton_surface_and_never_unsaved_or_backed_up() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.show_agents_board();
        assert_eq!(app.editor.tab_count(), 1);
        let id = app.editor.active().unwrap().id;
        assert!(app.editor.active().unwrap().agents);
        assert!(app.editor.active().unwrap().is_surface());
        assert!(!crate::app::lifecycle::closing::is_unsaved_untitled(
            app.editor.active().unwrap()
        ));
        assert!(app.session_tab(app.editor.active().unwrap()).is_none());

        // 再次打开时切到原有标签，不重复创建。
        app.show_agents_board();
        assert_eq!(app.editor.tab_count(), 1);
        assert_eq!(app.editor.active().unwrap().id, id);

        // 关闭模块时自动关闭看板标签。
        app.config.agents_enabled = Some(false);
        app.agents_module_changed();
        assert_eq!(app.editor.tab_count(), 0);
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

        let rect = cpui_render::Rect::new(20.0, 60.0, 344.0, 66.0);
        app.hits.agents.push((rect, AgentTarget::Node("t7".into())));
        app.agents_mouse_down(0, (40.0, 80.0));

        // 模拟按下与松开之间插入了更新的根节点，列表顺序改变。
        let newer = sample_terminal("t99", None, 500);
        let old = sample_terminal("t7", None, 100);
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![newer, old], 2);
        app.hits.agents.clear();
        app.hits.agents.push((rect, AgentTarget::Node("t99".into())));

        app.pointer.mouse = (40.0, 80.0);
        app.agents_mouse_up();
        // 仍然打开按下时的 t7，而不是新排在 index 0 的 t99。
        assert_eq!(app.terminal.want_attach, vec![Some("t7".into())]);
    }

    #[test]
    fn dispatch_panel_auto_collapses_below_720px() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.agents.panel_open = true;
        app.layout.editor = cpui_render::Rect::new(0.0, 0.0, 640.0, 500.0);
        assert!(!app.agents_dispatch_panel_visible());
    }

    #[test]
    fn board_keyboard_navigation_and_filter_field() {
        use winit::keyboard::NamedKey;

        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.show_agents_board();
        let root = sample_terminal("t1", None, 100);
        let child1 = sample_terminal("t2", Some("t1"), 200);
        let child2 = sample_terminal("t3", Some("t1"), 300);
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![root, child1, child2], 1);

        let forest = app.agents_board_forest();
        assert_eq!(
            input::move_focus_for_test(&forest, None, NamedKey::ArrowRight).as_deref(),
            Some("t1")
        );
        assert_eq!(
            input::move_focus_for_test(&forest, Some("t1"), NamedKey::ArrowRight).as_deref(),
            Some("t2")
        );
        assert_eq!(
            input::move_focus_for_test(&forest, Some("t2"), NamedKey::ArrowDown).as_deref(),
            Some("t3")
        );
        assert_eq!(
            input::move_focus_for_test(&forest, Some("t3"), NamedKey::ArrowUp).as_deref(),
            Some("t2")
        );
        assert_eq!(
            input::move_focus_for_test(&forest, Some("t2"), NamedKey::ArrowLeft).as_deref(),
            Some("t1")
        );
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
    fn hop_agent_replaces_current_agent_tab() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        let t1 = sample_terminal("t1", None, 100);
        let t2 = sample_terminal("t2", None, 200);
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![t1, t2], 1);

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

        app.hop_agent("t2");
        assert!(app.editor.document(first_doc).is_none());
        assert_eq!(app.terminal.want_attach, vec![Some("t2".into())]);
    }

    #[test]
    fn overview_isolates_hits_from_hidden_sidebar_and_editor() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.layout.window = cpui_render::Rect::new(0.0, 0.0, 1280.0, 820.0);
        app.layout.rail = cpui_render::Rect::new(0.0, 0.0, 56.0, 794.0);
        app.layout.status = cpui_render::Rect::new(0.0, 794.0, 1280.0, 26.0);
        app.layout.sidebar = cpui_render::Rect::new(56.0, 0.0, 240.0, 794.0);
        app.layout.tree = cpui_render::Rect::new(56.0, 60.0, 240.0, 734.0);
        app.layout.editor = cpui_render::Rect::new(296.0, 40.0, 984.0, 754.0);
        app.agents.overview = true;
        app.agents.overview_area = cpui_render::Rect::new(56.0, 50.0, 1224.0, 744.0);

        // 点击隐藏的文件树或编辑区空白处不会穿透到下层控件。
        assert_eq!(
            app.target_at(100.0, 200.0),
            crate::app::input::mouse::Target::None
        );
        assert_eq!(
            app.target_at(500.0, 300.0),
            crate::app::input::mouse::Target::None
        );
        // 滚轮在总览内容区只滚动总览。
        assert_eq!(
            app.scroll_target_at(500.0, 300.0),
            crate::app::scroll::ScrollTarget::AgentsBoard
        );
        // 命中总览中登记的 agent 节点时正常返回 Target::Agent。
        let node_rect = cpui_render::Rect::new(80.0, 120.0, 260.0, 52.0);
        app.hits.agents.push((
            node_rect,
            AgentTarget::OpenAgent {
                root: Some(PathBuf::from("/repo")),
                address: "t7".into(),
            },
        ));
        assert_eq!(
            app.target_at(120.0, 140.0),
            crate::app::input::mouse::Target::Agent(0)
        );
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
    fn seen_and_panel_width_persist_in_state() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.state.agents.mark_seen("t5", 100, 2);
        app.state.agents.set_panel_open(std::path::Path::new("/repo"), false);
        app.state.agents.set_panel_width(std::path::Path::new("/repo"), 340.0);

        app.hydrate_agents_from_state(Some(std::path::Path::new("/repo")));
        assert_eq!(app.agents.seen.get(&("t5".into(), 100)), Some(&2));
        assert!(!app.agents.panel_open);
        assert!((app.agents.panel_width - 340.0).abs() < f32::EPSILON);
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
