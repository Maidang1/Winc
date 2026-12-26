//! `hc connect` 子进程客户端：事件流与 RPC 请求各自使用独立连接，支持心跳超时、退避重连和唤醒合并。
//!
//! 实测 `hc 0.1.23` 在普通模式下发送 `events.subscribe` 后，该连接只推送通知，不再回应请求；
//! 因此后台维护两条线程：
//! - 事件流线程：执行 `hello` → `events.subscribe`，持续接收快照与增量事件，45 秒无消息视为断线并退避重连。
//! - RPC 线程：按需启动另一条 `hc connect`（仅执行 `hello`，不订阅），串行处理 `terminal.run`、
//!   `terminal.read`、`terminal.kill`、`terminal.interrupt`，单次请求超时 10 秒。

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::{ExecOutput, ExecParams, Machine, MachineAddParams, Terminal};
use crate::protocol::{
    self, Event, Message, ReadOutput, RunParams, decode_exec_result, decode_hello, decode_line,
    decode_machine, decode_machine_list, decode_read_result, decode_run_result, decode_subscribe,
};

/// RPC 请求编号。
pub type RequestId = u64;

/// 默认心跳超时：服务端约每 15 秒发送一次心跳，45 秒无消息视为断线。
pub const DEFAULT_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(45);
/// 默认单次 RPC 请求超时。
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// `terminal.send` 的超时：`hc` 最多等用户的草稿 60 秒，再加上安静期和输入的时间。
const SEND_TIMEOUT: Duration = Duration::from_secs(75);
/// 默认重连初始退避。
pub const DEFAULT_INITIAL_BACKOFF: Duration = Duration::from_secs(1);
/// 默认重连最大退避。
pub const DEFAULT_MAX_BACKOFF: Duration = Duration::from_secs(30);

/// 与 `hc` 的连接状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    /// 模块未启用，未启动连接。
    Off,
    /// 未找到 `hc` 可执行文件。
    Missing,
    /// 正在建立连接或等待握手。
    Connecting,
    /// 已订阅快照与事件流。
    Ready,
    /// 连接断开，保留已有数据等待重连。
    Lost {
        /// 本次断线开始的时刻。
        since: Instant,
    },
    /// 服务端版本缺少看板所需方法。
    Incompatible {
        /// 服务端报告的版本号。
        version: String,
    },
}

/// 发往 `hc` 的 RPC 请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcRequest {
    /// 启动新 agent 终端（固定 `no_parent: true`）。
    Run(RunParams),
    /// 读取终端屏幕或历史输出。
    Read {
        /// 终端地址。
        terminal: String,
        /// 屏幕之上的历史行数。
        lines: Option<usize>,
    },
    /// 结束终端进程。
    Kill {
        /// 终端地址。
        terminal: String,
    },
    /// 中断终端当前任务。
    Interrupt {
        /// 终端地址。
        terminal: String,
    },
    /// 把一条消息粘贴进终端并按回车。
    Send {
        /// 终端地址。
        terminal: String,
        /// 消息文字。
        text: String,
    },
    /// 向终端发送命名按键（如 `shift+tab`）。
    Keys {
        /// 终端地址。
        terminal: String,
        /// 按键名列表。
        keys: Vec<String>,
    },
    /// 列出已添加的远端机器。
    MachineList,
    /// 添加一台远端机器。
    MachineAdd(MachineAddParams),
    /// 立即重连指定远端机器。
    MachineConnect {
        /// 远端机器名称。
        machine: String,
    },
    /// 重命名远端机器。
    MachineRename {
        /// 当前名称。
        machine: String,
        /// 新名称。
        new_name: String,
    },
    /// 移除远端机器（其上终端保持运行）。
    MachineRemove {
        /// 远端机器名称。
        machine: String,
    },
    /// 无终端在远端或本机执行命令（`machine.exec`）。
    MachineExec(ExecParams),
}

/// RPC 请求的成功返回值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcResponse {
    /// `terminal.run` 返回的新终端记录。
    Run(Box<Terminal>),
    /// `terminal.read` 返回的输出。
    Read(ReadOutput),
    /// `machine.list` 返回的远端机器列表。
    Machines(Vec<Machine>),
    /// `machine.add` / `machine.connect` / `machine.rename` 返回的机器记录。
    Machine(Box<Machine>),
    /// `machine.exec` 返回的命令输出。
    Exec(ExecOutput),
    /// `terminal.kill` / `terminal.interrupt` / `terminal.send` / `machine.rm` 成功完成。
    Ok,
}

/// 客户端投递到界面线程的事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientEvent {
    /// 连接状态变化。
    State(ConnectionState),
    /// 连接建立时顺带拉取的远端机器列表。
    Machines(Vec<Machine>),
    /// `events.subscribe` 返回的完整快照。
    Snapshot {
        /// 快照对应的序号。
        seq: u64,
        /// 全部匹配终端。
        terminals: Vec<Terminal>,
    },
    /// 增量事件。
    Event {
        /// 服务端序号。
        seq: Option<u64>,
        /// 事件内容。
        event: Box<Event>,
    },
    /// 订阅落后后的完整替换快照。
    Missed {
        /// 快照对应的序号。
        seq: u64,
        /// 全部匹配终端。
        terminals: Vec<Terminal>,
    },
    /// 某次 RPC 请求的结果。
    Response {
        /// 请求编号。
        id: RequestId,
        /// 成功值或可读错误信息。
        result: Result<RpcResponse, String>,
    },
}

/// 客户端启动与超时配置。
pub struct ClientConfig {
    /// 查找 `hc` 可执行文件的回调（在后台线程调用）。
    pub lookup: Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    /// 无消息超时时长（默认 45 秒）。
    pub heartbeat_timeout: Duration,
    /// 单次 RPC 请求超时时长（默认 10 秒）。
    pub request_timeout: Duration,
    /// 首次重连退避（默认 1 秒）。
    pub initial_backoff: Duration,
    /// 最大重连退避（默认 30 秒）。
    pub max_backoff: Duration,
    /// 传给 `hc` 的参数（默认 `["connect"]`）。
    pub args: Vec<String>,
}

