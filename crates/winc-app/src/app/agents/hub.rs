//! 进程内各窗口共用的 `hc` 连接中心。
//!
//! 只在界面线程上使用，由 `crate::winc::Shared::agents` 持有。后台线程只负责通过
//! [`winc_agent::Client`] 收发 JSON-RPC 并经 `UserEvent::Agents` 唤醒界面线程。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use winc_agent::checkpoint::CheckpointStore;
use winc_agent::{
    Client, ClientConfig, ClientEvent, ConnectionState, Machine, Registry, RequestId, RpcRequest,
    RpcResponse, State,
};

use crate::app::UserEvent;

/// 窗口在 [`Hub`] 中的标识：应用层分配的窗口编号，独立测试窗口为 `None`。
pub(crate) type Owner = Option<crate::winc::WindowKey>;

/// 一条已返回的 RPC 结果。
pub(crate) type RpcReply = (RequestId, Result<RpcResponse, String>);

/// 后台 `common_dir` 查询结果。
type CommonDirEntry = (PathBuf, Option<PathBuf>);

/// 进程内唯一一份 `hc` 客户端与 [`Registry`]。
pub(crate) struct Hub {
    client: Option<Client>,
    registry: Registry,
    machines: Vec<Machine>,
    machines_refresh_id: Option<RequestId>,
    state: ConnectionState,
    users: Vec<Owner>,
    revision: u64,
    /// 有标题以外的变化，改动行数可能过时。
    diff_stale: bool,
    hc_path: Option<PathBuf>,
    pending_rpc: HashMap<RequestId, Owner>,
    rpc_inbox: HashMap<Owner, Vec<RpcReply>>,
    /// 已缓存的目录 -> Git 公共目录映射（`None` 表示非 Git 仓库或查询失败）。
    common_dirs: HashMap<PathBuf, Option<PathBuf>>,
    /// 正在后台查询 `common_dir` 的规范化目录集合。
    probing_dirs: HashSet<PathBuf>,
    common_dir_ch: (Sender<CommonDirEntry>, Receiver<CommonDirEntry>),
    /// 已锁定的根节点归属：`(root_addr, created_ms) -> workspace_root`。
    pub(crate) sticky_owners: HashMap<(String, u64), PathBuf>,
    /// 共享的工作树改动统计缓存与节流刷新器。
    pub(crate) changes: super::changes::ChangesCache,
    /// AI 原生任务看板存储（测试模式仅存内存，避免污染用户目录）。
    pub(crate) boards: winc_agent::board::BoardStore,
    /// Git shadow repo 代码快照存储（测试模式默认关闭以免触发真实 git）。
    checkpoints: Option<Arc<CheckpointStore>>,
    /// 测试记录的已发起 RPC 请求（用于断言绝不发送 `terminal.kill`）。
    #[cfg(test)]
    sent_requests: Vec<RpcRequest>,
    #[cfg(test)]
    pub(crate) simulate_replies: bool,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            client: None,
            registry: Registry::new(),
            machines: Vec::new(),
            machines_refresh_id: None,
            state: ConnectionState::Off,
            users: Vec::new(),
            revision: 0,
            diff_stale: false,
            hc_path: None,
            pending_rpc: HashMap::new(),
            rpc_inbox: HashMap::new(),
            common_dirs: HashMap::new(),
            probing_dirs: HashSet::new(),
            common_dir_ch: mpsc::channel(),
            sticky_owners: HashMap::new(),
            changes: super::changes::ChangesCache::default(),
            boards: if cfg!(test) {
                winc_agent::board::BoardStore::in_memory()
            } else {
                let file = winc_config::state_path()
                    .and_then(|p| p.parent().map(|d| d.join("boards.json")));
                winc_agent::board::BoardStore::load(file)
            },
            checkpoints: if cfg!(test) {
                None
            } else {
                CheckpointStore::default_local().map(Arc::new)
            },
            #[cfg(test)]
            sent_requests: Vec::new(),
            #[cfg(test)]
            simulate_replies: false,
        }
    }
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentsHub")
            .field("connected", &self.client.is_some())
            .field("state", &self.state)
            .field("users", &self.users.len())
            .field("terminals", &self.registry.len())
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

