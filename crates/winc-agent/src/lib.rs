//! `herdr-core`（命令 `hc`）接入层：协议编解码、子进程客户端、终端注册表、派发树与状态描述。
//!
//! 本包只依赖 `winc-config`（使用 [`winc_config::Json`]），不依赖界面，也不引入 `serde` 或
//! `tokio`，可以独立测试。

pub mod board;
pub mod checkpoint;
pub mod client;
pub mod describe;
pub mod history;
pub mod protocol;
pub mod registry;
pub mod remote_chat;
pub mod rewind;
pub mod transcript;
pub mod tree;

use std::path::PathBuf;

pub use client::{
    Client, ClientConfig, ClientEvent, ConnectionState, RequestId, RpcRequest, RpcResponse,
};
pub use protocol::{Event, HelloResult, Message, ReadOutput, RpcError, RunParams};
pub use registry::Registry;
pub use tree::{Counts, Forest, Node, RootOrder, SeenKey, SeenMap, TreeOptions, machine_of};

/// 远端 `hc` 机器的连接状态。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MachineState {
    /// 正在建立连接。
    Connecting,
    /// 已连接，可收发事件与启动终端。
    Connected,
    /// 需要重新登录（口令或验证码）。
    NeedsLogin,
    /// 暂时不可达。
    Unreachable,
    /// 未知或未来新增的状态。
    Unknown(String),
}

impl MachineState {
    /// 从协议字符串解析远端机器状态。
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "connecting" => Self::Connecting,
            "connected" => Self::Connected,
            "needs_login" => Self::NeedsLogin,
            "unreachable" => Self::Unreachable,
            other => Self::Unknown(other.to_owned()),
        }
    }

    /// 是否处于已连接状态。
    #[must_use]
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }
}

/// 一台已添加到 `hc` 的远端机器记录（`machine.list` / `machine.add`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    /// 本机为该远端机器起的名称（即 `machine/t7` 中的 `machine`）。
    pub name: String,
    /// 连接目标（SSH target 或 `--via` 命令）。
    pub target: String,
    /// 远端主机自报的 hostname。
    pub host: String,
    /// 远端 core 的永久 ID。
    pub id: String,
    /// 当前连接状态。
    pub state: MachineState,
    /// 远端 `hc` 版本号。
    pub version: String,
    /// 是否通过 `--via` 自定义命令连接。
    pub via: bool,
    /// 是否为临时沙盒机器。
    pub temporary: bool,
    /// 远端 `hc` 会话名；`None` 表示默认会话。
    pub session: Option<String>,
    /// 未连接时的原因说明。
    pub why: Option<String>,
    /// 自何时起未连接（毫秒时间戳）。
    pub since_ms: Option<u64>,
}

/// 添加远端机器的参数（`machine.add`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineAddParams {
    /// SSH 目标（例如 `vps`、`user@10.0.0.7`、`user@10.0.0.7:2222`）。
    pub target: Option<String>,
    /// 本地别名；使用 `via` 时必填。
    pub name: Option<String>,
    /// 自定义传输命令（`--via`）。
    pub via: Option<String>,
    /// 远端 `hc` 会话名。
    pub session: Option<String>,
    /// 是否标记为临时机器。
    pub temporary: bool,
}

/// 无终端执行命令的参数（`machine.exec`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecParams {
    /// 目标远端机器名称；`None` 表示在本机执行。
    pub on: Option<String>,
    /// 直接执行的程序与参数（不经 shell）；与 `line` 二选一。
    pub argv: Vec<String>,
    /// 在目标机器的 shell 中执行的命令行；与 `argv` 二选一。
    pub line: Option<String>,
    /// 工作目录（`None` 使用目标机器默认目录）。
    pub cwd: Option<String>,
    /// 超时时间（秒；默认 60，最大 600）。
    pub timeout: Option<u64>,
}

/// `machine.exec` 的执行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    /// 退出码；被信号终止时为 `None`。
    pub code: Option<i32>,
    /// 标准输出原始字节（最多前 1 MB）。
    pub stdout: Vec<u8>,
    /// 标准错误原始字节（最多前 1 MB）。
    pub stderr: Vec<u8>,
    /// 是否因超时被终止。
    pub timed_out: bool,
}