impl ClientConfig {
    /// 使用默认超时和 `hc connect` 参数创建配置。
    pub fn new(lookup: impl Fn() -> Option<PathBuf> + Send + Sync + 'static) -> Self {
        Self {
            lookup: Arc::new(lookup),
            heartbeat_timeout: DEFAULT_HEARTBEAT_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            initial_backoff: DEFAULT_INITIAL_BACKOFF,
            max_backoff: DEFAULT_MAX_BACKOFF,
            args: vec!["connect".to_owned()],
        }
    }
}

struct Queue {
    items: Mutex<VecDeque<ClientEvent>>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Queue {
    fn push(&self, event: ClientEvent) {
        let should_wake = {
            let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
            let was_empty = items.is_empty();
            items.push_back(event);
            was_empty
        };
        if should_wake {
            (self.wake)();
        }
    }

    fn drain(&self) -> Vec<ClientEvent> {
        let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        items.drain(..).collect()
    }
}

/// 登记子进程的位置，停止时据此结束它。
type ChildSlot = fn(&Control) -> &Mutex<Option<Arc<Mutex<Option<Child>>>>>;

struct Control {
    stop: AtomicBool,
    recheck: AtomicU64,
    wake_wait: (Mutex<()>, Condvar),
    event_child: Mutex<Option<Arc<Mutex<Option<Child>>>>>,
    rpc_child: Mutex<Option<Arc<Mutex<Option<Child>>>>>,
    send_child: Mutex<Option<Arc<Mutex<Option<Child>>>>>,
    hc_path: Mutex<Option<PathBuf>>,
}

impl Control {
    fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            recheck: AtomicU64::new(0),
            wake_wait: (Mutex::new(()), Condvar::new()),
            event_child: Mutex::new(None),
            rpc_child: Mutex::new(None),
            send_child: Mutex::new(None),
            hc_path: Mutex::new(None),
        }
    }

    fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn recheck_epoch(&self) -> u64 {
        self.recheck.load(Ordering::Acquire)
    }

    fn wait_retry(&self, duration: Duration, seen_recheck: u64) {
        if self.is_stopped() || self.recheck_epoch() != seen_recheck {
            return;
        }
        let guard = self.wake_wait.0.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self
            .wake_wait
            .1
            .wait_timeout_while(guard, duration, |_| {
                !self.is_stopped() && self.recheck_epoch() == seen_recheck
            });
    }

    fn wait_for_recheck(&self, seen_recheck: u64) {
        if self.is_stopped() || self.recheck_epoch() != seen_recheck {
            return;
        }
        let guard = self.wake_wait.0.lock().unwrap_or_else(|e| e.into_inner());
        drop(self.wake_wait.1.wait_while(guard, |_| {
            !self.is_stopped() && self.recheck_epoch() == seen_recheck
        }));
    }

    fn register_child(
        &self,
        slot: &Mutex<Option<Arc<Mutex<Option<Child>>>>>,
        child_arc: &Arc<Mutex<Option<Child>>>,
    ) -> bool {
        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_stopped() {
            drop(guard);
            if let Some(mut child) = child_arc.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            return false;
        }
        *guard = Some(Arc::clone(child_arc));
        true
    }

    fn kill_slot(slot: &Mutex<Option<Arc<Mutex<Option<Child>>>>>) {
        let child_arc = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(child_arc) = child_arc
            && let Some(mut child) = child_arc.lock().unwrap_or_else(|e| e.into_inner()).take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// 后台运行的 `hc connect` 客户端句柄。
pub struct Client {
    queue: Arc<Queue>,
    control: Arc<Control>,
    next_id: AtomicU64,
    rpc_tx: Option<mpsc::Sender<(RequestId, RpcRequest)>>,
    /// 发消息可能等上一分钟，走单独的连接，不挡住中断、结束等请求。
    send_tx: Option<mpsc::Sender<(RequestId, RpcRequest)>>,
    event_thread: Option<JoinHandle<()>>,
    rpc_thread: Option<JoinHandle<()>>,
    send_thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("stopped", &self.control.is_stopped())
            .finish_non_exhaustive()
    }
}

impl Client {
    /// 启动事件流与 RPC 后台线程。
    ///
    /// `wake` 在队列由空变为非空时调用（合并唤醒）；在界面线程调用 [`Client::drain`] 取空队列后，
    /// 下一批事件会再次触发 `wake`。
    pub fn start(
        config: ClientConfig,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let config = Arc::new(config);
        let queue = Arc::new(Queue {
            items: Mutex::new(VecDeque::new()),
            wake: Box::new(wake),
        });
        let control = Arc::new(Control::new());
        let (rpc_tx, rpc_rx) = mpsc::channel();
        let (send_tx, send_rx) = mpsc::channel();

        let event_thread = {
            let cfg = Arc::clone(&config);
            let q = Arc::clone(&queue);
            let ctl = Arc::clone(&control);
            std::thread::Builder::new()
                .name("winc-agent-events".into())
                .spawn(move || run_event_loop(&cfg, &q, &ctl))
                .ok()
        };

        let rpc_loop = |name: &str, rx, slot: ChildSlot| {
            let cfg = Arc::clone(&config);
            let q = Arc::clone(&queue);
            let ctl = Arc::clone(&control);
            std::thread::Builder::new()
                .name(name.into())
                .spawn(move || run_rpc_loop(&cfg, &q, &ctl, slot, rx))
                .ok()
        };
        let rpc_thread = rpc_loop("winc-agent-rpc", rpc_rx, |ctl| &ctl.rpc_child);
        let send_thread = rpc_loop("winc-agent-send", send_rx, |ctl| &ctl.send_child);

        Self {
            queue,
            control,
            next_id: AtomicU64::new(10),
            rpc_tx: Some(rpc_tx),
            send_tx: Some(send_tx),
            event_thread,
            rpc_thread,
            send_thread,
        }
    }