impl Hub {
    /// 登记使用窗口 `owner`，尚未连接时使用登录 shell 的环境查找 `hc` 并启动客户端。
    pub(crate) fn attach(
        &mut self,
        owner: Owner,
        shell: winc_editor::shell::Shell,
        proxy: Option<crate::winc::WindowProxy>,
    ) {
        if !self.users.contains(&owner) {
            self.users.push(owner);
        }
        if self.client.is_some() {
            return;
        }
        let lookup = move || shell.find("hc");
        let cfg = ClientConfig::new(lookup);
        self.start_client(cfg, proxy);
    }

    /// 供测试注入自定义 [`ClientConfig`]（如假 `hc` 或空查找）。
    #[cfg(test)]
    pub(crate) fn attach_with_config(
        &mut self,
        owner: Owner,
        config: ClientConfig,
        proxy: Option<crate::winc::WindowProxy>,
    ) {
        if !self.users.contains(&owner) {
            self.users.push(owner);
        }
        if self.client.is_some() {
            return;
        }
        self.start_client(config, proxy);
    }

    fn start_client(&mut self, config: ClientConfig, proxy: Option<crate::winc::WindowProxy>) {
        let proxy = proxy.map(|p| p.active());
        let wake = move || {
            if let Some(proxy) = &proxy {
                let _ = proxy.send_event(UserEvent::Agents);
            }
        };
        self.state = ConnectionState::Connecting;
        self.client = Some(Client::start(config, wake));
    }

    /// 注销窗口 `owner`；所有窗口都已注销时停止客户端子进程。
    pub(crate) fn leave(&mut self, owner: Owner) {
        self.users.retain(|u| *u != owner);
        self.rpc_inbox.remove(&owner);
        if self.users.is_empty() {
            self.stop_all();
        }
    }

    /// 停止 `hc connect` 子进程；不影响 `hc` 后台服务和 agent。
    pub(crate) fn stop_all(&mut self) {
        if let Some(mut client) = self.client.take() {
            client.stop();
        }
        self.users.clear();
        self.pending_rpc.clear();
        self.rpc_inbox.clear();
        self.machines_refresh_id = None;
        self.state = ConnectionState::Off;
    }

    /// 返回共享的代码快照存储（若可用）。
    pub(crate) fn checkpoints(&self) -> Option<Arc<CheckpointStore>> {
        self.checkpoints.clone()
    }

    /// 供测试注入隔离的临时目录快照存储。
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn set_checkpoints_for_test(&mut self, store: Arc<CheckpointStore>) {
        self.checkpoints = Some(store);
    }

    /// 在后台线程异步拍摄指定目录的代码快照（失败静默，不打断界面）。
    pub(crate) fn snapshot_cwd(&self, cwd: PathBuf, terminal: String) {
        let Some(store) = self.checkpoints.clone() else {
            return;
        };
        winc_editor::background::spawn_blocking(move || {
            let _ = store.snapshot_for_session(&cwd, terminal);
        });
    }