/// 一个由 `hc` 托管的终端记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    /// 终端地址，例如 `t7`；含 `/` 表示其他机器上的终端。
    pub address: String,
    /// 启动它的父终端地址，创建后不变。
    pub parent: Option<String>,
    /// 用户或派发时指定的名称。
    pub name: Option<String>,
    /// 启动命令行参数。
    pub argv: Vec<String>,
    /// 启动时的工作目录。
    pub cwd: PathBuf,
    /// 当前前台进程信息；已结束或丢失时为 `None`。
    pub foreground: Option<Foreground>,
    /// 终端标题（OSC 0、2）。
    pub title: String,
    /// 程序是否曾上报过 OSC 7501 状态。
    pub reported: bool,
    /// 最近一次上报的状态记录；未上报或已结束时为 `None`。
    pub status: Option<Status>,
    /// 最近一次状态变更的时间戳（毫秒）；未上报时为 `None`。
    pub status_ms: Option<u64>,
    /// 创建时间戳（毫秒）。
    pub created_ms: u64,
    /// 是否仍在运行。
    pub live: bool,
    /// 退出码；仍在运行或由信号结束时为 `None`。
    pub exit_code: Option<i32>,
    /// 状态离开 `working` 时递增的轮次计数。
    pub turn: u64,
}

impl Terminal {
    /// 若该终端位于远端机器上（地址形如 `machine/t7`），返回机器名。
    #[must_use]
    pub fn machine(&self) -> Option<&str> {
        tree::machine_of(&self.address)
    }

    /// 根据存活状态和上报记录归类终端当前的 [`State`]。
    #[must_use]
    pub fn state(&self) -> State {
        if !self.live {
            return State::Exited;
        }
        let Some(status) = &self.status else {
            return State::Unreported;
        };
        match status.state.as_str() {
            "working" => State::Working,
            "done" => State::Done,
            "blocked" => State::Blocked(status.kind),
            "error" => State::Error,
            "idle" => State::Idle,
            _ => State::Unknown,
        }
    }
}

/// 终端中的前台进程信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Foreground {
    /// 操作系统报告的进程名，例如 `node`、`claude`、`zsh`。
    pub name: String,
    /// 前台进程的命令行参数。
    pub argv: Vec<String>,
    /// 前台进程当前的工作目录。
    pub cwd: PathBuf,
    /// 前台进程号；旧版 `hc` 不提供时为 `None`。
    pub pid: Option<u32>,
}

/// 一条 OSC 7501 状态记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// 程序自报的应用名，例如 `claude`、`antigravity`。
    pub app: Option<String>,
    /// 原始状态文字；不认识的值保留原文，由 [`Terminal::state`] 映射为 [`State::Unknown`]。
    pub state: String,
    /// `blocked` 状态下的具体原因。
    pub kind: Option<Kind>,
    /// 程序自报的任务标题。
    pub title: Option<String>,
    /// 程序自报的附带说明文字。
    pub msg: Option<String>,
}

/// 阻塞状态的具体原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// 等待权限确认。
    Permission,
    /// 等待用户回答问题。
    Question,
    /// 等待登录或授权。
    Auth,
}

impl Kind {
    /// 从协议字符串解析；不认识的值返回 `None`。
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "permission" => Some(Self::Permission),
            "question" => Some(Self::Question),
            "auth" => Some(Self::Auth),
            _ => None,
        }
    }
}

/// 归类后的终端状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    /// 正在工作。
    Working,
    /// 已完成。
    Done,
    /// 等待用户处理。
    Blocked(Option<Kind>),
    /// 出错。
    Error,
    /// 空闲。
    Idle,
    /// 存活但未上报状态。
    Unreported,
    /// 上报了不认识的状态值。
    Unknown,
    /// 已结束。
    Exited,
}

impl State {
    /// 是否需要用户介入处理。
    #[must_use]
    pub fn needs_attention(self) -> bool {
        matches!(self, Self::Blocked(_) | Self::Error)
    }
}