    /// 取出当前队列中的全部事件。
    #[must_use]
    pub fn drain(&self) -> Vec<ClientEvent> {
        self.queue.drain()
    }

    /// 立即触发重新检查 `hc` 可执行文件或重连（跳过退避等待）。
    pub fn recheck(&self) {
        let _guard = self
            .control
            .wake_wait
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.control.recheck.fetch_add(1, Ordering::Release);
        self.control.wake_wait.1.notify_all();
    }

    /// 发送一个 RPC 请求，立即返回分配的请求编号。
    ///
    /// 结果会通过 [`ClientEvent::Response`] 返回。
    #[must_use]
    pub fn request(&self, req: RpcRequest) -> Option<RequestId> {
        let tx = match req {
            RpcRequest::Send { .. } => self.send_tx.as_ref()?,
            _ => self.rpc_tx.as_ref()?,
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        tx.send((id, req)).ok()?;
        Some(id)
    }

    /// 获取最近一次成功找到的 `hc` 可执行文件路径。
    #[must_use]
    pub fn hc_path(&self) -> Option<PathBuf> {
        self.control
            .hc_path
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 停止全部后台线程并结束 `hc connect` 子进程；不影响 `hc` 后台服务和 agent。
    pub fn stop(&mut self) {
        {
            let _guard = self
                .control
                .wake_wait
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if self.control.stop.swap(true, Ordering::AcqRel) {
                return;
            }
            self.control.wake_wait.1.notify_all();
        }
        self.rpc_tx.take();
        self.send_tx.take();
        Control::kill_slot(&self.control.event_child);
        Control::kill_slot(&self.control.rpc_child);
        Control::kill_slot(&self.control.send_child);
        if let Some(handle) = self.event_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.rpc_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.send_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_hc(path: &PathBuf, args: &[String]) -> std::io::Result<Child> {
    let mut cmd = Command::new(path);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd.spawn()
}

fn resolve_hc(config: &ClientConfig, control: &Control) -> Option<PathBuf> {
    let found = (config.lookup)();
    *control.hc_path.lock().unwrap_or_else(|e| e.into_inner()) = found.clone();
    found
}

fn run_event_loop(config: &ClientConfig, queue: &Queue, control: &Control) {
    let mut backoff = config.initial_backoff.max(Duration::from_millis(10));
    let max_backoff = config.max_backoff.max(backoff);
    let mut lost_since: Option<Instant> = None;

    while !control.is_stopped() {
        let recheck_epoch = control.recheck_epoch();
        let Some(hc_path) = resolve_hc(config, control) else {
            lost_since = None;
            queue.push(ClientEvent::State(ConnectionState::Missing));
            control.wait_for_recheck(recheck_epoch);
            continue;
        };
        if control.is_stopped() {
            break;
        }

        if lost_since.is_none() {
            queue.push(ClientEvent::State(ConnectionState::Connecting));
        }

        let mut child = match spawn_hc(&hc_path, &config.args) {
            Ok(child) => child,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                lost_since = None;
                queue.push(ClientEvent::State(ConnectionState::Missing));
                control.wait_for_recheck(recheck_epoch);
                continue;
            }
            Err(_) => {
                let since = *lost_since.get_or_insert_with(Instant::now);
                queue.push(ClientEvent::State(ConnectionState::Lost { since }));
                control.wait_retry(backoff, recheck_epoch);
                backoff = (backoff * 2).min(max_backoff);
                continue;
            }
        };

        let Some(mut stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            continue;
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            continue;
        };

        let child_arc = Arc::new(Mutex::new(Some(child)));
        if !control.register_child(&control.event_child, &child_arc) {
            drop(stdin);
            break;
        }

        // 启动心跳看门狗：在指定时间内没收到任何消息时强制结束子进程以解除 read_line 阻塞。
        let last_rx = Arc::new(Mutex::new(Instant::now()));
        let watchdog_done = Arc::new(AtomicBool::new(false));
        let watchdog_stop = Arc::new((Mutex::new(()), Condvar::new()));
        let watchdog = {
            let child_arc = Arc::clone(&child_arc);
            let last_rx = Arc::clone(&last_rx);
            let done = Arc::clone(&watchdog_done);
            let stop_cv = Arc::clone(&watchdog_stop);
            let timeout = config.heartbeat_timeout;
            let poll = (timeout / 4).clamp(Duration::from_millis(20), Duration::from_secs(1));
            std::thread::Builder::new()
                .name("winc-agent-watchdog".into())
                .spawn(move || {
                    let guard = stop_cv.0.lock().unwrap_or_else(|e| e.into_inner());
                    let mut guard = guard;
                    while !done.load(Ordering::Acquire) {
                        let elapsed = last_rx.lock().unwrap_or_else(|e| e.into_inner()).elapsed();
                        if elapsed >= timeout {
                            if let Some(mut c) =
                                child_arc.lock().unwrap_or_else(|e| e.into_inner()).take()
                            {
                                let _ = c.kill();
                                let _ = c.wait();
                            }
                            break;
                        }
                        let (g, _) = stop_cv
                            .1
                            .wait_timeout(guard, poll)
                            .unwrap_or_else(|e| e.into_inner());
                        guard = g;
                    }
                })
                .ok()
        };

        let mut reader = BufReader::new(stdout);
        let outcome = stream_session(&mut stdin, &mut reader, &last_rx, queue, control);

        watchdog_done.store(true, Ordering::Release);
        watchdog_stop.1.notify_all();
        if let Some(handle) = watchdog {
            let _ = handle.join();
        }
        drop(stdin);
        if let Some(mut c) = child_arc.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        *control
            .event_child
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;

        if control.is_stopped() {
            break;
        }

        match outcome {
            SessionOutcome::Incompatible(version) => {
                lost_since = None;
                queue.push(ClientEvent::State(ConnectionState::Incompatible {
                    version,
                }));
                control.wait_for_recheck(recheck_epoch);
            }
            SessionOutcome::Disconnected { was_ready } => {
                if was_ready {
                    backoff = config.initial_backoff.max(Duration::from_millis(10));
                }
                let since = *lost_since.get_or_insert_with(Instant::now);
                queue.push(ClientEvent::State(ConnectionState::Lost { since }));
                control.wait_retry(backoff, recheck_epoch);
                backoff = (backoff * 2).min(max_backoff);
                if control.recheck_epoch() != recheck_epoch {
                    backoff = config.initial_backoff.max(Duration::from_millis(10));
                }
            }
        }
    }
}

enum SessionOutcome {
    Incompatible(String),
    Disconnected { was_ready: bool },
}

fn write_line(stdin: &mut impl Write, line: &str) -> std::io::Result<()> {
    stdin.write_all(line.as_bytes())?;
    stdin.write_all(b"\n")?;
    stdin.flush()
}

fn stream_session(
    stdin: &mut impl Write,
    reader: &mut BufReader<impl std::io::Read>,
    last_rx: &Mutex<Instant>,
    queue: &Queue,
    control: &Control,
) -> SessionOutcome {
    if write_line(stdin, &protocol::encode_hello(1)).is_err() {
        return SessionOutcome::Disconnected { was_ready: false };
    }
    let mut line = String::new();
    let hello = loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            return SessionOutcome::Disconnected { was_ready: false };
        };
        if n == 0 || control.is_stopped() {
            return SessionOutcome::Disconnected { was_ready: false };
        }
        *last_rx.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        if let Some(Message::Response { id: 1, result }) = decode_line(&line) {
            match result.ok().and_then(|v| decode_hello(&v)) {
                Some(h) => break h,
                None => return SessionOutcome::Disconnected { was_ready: false },
            }
        }
    };
    if !hello.has_required_methods() {
        return SessionOutcome::Incompatible(hello.version);
    }

    if hello.supports_machines() {
        if write_line(stdin, &protocol::encode_machine_list(2)).is_err() {
            return SessionOutcome::Disconnected { was_ready: false };
        }
        loop {
            line.clear();
            let Ok(n) = reader.read_line(&mut line) else {
                return SessionOutcome::Disconnected { was_ready: false };
            };
            if n == 0 || control.is_stopped() {
                return SessionOutcome::Disconnected { was_ready: false };
            }
            *last_rx.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
            if let Some(Message::Response { id: 2, result }) = decode_line(&line) {
                if let Some(machines) = result.ok().and_then(|v| decode_machine_list(&v)) {
                    queue.push(ClientEvent::Machines(machines));
                }
                break;
            }
        }
    }

    if write_line(stdin, &protocol::encode_events_subscribe(3)).is_err() {
        return SessionOutcome::Disconnected { was_ready: false };
    }
    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            return SessionOutcome::Disconnected { was_ready: false };
        };
        if n == 0 || control.is_stopped() {
            return SessionOutcome::Disconnected { was_ready: false };
        }
        *last_rx.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        if let Some(Message::Response { id: 3, result }) = decode_line(&line) {
            match result.ok().and_then(|v| decode_subscribe(&v)) {
                Some((seq, terminals)) => {
                    queue.push(ClientEvent::Snapshot { seq, terminals });
                    queue.push(ClientEvent::State(ConnectionState::Ready));
                    break;
                }
                None => return SessionOutcome::Disconnected { was_ready: false },
            }
        }
    }

    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            return SessionOutcome::Disconnected { was_ready: true };
        };
        if n == 0 || control.is_stopped() {
            return SessionOutcome::Disconnected { was_ready: true };
        }
        *last_rx.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        match decode_line(&line) {
            Some(Message::Event { seq, event }) => {
                queue.push(ClientEvent::Event { seq, event });
            }
            Some(Message::Missed { seq, terminals }) => {
                queue.push(ClientEvent::Missed { seq, terminals });
            }
            Some(Message::Heartbeat { .. }) | Some(Message::Ignored) | None => {}
            Some(Message::Response { .. }) => {}
        }
    }
}