    /// 取出后台客户端攒下的全部事件以及后台 `common_dir` / 改动行数查询结果；返回界面内容是否发生变化。
    pub(crate) fn drain(&mut self) -> bool {
        let mut changed = false;
        while let Ok((dir, common)) = self.common_dir_ch.1.try_recv() {
            self.probing_dirs.remove(&dir);
            if self.common_dirs.insert(dir, common).is_none() {
                changed = true;
            }
        }
        if self.changes.drain(std::time::Instant::now()) {
            changed = true;
        }
        let Some(client) = self.client.as_ref() else {
            if changed {
                self.revision = self.revision.wrapping_add(1);
            }
            return changed;
        };
        if self.hc_path.is_none() {
            self.hc_path = client.hc_path();
        }
        let events = client.drain();
        if events.is_empty() {
            if changed {
                self.revision = self.revision.wrapping_add(1);
            }
            return changed;
        }
        let mut refresh_needed = false;
        for event in events {
            match event {
                ClientEvent::State(next) => {
                    if self.state != next {
                        self.state = next;
                        changed = true;
                    }
                }
                ClientEvent::Machines(list) => {
                    if self.machines != list {
                        self.machines = list;
                        changed = true;
                    }
                }
                ClientEvent::Snapshot { seq, terminals }
                | ClientEvent::Missed { seq, terminals } => {
                    if self.registry.replace(terminals, seq) {
                        changed = true;
                        self.diff_stale = true;
                    }
                }
                ClientEvent::Event { seq, event } => {
                    if let winc_agent::Event::Created(ref term)
                    | winc_agent::Event::Restarted(ref term) = *event
                        && let Some(machine) = term.machine()
                        && !self.machines.iter().any(|m| m.name == machine)
                    {
                        refresh_needed = true;
                    }
                    let status_addr = match &*event {
                        winc_agent::Event::Status { address, .. } => Some(address.clone()),
                        _ => None,
                    };
                    let prev_state = status_addr
                        .as_deref()
                        .and_then(|addr| self.registry.get(addr))
                        .map(winc_agent::Terminal::state);
                    let title = matches!(*event, winc_agent::Event::Title { .. });
                    if self.registry.apply(*event, seq) {
                        changed = true;
                        self.diff_stale |= !title;
                        if let Some(addr) = status_addr
                            && let Some(term) = self.registry.get(&addr)
                            && winc_agent::tree::is_local(&addr)
                            && winc_agent::describe::chat_agent(term).is_some()
                        {
                            let from = prev_state.unwrap_or(State::Unreported);
                            let to = term.state();
                            let enter_work = !matches!(from, State::Working | State::Blocked(_))
                                && to == State::Working;
                            let leave_work = matches!(from, State::Working | State::Blocked(_))
                                && matches!(to, State::Idle | State::Done);
                            if enter_work || leave_work {
                                let cwd = term
                                    .foreground
                                    .as_ref()
                                    .map_or_else(|| term.cwd.clone(), |f| f.cwd.clone());
                                self.snapshot_cwd(
                                    cwd,
                                    format!("terminal/{addr}/{}", term.created_ms),
                                );
                            }
                        }
                    }
                }
                ClientEvent::Response { id, result } => {
                    if self.machines_refresh_id == Some(id) {
                        self.machines_refresh_id = None;
                        if let Ok(RpcResponse::Machines(list)) = result
                            && self.machines != list
                        {
                            self.machines = list;
                            changed = true;
                        }
                    } else if let Some(owner) = self.pending_rpc.remove(&id) {
                        self.rpc_inbox.entry(owner).or_default().push((id, result));
                    }
                }
            }
        }
        if refresh_needed {
            self.refresh_machines();
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    /// 取走「改动行数可能过时」的标记：标题变化不算，不为它运行 `git`。
    pub(crate) fn take_diff_stale(&mut self) -> bool {
        std::mem::take(&mut self.diff_stale)
    }

    /// 重新检查 `hc` 可执行文件或立即重连。
    pub(crate) fn recheck(&mut self) {
        if let Some(client) = &self.client {
            client.recheck();
        }
    }

    /// 发送一个 RPC 请求，结果投递给 `owner` 的收件箱。
    pub(crate) fn request(&mut self, owner: Owner, req: RpcRequest) -> Option<RequestId> {
        #[cfg(test)]
        self.sent_requests.push(req.clone());
        #[cfg(test)]
        if self.simulate_replies {
            return Some(self.sent_requests.len() as RequestId);
        }
        let id = self.client.as_ref()?.request(req)?;
        self.pending_rpc.insert(id, owner);
        Some(id)
    }

    /// 返回测试期间发起的全部 RPC 请求。
    #[cfg(test)]
    pub(crate) fn sent_requests_for_test(&self) -> &[RpcRequest] {
        &self.sent_requests
    }

    /// 取走发给 `owner` 的全部 RPC 应答。
    pub(crate) fn take_responses(&mut self, owner: Owner) -> Vec<RpcReply> {
        self.rpc_inbox.remove(&owner).unwrap_or_default()
    }

    /// 是否有已启动的客户端。
    #[cfg(test)]
    pub(crate) fn has_client(&self) -> bool {
        self.client.is_some()
    }

    /// 当前终端注册表。
    pub(crate) fn registry(&self) -> &Registry {
        &self.registry
    }

    /// 当前已添加的远端 `hc` 机器列表。
    pub(crate) fn machines(&self) -> &[Machine] {
        &self.machines
    }

    /// 按名称查找远端 `hc` 机器。
    pub(crate) fn machine(&self, name: &str) -> Option<&Machine> {
        self.machines.iter().find(|m| m.name == name)
    }

    /// 在后台刷新远端 `hc` 机器列表（已有刷新在途或未连接时跳过）。
    pub(crate) fn refresh_machines(&mut self) {
        if self.machines_refresh_id.is_some() {
            return;
        }
        let Some(client) = self.client.as_ref() else {
            return;
        };
        if let Some(id) = client.request(RpcRequest::MachineList) {
            self.machines_refresh_id = Some(id);
        }
    }

    /// 当前连接状态。
    pub(crate) fn state(&self) -> &ConnectionState {
        &self.state
    }

    /// 已找到的 `hc` 可执行文件路径。
    pub(crate) fn hc_path(&self) -> Option<&Path> {
        self.hc_path.as_deref()
    }

    /// 缓存的 Git 公共目录映射。
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn common_dirs(&self) -> &HashMap<PathBuf, Option<PathBuf>> {
        &self.common_dirs
    }

    /// 使用字段级借用解析 `term` 在预规范化工作区列表 `canon_ws` 中的归属（零 `common_dirs` 克隆），
    /// 并返回尚待后台查询 `common_dir` 的目录列表。
    pub(crate) fn resolve_owner_for(
        &mut self,
        term: &winc_agent::Terminal,
        canon_ws: &[(PathBuf, PathBuf)],
    ) -> (Option<PathBuf>, Vec<PathBuf>) {
        let (root_addr, created_ms, cwd) = super::ownership::root_info(term, &self.registry);
        // 远端机器上的终端绝不归入本机工作区，也不触发本机路径规范化或 git 探测。
        if winc_agent::machine_of(&root_addr).is_some() {
            return (None, Vec::new());
        }
        let mut to_probe = Vec::new();
        let canon_cwd = super::ownership::canonical(&cwd);
        if !self.common_dirs.contains_key(&canon_cwd) && !self.probing_dirs.contains(&canon_cwd) {
            to_probe.push(cwd.clone());
        }
        for (ws, cws) in canon_ws {
            if !self.common_dirs.contains_key(cws) && !self.probing_dirs.contains(cws) {
                to_probe.push(ws.clone());
            }
        }
        let owner = super::ownership::resolve_owner_canon(
            &root_addr,
            created_ms,
            &cwd,
            canon_ws,
            &self.common_dirs,
            &mut self.sticky_owners,
        );
        (owner, to_probe)
    }

    /// 若 `dir` 的 `common_dir` 尚未缓存且未在查询中，在后台线程调用 `git.common_dir`。
    pub(crate) fn ensure_common_dir(
        &mut self,
        dir: PathBuf,
        git: Option<winc_editor::git::Git>,
        proxy: Option<crate::winc::WindowProxy>,
    ) {
        let canon = super::ownership::canonical(&dir);
        if self.common_dirs.contains_key(&canon) || !self.probing_dirs.insert(canon.clone()) {
            return;
        }
        let Some(git) = git else {
            self.probing_dirs.remove(&canon);
            return;
        };
        let tx = self.common_dir_ch.0.clone();
        let proxy = proxy.map(|p| p.active());
        let _ = std::thread::Builder::new()
            .name("winc-agents-common-dir".into())
            .spawn(move || {
                let cancel = winc_editor::format::Cancel::default();
                let found = git
                    .common_dir(&canon, &cancel)
                    .ok()
                    .map(|p: PathBuf| super::ownership::canonical(&p));
                let _ = tx.send((canon, found));
                if let Some(proxy) = &proxy {
                    let _ = proxy.send_event(UserEvent::Agents);
                }
            });
    }

    /// 看板内容变更版本号。
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// 供测试直接替换注册表内容。
    #[cfg(test)]
    pub(crate) fn replace_for_test(&mut self, terminals: Vec<winc_agent::Terminal>, seq: u64) {
        self.registry.replace(terminals, seq);
        self.revision = self.revision.wrapping_add(1);
    }

    /// 供测试直接设置连接状态。
    #[cfg(test)]
    pub(crate) fn set_state_for_test(&mut self, state: ConnectionState) {
        self.state = state;
    }

    /// 供测试直接设置远端 `hc` 机器列表。
    #[cfg(test)]
    pub(crate) fn set_machines_for_test(&mut self, machines: Vec<Machine>) {
        self.machines = machines;
        self.revision = self.revision.wrapping_add(1);
    }
}
