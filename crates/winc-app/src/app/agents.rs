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
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use winc_agent::{RequestId, SeenMap, State};
use winc_editor::DocumentId;
use winc_layout::SidebarView;

use crate::field::TextField;

use super::App;

pub(crate) use hub::Hub;
pub(crate) use open::AgentLaunchItem;

/// 侧栏 Agent 列表可见时刷新「已用时间」文字的间隔。
pub(crate) const ELAPSED_TICK: Duration = Duration::from_secs(60);

/// 侧栏 Agent 列表的过滤范围（由最左侧工作区栏决定）。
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

/// 侧栏列表、派发树面板、顶栏与工作区栏上登记的可点击目标。
///
/// 全部目标均保存终端地址（owned `String`）或语义标识，不保存树节点序号，
/// 避免按下与松开之间树结构变化导致打开错误的终端。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AgentTarget {
    /// 点击派发树面板中的节点，在当前槽位切换。
    HopNode(String),
    /// 点击侧栏顶部的「N 个等你处理」跳转条。
    JumpWaiting,
    /// 展开或收起指定分组下的「已退出 N」折叠项。
    ToggleExited(String),
    /// 点击顶栏的「改动 +X -Y」标签。
    ChangesTab,
    /// 点击顶栏右侧的「并排」按钮。
    ToggleSideBySide,
    /// 打开「启动 agent」菜单。
    LaunchMenu,
    /// 重新检查 `hc` 可执行文件或立即重连。
    Recheck,
    /// 切换右侧派发树面板。
    PanelToggle,
    /// 关闭右侧派发树面板。
    PanelClose,
    /// 拖动右侧派发树面板左边缘调整宽度。
    PanelDivider,
    /// 点击左侧工作区栏中的某个本机工作区。
    Workspace(PathBuf),
    /// 点击左侧工作区栏顶部的「所有工作区」。
    Overview,
    /// 点击左侧工作区栏的「+ 添加工作区或主机」。
    OpenFolder,
    /// 点击侧栏中的某个 agent 项（必要时先切工作区再打开）。
    OpenAgent {
        /// 该 agent 所属的工作区根目录；`None` 表示当前窗口或远端。
        root: Option<PathBuf>,
        /// 目标终端地址。
        address: String,
    },
    /// 打开 HC 远端机器管理面板。
    HcMachines,
    /// 点击左侧栏中的某个 HC 远端机器。
    Machine(String),
    /// 点击左侧栏中的某个已固定 HC 远端工作区。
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
            Self::HopNode(a) => {
                mix(&mut h, b"hop:");
                mix(&mut h, a.as_bytes());
            }
            Self::JumpWaiting => mix(&mut h, b"jump-wait"),
            Self::ToggleExited(k) => {
                mix(&mut h, b"exited:");
                mix(&mut h, k.as_bytes());
            }
            Self::ChangesTab => mix(&mut h, b"chg-tab"),
            Self::ToggleSideBySide => mix(&mut h, b"side-by-side"),
            Self::LaunchMenu => mix(&mut h, b"lmenu"),
            Self::Recheck => mix(&mut h, b"recheck"),
            Self::PanelToggle => mix(&mut h, b"ptog"),
            Self::PanelClose => mix(&mut h, b"pclose"),
            Self::PanelDivider => mix(&mut h, b"pdiv"),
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