struct RpcConn {
    stdin: std::process::ChildStdin,
    lines: mpsc::Receiver<String>,
    child: Arc<Mutex<Option<Child>>>,
    slot: ChildSlot,
}

impl RpcConn {
    fn connect(config: &ClientConfig, control: &Control, slot: ChildSlot) -> Result<Self, String> {
        // 单独成句：`resolve_hc` 也要锁 `hc_path`，写在一起时锁还没有释放，会死锁。
        let known = (control.hc_path.lock().unwrap_or_else(|e| e.into_inner())).clone();
        let path = known
            .or_else(|| resolve_hc(config, control))
            .ok_or_else(|| "hc not found".to_owned())?;
        if control.is_stopped() {
            return Err("client stopped".to_owned());
        }
        let mut child = spawn_hc(&path, &config.args).map_err(|e| e.to_string())?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "missing stdin".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "missing stdout".to_owned())?;
        let child_arc = Arc::new(Mutex::new(Some(child)));
        if !control.register_child(slot(control), &child_arc) {
            drop(stdin);
            return Err("client stopped".to_owned());
        }

        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("winc-agent-rpc-rx".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line) {
                    if n == 0 {
                        break;
                    }
                    if tx.send(std::mem::take(&mut line)).is_err() {
                        break;
                    }
                }
            });

        write_line(&mut stdin, &protocol::encode_hello(1)).map_err(|e| e.to_string())?;
        let deadline = Instant::now() + config.request_timeout;
        let conn = Self {
            stdin,
            lines: rx,
            child: child_arc,
            slot,
        };
        let hello = match conn.wait_response(1, deadline) {
            Ok(hello) => hello,
            Err(err) => {
                conn.close(control);
                return Err(err);
            }
        };
        let Some(parsed) = decode_hello(&hello) else {
            conn.close(control);
            return Err("invalid hello response".to_owned());
        };
        if !parsed.has_required_methods() {
            conn.close(control);
            return Err(format!("incompatible hc version: {}", parsed.version));
        }
        Ok(conn)
    }

    fn wait_response(
        &self,
        id: u64,
        deadline: Instant,
    ) -> Result<winc_config::Json, String> {
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err("request timed out".to_owned());
            }
            let line = self
                .lines
                .recv_timeout(deadline - now)
                .map_err(|err| match err {
                    mpsc::RecvTimeoutError::Timeout => "request timed out".to_owned(),
                    mpsc::RecvTimeoutError::Disconnected => "hc connection closed".to_owned(),
                })?;
            if let Some(Message::Response { id: got, result }) = decode_line(&line)
                && got == id
            {
                return result.map_err(|e| e.to_string());
            }
        }
    }

    fn close(self, control: &Control) {
        drop(self.stdin);
        if let Some(mut c) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        *(self.slot)(control)
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }
}

fn encode_rpc(id: RequestId, req: &RpcRequest) -> String {
    match req {
        RpcRequest::Run(params) => protocol::encode_terminal_run(id, params),
        RpcRequest::Read { terminal, lines } => {
            protocol::encode_terminal_read(id, terminal, *lines)
        }
        RpcRequest::Kill { terminal } => protocol::encode_terminal_kill(id, terminal),
        RpcRequest::Interrupt { terminal } => protocol::encode_terminal_interrupt(id, terminal),
        RpcRequest::Send { terminal, text } => protocol::encode_terminal_send(id, terminal, text),
        RpcRequest::Keys { terminal, keys } => protocol::encode_terminal_keys(id, terminal, keys),
        RpcRequest::MachineList => protocol::encode_machine_list(id),
        RpcRequest::MachineAdd(params) => protocol::encode_machine_add(id, params),
        RpcRequest::MachineConnect { machine } => protocol::encode_machine_connect(id, machine),
        RpcRequest::MachineRename { machine, new_name } => {
            protocol::encode_machine_rename(id, machine, new_name)
        }
        RpcRequest::MachineRemove { machine } => protocol::encode_machine_rm(id, machine),
        RpcRequest::MachineExec(params) => protocol::encode_machine_exec(id, params),
    }
}

fn decode_rpc(req: &RpcRequest, val: &winc_config::Json) -> Result<RpcResponse, String> {
    match req {
        RpcRequest::Run(_) => decode_run_result(val)
            .map(|t| RpcResponse::Run(Box::new(t)))
            .ok_or_else(|| "invalid terminal.run response".to_owned()),
        RpcRequest::Read { .. } => decode_read_result(val)
            .map(RpcResponse::Read)
            .ok_or_else(|| "invalid terminal.read response".to_owned()),
        RpcRequest::MachineList => decode_machine_list(val)
            .map(RpcResponse::Machines)
            .ok_or_else(|| "invalid machine.list response".to_owned()),
        RpcRequest::MachineAdd(_)
        | RpcRequest::MachineConnect { .. }
        | RpcRequest::MachineRename { .. } => decode_machine(val)
            .map(|m| RpcResponse::Machine(Box::new(m)))
            .ok_or_else(|| "invalid machine response".to_owned()),
        RpcRequest::MachineExec(_) => decode_exec_result(val)
            .map(RpcResponse::Exec)
            .ok_or_else(|| "invalid machine.exec response".to_owned()),
        RpcRequest::Kill { .. }
        | RpcRequest::Interrupt { .. }
        | RpcRequest::Send { .. }
        | RpcRequest::Keys { .. }
        | RpcRequest::MachineRemove { .. } => Ok(RpcResponse::Ok),
    }
}

fn rpc_timeout_for(config: &ClientConfig, req: &RpcRequest) -> Duration {
    match req {
        RpcRequest::MachineAdd(_) | RpcRequest::MachineConnect { .. } => {
            config.request_timeout.saturating_mul(3)
        }
        RpcRequest::MachineExec(p) => p
            .timeout
            .map(|s| Duration::from_secs(s.saturating_add(2)))
            .unwrap_or(config.request_timeout)
            .max(config.request_timeout),
        // `hc` 会等用户在终端里没发出的草稿，最多 60 秒。
        RpcRequest::Send { .. } => SEND_TIMEOUT.max(config.request_timeout),
        _ => config.request_timeout,
    }
}

fn run_rpc_loop(
    config: &ClientConfig,
    queue: &Queue,
    control: &Control,
    slot: ChildSlot,
    rx: mpsc::Receiver<(RequestId, RpcRequest)>,
) {
    let mut conn: Option<RpcConn> = None;
    while let Ok((id, req)) = rx.recv() {
        if control.is_stopped() {
            break;
        }
        let encoded = encode_rpc(id, &req);
        // 消息和按键写出去以后不知道有没有送达，重试可能让 agent 收到两遍。
        let once = matches!(req, RpcRequest::Send { .. } | RpcRequest::Keys { .. });
        let mut last_err = None;
        let mut response = None;
        for attempt in 0..2 {
            if conn.is_none() {
                match RpcConn::connect(config, control, slot) {
                    Ok(c) => conn = Some(c),
                    Err(err) => {
                        last_err = Some(err);
                        break;
                    }
                }
            }
            let c = conn.as_mut().unwrap();
            let deadline = Instant::now() + rpc_timeout_for(config, &req);
            if let Err(err) = write_line(&mut c.stdin, &encoded) {
                last_err = Some(err.to_string());
                if let Some(old) = conn.take() {
                    old.close(control);
                }
                if !once && attempt == 0 {
                    continue;
                }
                break;
            }
            match c.wait_response(id, deadline) {
                Ok(val) => {
                    response = Some(decode_rpc(&req, &val));
                    break;
                }
                Err(err) => {
                    let timed_out = err == "request timed out";
                    last_err = Some(err);
                    if let Some(old) = conn.take() {
                        old.close(control);
                    }
                    if timed_out || once || attempt == 1 {
                        break;
                    }
                }
            }
        }
        // 发消息不频繁，用完就断开，不多留一个子进程。
        if once && let Some(old) = conn.take() {
            old.close(control);
        }
        let result = response.unwrap_or_else(|| {
            Err(last_err.unwrap_or_else(|| "rpc failed".to_owned()))
        });
        queue.push(ClientEvent::Response { id, result });
    }
    if let Some(old) = conn.take() {
        old.close(control);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicUsize;

    fn write_script(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winc-agent-test-{}-{}-{}",
            label,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn wait_for<T>(timeout: Duration, mut f: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(v) = f() {
                return v;
            }
            assert!(Instant::now() < deadline, "timed out waiting for condition");
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    #[test]
    fn missing_binary_reports_missing_state() {
        let cfg = ClientConfig::new(|| None);
        let mut client = Client::start(cfg, || {});
        let events = wait_for(Duration::from_secs(2), || {
            let e = client.drain();
            (!e.is_empty()).then_some(e)
        });
        assert!(events.contains(&ClientEvent::State(ConnectionState::Missing)));
        client.stop();
    }

    #[test]
    fn streams_snapshot_events_and_coalesces_wakeups() {
        let dir = temp_dir("stream");
        let script = write_script(
            &dir,
            "fake-hc",
            r#"#!/usr/bin/env python3
import sys, json, time
for line in sys.stdin:
    req = json.loads(line)
    m = req.get("method")
    rid = req.get("id")
    if m == "hello":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"version":"0.1.23","methods":["hello","events.subscribe","terminal.run","terminal.read","terminal.kill","terminal.interrupt"]}}), flush=True)
    elif m == "events.subscribe":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"seq":1,"terminals":[{"address":"t1","argv":["claude"],"cwd":"/repo","state":"live","created_ms":1,"reported":True,"status":{"app":"claude","state":"working"},"turn":0}]}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","method":"event","params":{"seq":2,"terminal":"t1","type":"turn","data":{"turn":1}}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","method":"heartbeat","params":{"seq":2}}), flush=True)
        time.sleep(5)