/// 每个窗口保存的 Agent 界面状态。
pub(crate) struct AgentState {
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
    pub(crate) query: TextField,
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
    /// 鼠标按下时捕获的地址绑定目标与起始坐标。
    pub(crate) pressed: Option<(AgentTarget, (f32, f32))>,
    /// 派发树右侧面板是否展开。
    pub(crate) panel_open: bool,
    /// 进入「并排」前派发树面板是否展开；期间若手动开关派发树则置为 `None`。
    pub(crate) panel_open_before_side: Option<bool>,
    /// 顶栏右侧「并排」与「派发树」按钮占用的预留宽度。
    pub(crate) top_bar_controls_w: f32,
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
    /// 已退出 agent 对应的只读输出标签映射（切换主 agent 时一并关闭其他主树的输出标签）。
    pub(crate) output_docs: HashMap<DocumentId, String>,
    /// 分栏异步附着新主 agent 标签后待关闭的其他主树标签。
    pub(crate) pending_close_after_open: Vec<DocumentId>,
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
            scope: AgentScope::CurrentWorkspace,
            slot_scope: None,
            current_address: None,
            exited_open: HashSet::new(),
            sidebar_scroll: 0.0,
            sidebar_area: cpui_render::Rect::default(),
            sidebar_content_h: 0.0,
            query_rect: cpui_render::Rect::default(),
            query: TextField::default(),
            pending_open: None,
            pending_restore: Vec::new(),
            connected: false,
            next_elapsed_tick: None,
            seen: SeenMap::new(),
            pressed: None,
            panel_open: true,
            panel_open_before_side: None,
            top_bar_controls_w: 0.0,
            panel_width: winc_layout::agents::PANEL_DEFAULT_W,
            panel_scroll: 0.0,
            panel_content_h: 0.0,
            panel_area: cpui_render::Rect::default(),
            panel_resizing: None,
            launch_commands: Vec::new(),
            launch_probed: false,
            pending_launches: HashMap::new(),
            pending_reads: HashMap::new(),
            output_docs: HashMap::new(),
            pending_close_after_open: Vec::new(),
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
        (self.panels.sidebar.visible && self.panels.sidebar.view == SidebarView::Agents)
            || self.active_agent_address().is_some()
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
        if self.panels.sidebar.visible && self.panels.sidebar.view == SidebarView::Agents {
            return reg.iter().any(|t| {
                winc_agent::tree::is_candidate(t, reg.terminals()) && t.state() == State::Working
            });
        }
        if let Some(addr) = self.active_agent_address() {
            if reg.get(&addr).is_some_and(|t| t.state() == State::Working) {
                return true;
            }
            if self.agents_dispatch_panel_visible() {
                let root = winc_agent::tree::root_address(reg, &addr);
                return reg.iter().any(|t| {
                    winc_agent::tree::root_address(reg, &t.address) == root
                        && t.state() == State::Working
                });
            }
        }
        false
    }

    /// 当前激活编辑器终端对应的 agent 地址；非 agent 终端时返回 `None`。
    pub(crate) fn active_agent_address(&self) -> Option<String> {
        let doc = self.editor.active().filter(|d| d.terminal)?;
        self.agent_address_for_doc(doc.id).map(str::to_owned)
    }

    /// 统计 `address` 所在派发树的 `(总节点数, 待处理数, 运行中数, 已完成数)`。
    pub(crate) fn agent_tree_stats(&self, address: &str) -> Option<(usize, usize, usize, usize)> {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        let term = reg.get(address)?;
        if !winc_agent::tree::is_candidate(term, reg.terminals()) {
            return None;
        }
        let root = winc_agent::tree::root_address(reg, address);
        let seen = SeenMap::new();
        let opts = winc_agent::TreeOptions {
            show_seen: true,
            open_address: Some(address),
            seen: &seen,
        };
        let members = reg
            .iter()
            .filter(|t| winc_agent::tree::root_address(reg, &t.address) == root);
        let forest = winc_agent::tree::build_subset(members, reg, &opts);
        let mut need = 0;
        let mut run = 0;
        let mut done = 0;
        for node in &forest.nodes {
            if let Some(t) = reg.get(&node.address) {
                match t.state() {
                    State::Blocked(_) | State::Error => need += 1,
                    State::Working => run += 1,
                    State::Done => done += 1,
                    _ => {}
                }
            }
        }
        Some((forest.nodes.len(), need, run, done))
    }

    /// 当前活动 agent 所在派发树的 `(总节点数, 待处理数, 运行中数, 已完成数)`。
    pub(crate) fn active_agent_tree_stats(&self) -> Option<(usize, usize, usize, usize)> {
        let addr = self.active_agent_address()?;
        self.agent_tree_stats(&addr)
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

    /// 当前屏幕可见 agent 所在派发树的 `(总节点数, 待处理数, 运行中数, 已完成数)`。
    pub(crate) fn visible_agent_tree_stats(&self) -> Option<(usize, usize, usize, usize)> {
        let addr = self.visible_agent_address()?;
        self.agent_tree_stats(&addr)
    }

    /// 任一可见窗格当前是否正在展开显示右侧派发树面板（分栏时按包含 agent 终端的窗格宽度判断）。
    pub(crate) fn any_agent_dispatch_panel_visible(&self) -> bool {
        if !self.editor.panes.is_split() {
            return self.agents_dispatch_panel_visible();
        }
        if !self.agents_enabled() || !self.agents.panel_open {
            return false;
        }
        if !self
            .visible_agent_tree_stats()
            .is_some_and(|(total, ..)| total > 1)
        {
            return false;
        }
        if self.active_agent_address().is_some() {
            return self.layout.editor.w >= winc_layout::agents::PANEL_AUTO_COLLAPSE_W;
        }
        for pane in &self.editor.panes.others {
            if let Some(doc_id) = pane.active
                && self.agent_address_for_doc(doc_id).is_some()
                && let Some(rects) = self.panes.rects.iter().find(|r| r.id == pane.id)
            {
                return rects.editor.w >= winc_layout::agents::PANEL_AUTO_COLLAPSE_W;
            }
        }
        false
    }

    /// 当前激活的标签是否是 Agent 终端且其派发树包含至少 2 个节点（单节点不占右侧栏）。
    pub(crate) fn agents_dispatch_panel_eligible(&self) -> bool {
        if !self.agents_enabled() {
            return false;
        }
        self.active_agent_tree_stats()
            .is_some_and(|(total, ..)| total > 1)
    }

    /// 右侧派发树面板当前是否实际展开显示。
    pub(crate) fn agents_dispatch_panel_visible(&self) -> bool {
        self.agents.panel_open
            && self.layout.editor.w >= winc_layout::agents::PANEL_AUTO_COLLAPSE_W
            && self.agents_dispatch_panel_eligible()
    }

    /// 启用 Agent 模块后在启动/切入工作区时将侧栏默认切到 `Agent` 列表并连接 `hc`。
    pub(crate) fn init_agents_sidebar(&mut self) {
        if !self.agents_enabled() || self.is_settings_window() {
            return;
        }
        if self.panels.sidebar.view == SidebarView::Files {
            self.panels.sidebar.view = SidebarView::Agents;
        }
        self.ensure_agents_connected();
        self.ensure_agent_commands_probed();
    }

    /// 切换右侧派发树面板展开状态，并在结束时只改变一次终端尺寸。
    pub(in crate::app) fn toggle_dispatch_tree(&mut self) {
        if !self.agents_enabled() {
            return;
        }
        self.agents.panel_open = !self.agents.panel_open;
        // 并排期间手动开关派发树时，退出并排不再强行覆盖用户的新选择。
        self.agents.panel_open_before_side = None;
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
        self.agents.current_address = Some(address.to_owned());
    }

    /// 模块开关发生变化后同步连接、侧栏视图和界面状态。
    pub(crate) fn agents_module_changed(&mut self) {
        if !self.agents_enabled() {
            self.leave_agents();
            self.agents.next_elapsed_tick = None;
            self.agents.active_remote = None;
            self.agents.scope = AgentScope::CurrentWorkspace;
            self.agents.panel_open_before_side = None;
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
            if self.agents_side_by_side_active() {
                self.unsplit_editor();
            }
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
    fn dispatch_panel_hidden_for_single_node_and_shown_for_multi_node() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.agents.panel_open = true;
        app.layout.editor = cpui_render::Rect::new(0.0, 0.0, 1000.0, 600.0);
        let solo = sample_terminal("t1", None, 100);
        app.agents_hub().borrow_mut().replace_for_test(vec![solo], 1);
        app.attach_agent_tab_for_test("t1");
        assert!(!app.agents_dispatch_panel_eligible());
        assert!(!app.agents_dispatch_panel_visible());

        let t1 = sample_terminal("t1", None, 100);
        let t2 = sample_terminal("t2", Some("t1"), 200);
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![t1, t2], 2);
        assert!(app.agents_dispatch_panel_eligible());
        assert!(app.agents_dispatch_panel_visible());
    }

    #[test]
    fn side_by_side_toggles_split_and_restores_dispatch_panel_state() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.agents.connected = true;
        app.agents.launch_probed = true;
        let dir = std::env::temp_dir().join(format!("noel-sbs-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        app.open_folder_now(&dir);
        app.git.root = Some(dir.clone());
        let mut t1 = sample_terminal("t1", None, 100);
        t1.cwd = dir.clone();
        let mut t2 = sample_terminal("t2", Some("t1"), 200);
        t2.cwd = dir.clone();
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![t1, t2], 1);
        app.agents_hub().borrow_mut().changes.insert_for_test(
            &dir,
            winc_editor::git::WorktreeDiffSummary {
                root: ownership::canonical(&dir),
                added: 5,
                deleted: 2,
                untracked: 0,
                includes_committed: false,
                base_ref: "HEAD".into(),
                files: Vec::new(),
            },
        );
        app.attach_agent_tab_for_test("t1");
        app.agents.panel_open = true;

        app.toggle_agent_side_by_side();
        assert!(app.agents_side_by_side_active());
        assert!(!app.agents.panel_open);
        assert_eq!(app.agents.panel_open_before_side, Some(true));
        // 焦点仍在左侧 agent 终端窗格。
        assert!(app.active_agent_address().as_deref() == Some("t1"));

        // 关闭并排自动恢复开启前的派发树状态。
        app.toggle_agent_side_by_side();
        assert!(!app.agents_side_by_side_active());
        assert!(app.agents.panel_open);
        assert_eq!(app.agents.panel_open_before_side, None);

        // 再次开启并排，期间手动切换派发树后关闭并排以手动为准。
        app.toggle_agent_side_by_side();
        assert!(!app.agents.panel_open);
        app.toggle_dispatch_tree();
        assert!(app.agents.panel_open);
        assert_eq!(app.agents.panel_open_before_side, None);
        app.toggle_agent_side_by_side();
        assert!(app.agents.panel_open);

        let _ = std::fs::remove_dir_all(&dir);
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
    fn same_root_keeps_tabs_while_switching_root_closes_other_roots() {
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

        // 同一主 agent 树内打开子 agent：保留 t1 并排入 t1_child。
        app.open_agent("t1_child");
        assert!(app.editor.document(first_doc).is_some());
        assert_eq!(app.find_agent_document("t1"), Some(first_doc));
        assert!(
            app.terminal
                .want_attach
                .iter()
                .any(|a| a.as_deref() == Some("t1_child"))
        );
        assert!(app.editor.document(file_doc).is_some());

        // 切换到另一个主 agent t2：关闭 t1，保留普通文件标签。
        app.open_agent("t2");
        assert!(app.editor.document(first_doc).is_none());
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

        // 再切回 t1：关闭 t3 的只读输出标签，普通文件标签依然保留。
        app.open_agent("t1");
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