"#,
        );
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = Arc::clone(&wakes);
        let mut cfg = ClientConfig::new(move || Some(script.clone()));
        cfg.heartbeat_timeout = Duration::from_secs(10);
        let mut client = Client::start(cfg, move || {
            w.fetch_add(1, Ordering::SeqCst);
        });

        let mut seen = Vec::new();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            wait_for(Duration::from_secs(6), || {
                // 等待事件队列累积后再一次取空，验证合并唤醒。
                std::thread::sleep(Duration::from_millis(80));
                seen.extend(client.drain());
                seen.iter()
                    .any(|e| matches!(e, ClientEvent::Event { seq: Some(2), .. }))
                    .then_some(())
            });
        }));
        assert!(res.is_ok(), "seen={seen:?}");
        assert!(seen.iter().any(|e| matches!(e, ClientEvent::Snapshot { seq: 1, terminals } if terminals.len() == 1)));
        assert!(seen.iter().any(|e| matches!(e, ClientEvent::State(ConnectionState::Ready))));
        assert!(wakes.load(Ordering::SeqCst) >= 1);
        assert!(wakes.load(Ordering::SeqCst) <= 2);

        client.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconnects_after_child_killed() {
        let dir = temp_dir("reconnect");
        let pid_file = dir.join("pids.log");
        let script = write_script(
            &dir,
            "fake-hc",
            &format!(
                r#"#!/usr/bin/env python3
import sys, os, json, time
with open({pid_file:?}, "a") as f:
    f.write(str(os.getpid()) + "\n")
    f.flush()
for line in sys.stdin:
    req = json.loads(line)
    m = req.get("method")
    rid = req.get("id")
    if m == "hello":
        print(json.dumps({{"jsonrpc":"2.0","id":rid,"result":{{"version":"0.1.23","methods":["hello","events.subscribe","terminal.run","terminal.read","terminal.kill","terminal.interrupt"]}}}}), flush=True)
    elif m == "events.subscribe":
        print(json.dumps({{"jsonrpc":"2.0","id":rid,"result":{{"seq":10,"terminals":[{{"address":"t7","argv":["claude"],"cwd":"/repo","state":"live","created_ms":1,"reported":True,"status":{{"app":"claude","state":"working"}},"turn":0}}]}}}}), flush=True)
        time.sleep(10)
"#,
                pid_file = pid_file.to_string_lossy()
            ),
        );
        let mut cfg = ClientConfig::new(move || Some(script.clone()));
        cfg.initial_backoff = Duration::from_millis(50);
        cfg.max_backoff = Duration::from_millis(100);
        let mut client = Client::start(cfg, || {});

        let mut all = Vec::new();
        wait_for(Duration::from_secs(6), || {
            all.extend(client.drain());
            all.iter()
                .any(|e| matches!(e, ClientEvent::State(ConnectionState::Ready)))
                .then_some(())
        });

        let pid_text = std::fs::read_to_string(&pid_file).unwrap();
        let pid = pid_text.lines().next().unwrap().trim();
        let _ = Command::new("kill").args(["-9", pid]).status();

        wait_for(Duration::from_secs(6), || {
            all.extend(client.drain());
            let lost = all
                .iter()
                .any(|e| matches!(e, ClientEvent::State(ConnectionState::Lost { .. })));
            let ready_count = all
                .iter()
                .filter(|e| matches!(e, ClientEvent::State(ConnectionState::Ready)))
                .count();
            (lost && ready_count >= 2).then_some(())
        });

        client.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn heartbeat_timeout_marks_lost_and_reconnects() {
        let dir = temp_dir("hb");
        let script = write_script(
            &dir,
            "fake-hc",
            r#"#!/usr/bin/env python3
import sys, json, time
for line in sys.stdin:
    req = json.loads(line)
    m = req.get("method")
    rid = req.get("id")
    if m == "hello":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"version":"0.1.23","methods":["hello","events.subscribe","terminal.run","terminal.read","terminal.kill","terminal.interrupt"]}}), flush=True)
    elif m == "events.subscribe":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"seq":1,"terminals":[]}}), flush=True)
        time.sleep(10)
"#,
        );
        let mut cfg = ClientConfig::new(move || Some(script.clone()));
        cfg.heartbeat_timeout = Duration::from_millis(250);
        cfg.initial_backoff = Duration::from_millis(50);
        cfg.max_backoff = Duration::from_millis(100);
        let mut client = Client::start(cfg, || {});

        let mut all = Vec::new();
        wait_for(Duration::from_secs(6), || {
            all.extend(client.drain());
            let lost = all
                .iter()
                .any(|e| matches!(e, ClientEvent::State(ConnectionState::Lost { .. })));
            let ready_count = all
                .iter()
                .filter(|e| matches!(e, ClientEvent::State(ConnectionState::Ready)))
                .count();
            (lost && ready_count >= 2).then_some(())
        });

        client.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_incompatible_when_methods_missing() {
        let dir = temp_dir("incompat");
        let script = write_script(
            &dir,
            "fake-hc",
            r#"#!/usr/bin/env python3
import sys, json
for line in sys.stdin:
    req = json.loads(line)
    print(json.dumps({"jsonrpc":"2.0","id":req["id"],"result":{"version":"0.0.1","methods":["hello","events.subscribe"]}}), flush=True)
"#,
        );
        let cfg = ClientConfig::new(move || Some(script.clone()));
        let mut client = Client::start(cfg, || {});

        let mut all = Vec::new();
        wait_for(Duration::from_secs(6), || {
            all.extend(client.drain());
            all.iter()
                .any(|e| {
                    matches!(
                        e,
                        ClientEvent::State(ConnectionState::Incompatible { version }) if version == "0.0.1"
                    )
                })
                .then_some(())
        });

        client.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rpc_run_read_and_timeout() {
        let dir = temp_dir("rpc");
        let script = write_script(
            &dir,
            "fake-hc",
            r#"#!/usr/bin/env python3
import sys, json, time
for line in sys.stdin:
    req = json.loads(line)
    m = req.get("method")
    rid = req.get("id")
    if m == "hello":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"version":"0.1.23","methods":["hello","events.subscribe","terminal.run","terminal.read","terminal.kill","terminal.interrupt"]}}), flush=True)
    elif m == "events.subscribe":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"seq":0,"terminals":[]}}), flush=True)
        time.sleep(10)
    elif m == "terminal.run":
        assert req["params"]["no_parent"] is True
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"address":"t9","argv":req["params"]["argv"],"cwd":req["params"]["cwd"],"state":"live","created_ms":5,"reported":False,"turn":0}}), flush=True)
    elif m == "terminal.read":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"text":"hello screen","complete":True,"how":"screen"}}), flush=True)
    elif m == "terminal.kill":
        time.sleep(5)
"#,
        );
        let mut cfg = ClientConfig::new(move || Some(script.clone()));
        cfg.request_timeout = Duration::from_millis(2000);
        let mut client = Client::start(cfg, || {});

        let mut all = Vec::new();
        // 先等事件流完成握手并就绪，避免并行测试负载下 Python 启动耗时挤占 RPC 超时窗口。
        wait_for(Duration::from_secs(6), || {
            all.extend(client.drain());
            all.iter()
                .any(|e| matches!(e, ClientEvent::State(ConnectionState::Ready)))
                .then_some(())
        });

        let run_id = client
            .request(RpcRequest::Run(RunParams {
                argv: vec!["claude".into()],
                cwd: Some(PathBuf::from("/repo")),
                on: None,
                size: Some((100, 30)),
                name: None,
            }))
            .unwrap();
        let read_id = client
            .request(RpcRequest::Read {
                terminal: "t9".into(),
                lines: Some(50),
            })
            .unwrap();
        let timeout_id = client
            .request(RpcRequest::Kill {
                terminal: "t9".into(),
            })
            .unwrap();

        wait_for(Duration::from_secs(6), || {
            all.extend(client.drain());
            let got = |id| {
                all.iter()
                    .any(|e| matches!(e, ClientEvent::Response { id: r, .. } if *r == id))
            };
            (got(run_id) && got(read_id) && got(timeout_id)).then_some(())
        });

        let find = |id| {
            all.iter()
                .find_map(|e| match e {
                    ClientEvent::Response { id: r, result } if *r == id => Some(result.clone()),
                    _ => None,
                })
                .unwrap()
        };
        let run_res = find(run_id);
        let read_res = find(read_id);
        let timeout_res = find(timeout_id);
        assert!(
            matches!(run_res, Ok(RpcResponse::Run(ref t)) if t.address == "t9"),
            "run_res={run_res:?}, read_res={read_res:?}, timeout_res={timeout_res:?}"
        );
        assert!(matches!(read_res, Ok(RpcResponse::Read(o)) if o.text == "hello screen"));
        assert!(matches!(timeout_res, Err(msg) if msg.contains("timed out")));

        client.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streams_machines_and_handles_machine_rpcs() {
        let dir = temp_dir("machines");
        let script = write_script(
            &dir,
            "fake-hc",
            r#"#!/usr/bin/env python3
import sys, json, time
for line in sys.stdin:
    req = json.loads(line)
    m = req.get("method")
    rid = req.get("id")
    p = req.get("params", {})
    if m == "hello":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"version":"0.1.23","methods":["hello","events.subscribe","terminal.run","terminal.read","terminal.kill","terminal.interrupt","machine.list","machine.add","machine.connect","machine.rename","machine.rm"]}}), flush=True)
    elif m == "events.subscribe":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"seq":0,"terminals":[{"address":"vps/t1","argv":[],"cwd":"/home/u","state":"live","created_ms":1,"reported":False,"turn":0}]}}), flush=True)
        time.sleep(10)
    elif m == "machine.list":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"machines":[{"name":"vps","target":"u@vps","id":"id1","host":"vps-h","version":"0.1.23","state":"connected","via":False}]}}), flush=True)
    elif m == "machine.add":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"name":p.get("name") or "box","target":p.get("target") or "","id":"id2","host":"box-h","version":"0.1.23"}}), flush=True)
    elif m == "machine.connect":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"name":p["machine"],"target":"u@vps","id":"id1","host":"vps-h","version":"0.1.23","state":"needs_login","why":"auth"}}), flush=True)
    elif m == "machine.rename":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"name":p["new_name"],"target":"u@vps","id":"id1","host":"vps-h","version":"0.1.23"}}), flush=True)
    elif m == "machine.rm":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{}}), flush=True)
    elif m == "machine.exec":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"code":0,"stdout":"b2sK","stderr":"","timed_out":False}}), flush=True)
"#,
        );
        let cfg = ClientConfig::new(move || Some(script.clone()));
        let mut client = Client::start(cfg, || {});

        let mut all = Vec::new();
        wait_for(Duration::from_secs(6), || {
            all.extend(client.drain());
            all.iter()
                .any(|e| matches!(e, ClientEvent::State(ConnectionState::Ready)))
                .then_some(())
        });
        assert!(all.iter().any(|e| matches!(e, ClientEvent::Machines(ms) if ms.len() == 1 && ms[0].name == "vps")));

        let list_id = client.request(RpcRequest::MachineList).unwrap();
        let add_id = client
            .request(RpcRequest::MachineAdd(MachineAddParams {
                target: Some("u@box".into()),
                name: Some("box".into()),
                via: None,
                session: None,
                temporary: false,
            }))
            .unwrap();
        let conn_id = client
            .request(RpcRequest::MachineConnect {
                machine: "vps".into(),
            })
            .unwrap();
        let ren_id = client
            .request(RpcRequest::MachineRename {
                machine: "vps".into(),
                new_name: "prod".into(),
            })
            .unwrap();
        let rm_id = client
            .request(RpcRequest::MachineRemove {
                machine: "box".into(),
            })
            .unwrap();
        let exec_id = client
            .request(RpcRequest::MachineExec(ExecParams {
                on: Some("vps".into()),
                argv: Vec::new(),
                line: Some("echo ok".into()),
                cwd: None,
                timeout: Some(5),
            }))
            .unwrap();

        wait_for(Duration::from_secs(6), || {
            all.extend(client.drain());
            let got = |id| {
                all.iter()
                    .any(|e| matches!(e, ClientEvent::Response { id: r, .. } if *r == id))
            };
            (got(list_id) && got(add_id) && got(conn_id) && got(ren_id) && got(rm_id) && got(exec_id))
                .then_some(())
        });

        let find = |id| {
            all.iter()
                .find_map(|e| match e {
                    ClientEvent::Response { id: r, result } if *r == id => Some(result.clone()),
                    _ => None,
                })
                .unwrap()
        };
        assert!(matches!(find(list_id), Ok(RpcResponse::Machines(ms)) if ms.len() == 1));
        assert!(matches!(find(add_id), Ok(RpcResponse::Machine(m)) if m.name == "box" && m.state == crate::MachineState::Connected));
        assert!(matches!(find(conn_id), Ok(RpcResponse::Machine(m)) if m.state == crate::MachineState::NeedsLogin));
        assert!(matches!(find(ren_id), Ok(RpcResponse::Machine(m)) if m.name == "prod"));
        assert!(matches!(find(rm_id), Ok(RpcResponse::Ok)));
        assert!(matches!(find(exec_id), Ok(RpcResponse::Exec(ref out)) if out.code == Some(0) && out.stdout == b"ok\n"));

        client.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn send_goes_out_once_and_does_not_block_other_requests() {
        let dir = temp_dir("send");
        let script = write_script(
            &dir,
            "fake-hc",
            r#"#!/usr/bin/env python3
import sys, json, time, os
log = os.path.join(os.path.dirname(os.path.abspath(__file__)), "sends.log")
for line in sys.stdin:
    req = json.loads(line)
    m = req.get("method")
    rid = req.get("id")
    if m == "hello":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"version":"0.1.23","methods":["hello","events.subscribe","terminal.run","terminal.read","terminal.kill","terminal.interrupt"]}}), flush=True)
    elif m == "events.subscribe":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"seq":0,"terminals":[]}}), flush=True)
        time.sleep(10)
    elif m == "terminal.send":
        with open(log, "a") as f:
            f.write(req["params"]["text"] + "\n")
        time.sleep(1.5)
        print(json.dumps({"jsonrpc":"2.0","id":rid,"error":{"code":-32000,"message":"blocked","data":{"kind":"blocked"}}}), flush=True)
    elif m == "terminal.interrupt":
        print(json.dumps({"jsonrpc":"2.0","id":rid,"result":{}}), flush=True)
"#,
        );
        let mut client = Client::start(ClientConfig::new(move || Some(script.clone())), || {});
        let terminal = || "t9".to_owned();
        let send = client
            .request(RpcRequest::Send {
                terminal: terminal(),
                text: "你好".into(),
            })
            .unwrap();
        let interrupt = client
            .request(RpcRequest::Interrupt {
                terminal: terminal(),
            })
            .unwrap();
        let mut replies = Vec::new();
        wait_for(Duration::from_secs(10), || {
            replies.extend(client.drain().into_iter().filter_map(|e| match e {
                ClientEvent::Response { id, result } => Some((id, result)),
                _ => None,
            }));
            (replies.len() == 2).then_some(())
        });
        assert_eq!(replies[0], (interrupt, Ok(RpcResponse::Ok)));
        assert_eq!(replies[1].0, send);
        assert!(replies[1].1.as_ref().unwrap_err().starts_with("blocked"));
        client.stop();
        // 失败后没有重发。
        assert_eq!(
            std::fs::read_to_string(dir.join("sends.log")).unwrap(),
            "你好\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_returns_promptly_when_stopped_during_lookup() {
        let dir = temp_dir("stop-race");
        let script = write_script(
            &dir,
            "fake-hc",
            "#!/usr/bin/env python3\nimport time\ntime.sleep(30)\n",
        );
        let cfg = ClientConfig::new(move || {
            std::thread::sleep(Duration::from_millis(80));
            Some(script.clone())
        });
        let start = Instant::now();
        let mut client = Client::start(cfg, || {});
        std::thread::sleep(Duration::from_millis(20));
        client.stop();
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "Client::stop() hung for {:?}",
            start.elapsed()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
